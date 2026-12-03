//! Turning features on and off in a server or a channel, through the access gate.

use axum::Json;
use axum::extract::{Path, State};
use rchat_settings::features::{self as fs, FeatureSwitch, Level, Link};
use serde_json::Value;
use sqlx::Row;

use crate::api::access::grants;
use crate::api::access::switches::{FeatureChoice, FeaturesPatch, PlaceFeatures};
use crate::api::access::{Proof, resolve_server};
use crate::api::audit;
use crate::api::profiles::ProfilesMode;
use crate::api::servers::{GuestOptIn, set_guest_opt_in};
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::is_sqlite;
use crate::state::AppState;
use crate::ws::WsEvent;

/// What a voice room's users are told when its server turns calls off.
pub(crate) const CALLS_ENDED_HERE: &str = "Calls were turned off in this server";

/// The features of a patch, each with a level at `level`; any other key is refused.
fn planned(
    patch: FeaturesPatch,
    level: impl Fn(&FeatureSwitch) -> Level,
) -> Result<Vec<(&'static FeatureSwitch, bool)>, ApiError> {
    let FeaturesPatch { features } = patch;
    features
        .into_iter()
        .map(|(key, on)| match fs::by_key(&key) {
            Some(f) if level(f).exists() => Ok((f, on)),
            Some(_) | None => Err(ApiError::invalid(
                format!("No feature {key} to turn on or off here"),
                &format!("features.{key}"),
            )),
        })
        .collect()
}

/// A choice as the audit log records it: on, off, or `null` for the default.
fn recorded(list: &[FeatureChoice], key: &str) -> Value {
    list.iter()
        .find(|c| c.key == key)
        .map_or(Value::Null, |c| Value::Bool(c.on))
}

/// Turns features on or off in a server for everyone in it.
///
/// Only the given keys change; a choice equal to the feature's default is dropped, so the server
/// follows the default again.
/// `server_profiles` writes the server's profiles mode (`off`, or `all` from `off`), and the
/// guest opt-ins write their own settings. A feature turned off on the site stays off whatever
/// the server chooses. Needs Manage server. Emits `server_updated` with the new choices, and
/// with `calls: false` everyone in the server's voice channels leaves them. Recorded in the
/// server's audit log as `server.features`. General rate-limit bucket.
#[utoipa::path(
    patch,
    path = "/api/v1/servers/{name}/features",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = FeaturesPatch,
    responses(
        (status = 200, description = "The server's feature choices after the change", body = PlaceFeatures),
        (status = 400, description = "`No feature x to turn on or off here` with reason `invalid` and field `features.x`: a key the registry does not have, or one servers cannot turn off. Malformed JSON or a missing `Content-Type` give a plain-text 400 or 415", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing Manage server (reason `perm`), or turning a guest opt-in on while its site switch is off (reason `off_site`)", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn update_server_features(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<FeaturesPatch>,
) -> Result<Json<PlaceFeatures>, ApiError> {
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let grant = access.grant::<grants::ManageServer>(db).await?;
    let plan = planned(req, |f| f.server)?;
    let server = access.name().to_string();
    let mut tx = match is_sqlite(db) {
        true => db.begin_with("BEGIN IMMEDIATE").await?,
        false => db.begin().await?,
    };
    // Serialize writers of this server's choices, including the linked settings endpoints,
    // before reading the values that the audit entry will describe.
    let read = match is_sqlite(db) {
        true => {
            "SELECT profiles_mode, guest_chat_opt_in, guest_voice_opt_in, hide_members FROM servers WHERE name = $1"
        }
        false => {
            "SELECT profiles_mode, guest_chat_opt_in, guest_voice_opt_in, hide_members FROM servers WHERE name = $1 FOR UPDATE"
        }
    };
    let row = sqlx::query(read).bind(&server).fetch_one(&mut *tx).await?;
    let mut before = super::access::feature_rows(&mut *tx, std::slice::from_ref(&server))
        .await?
        .remove(&server)
        .unwrap_or_default();
    before.extend(super::access::switches::linked(
        ProfilesMode::parse(&row.try_get::<String, _>(0)?),
        row.try_get::<i64, _>(1)? != 0,
        row.try_get::<i64, _>(2)? != 0,
        row.try_get::<i64, _>(3)? != 0,
    ));
    let mut details = audit::Details::new();
    let mut changed = false;
    let mut following_changed = false;
    for (f, on) in &plan {
        let (f, on) = (*f, *on);
        match f.server {
            Level::Rows { default_on } if on == default_on => {
                sqlx::query("DELETE FROM server_features WHERE server = $1 AND feature = $2")
                    .bind(&server)
                    .bind(f.key)
                    .execute(&mut *tx)
                    .await?;
            }
            Level::Rows { default_on: _ } => {
                sqlx::query("INSERT INTO server_features(server, feature, enabled) VALUES($1, $2, $3) ON CONFLICT(server, feature) DO UPDATE SET enabled = $3")
                    .bind(&server)
                    .bind(f.key)
                    .bind(i64::from(on))
                    .execute(&mut *tx)
                    .await?;
            }
            Level::Linked(Link::ProfilesModeOff) => {
                sqlx::query("UPDATE servers SET profiles_mode = CASE WHEN $1 = 0 THEN 'off' WHEN profiles_mode = 'off' THEN 'all' ELSE profiles_mode END WHERE name = $2")
                    .bind(i64::from(on))
                    .bind(&server)
                    .execute(&mut *tx)
                    .await?;
            }
            Level::Linked(Link::MemberListVisible) => {
                sqlx::query("UPDATE servers SET hide_members = $1 WHERE name = $2")
                    .bind(i64::from(!on))
                    .bind(&server)
                    .execute(&mut *tx)
                    .await?;
            }
            Level::Linked(Link::GuestChatOptIn) => {
                set_guest_opt_in(&mut tx, &server, GuestOptIn::Chat, on).await?;
            }
            Level::Linked(Link::GuestVoiceOptIn) => {
                set_guest_opt_in(&mut tx, &server, GuestOptIn::Voice, on).await?;
            }
            Level::No => unreachable!("planned keeps features with a server level"),
        }
        let after = match f.server {
            Level::Rows { default_on } if on == default_on => Value::Null,
            Level::Rows { default_on: _ } | Level::Linked(_) | Level::No => Value::Bool(on),
        };
        let was = recorded(&before, f.key);
        changed |= was != after;
        following_changed |= was != after && matches!(f.key, "follow_out" | "follow_in");
        details = details.change(f.key, was, after);
    }
    if changed {
        audit::record(
            &mut tx,
            audit::Entry::new(&server, grant.actor(), audit::Action::ServerFeatures)
                .target(audit::Target::server(&access.lite().display_name))
                .details(details),
        )
        .await?;
    }
    tx.commit().await?;
    if following_changed {
        super::follows::switches_changed(&state, Some(&server), None).await?;
    }
    let lite = resolve_server(db, &server, Some(&user), &Proof::none())
        .await?
        .lite()
        .clone();
    let off = |key: &str| plan.iter().any(|(f, on)| f.key == key && !on);
    let user_name = user.username.clone();
    if off(fs::CALLS.key) && recorded(&lite.features, fs::CALLS.key) == Value::Bool(false) {
        for (channel_id, users) in state.hub.rooms_in(&server, None) {
            for user in users {
                state.hub.end_voice(&user, channel_id, CALLS_ENDED_HERE);
                crate::automations::produce::voice_out(
                    &state,
                    channel_id,
                    &user,
                    Some(user_name.clone()),
                )
                .await;
            }
        }
    }
    if off(fs::GUEST_VOICE.key) && !lite.guest_voice {
        crate::ws::guests_out_of_voice(&state.hub, &server);
    }
    let features = lite.features.clone();
    state.hub.broadcast(WsEvent::ServerUpdated { server: lite });
    Ok(Json(PlaceFeatures { features }))
}

/// Changes the features allowed in a channel.
///
/// Requires Manage channels. Only supplied keys change, and choosing a feature's default
/// removes its row. Site and server choices still apply. Text-only channels keep attachments,
/// rich embeds, GIF players and link previews off. Records `channel.features` in the server's
/// audit log and sends the updated channel to viewers. General rate-limit bucket.
#[utoipa::path(
    patch, path = "/api/v1/channels/{id}/features", tag = "Channels",
    params(("id" = i64, Path, description = "Channel id")),
    request_body = FeaturesPatch,
    responses(
        (status = 200, description = "The channel's explicit choices after this change", body = PlaceFeatures),
        (status = 400, description = "Unknown key or feature the channel cannot configure, with reason `invalid` and field `features.<key>`", body = ApiErrorBody),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "Missing Manage channels", body = ApiErrorBody),
        (status = 404, description = "Missing or inaccessible channel", body = ApiErrorBody),
        (status = 422, description = "Invalid request body", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests", body = ApiErrorBody)
    ), security(("bearer" = []))
)]
pub(crate) async fn update_channel_features(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<FeaturesPatch>,
) -> Result<Json<PlaceFeatures>, ApiError> {
    let db = &state.db;
    let channel = super::access::resolve_channel(db, id, Some(&user), &Proof::none()).await?;
    let grant = channel.server().grant::<grants::ManageChannels>(db).await?;
    let server = channel.server().name();
    let plan = planned(req, |f| f.channel)?;
    let mut tx = if is_sqlite(db) {
        db.begin_with("BEGIN IMMEDIATE").await?
    } else {
        db.begin().await?
    };
    let lock = if is_sqlite(db) {
        "SELECT 1 FROM channels WHERE id = $1"
    } else {
        "SELECT 1 FROM channels WHERE id = $1 FOR UPDATE"
    };
    sqlx::query(lock)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| super::access::missing("Channel not found"))?;
    let before = super::access::channel_features(&mut *tx, id).await?;
    let mut changed = false;
    let mut following_changed = false;
    let mut details = audit::Details::new();
    for (feature, on) in plan {
        let Level::Rows { default_on } = feature.channel else {
            continue;
        };
        let after = if on == default_on {
            sqlx::query("DELETE FROM channel_features WHERE channel_id = $1 AND feature = $2")
                .bind(id)
                .bind(feature.key)
                .execute(&mut *tx)
                .await?;
            Value::Null
        } else {
            sqlx::query("INSERT INTO channel_features(channel_id, server, feature, enabled) VALUES($1, $2, $3, $4) ON CONFLICT(channel_id, feature) DO UPDATE SET enabled = $4")
                .bind(id).bind(server).bind(feature.key).bind(i64::from(on)).execute(&mut *tx).await?;
            Value::Bool(on)
        };
        let was = recorded(&before, feature.key);
        changed |= was != after;
        following_changed |= was != after && feature.key == "follow_in";
        details = details.change(feature.key, was, after);
    }
    if changed {
        let at = audit::channel_ref(&mut *tx, id)
            .await?
            .ok_or_else(|| super::access::missing("Channel not found"))?;
        audit::record(
            &mut tx,
            audit::channel_entry(server, grant.actor(), audit::Action::ChannelFeatures, &at)
                .details(details.channel(&at)),
        )
        .await?;
    }
    tx.commit().await?;
    if following_changed {
        super::follows::switches_changed(&state, None, Some(id)).await?;
    }
    let updated = channel.summary(db).await?;
    let features = updated.features.clone();
    state.hub.broadcast(WsEvent::ChannelUpdated {
        server: server.to_string(),
        channel: updated,
    });
    Ok(Json(PlaceFeatures { features }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::messages::{SendReq, send_channel_message};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};
    use crate::api::{ApiError, ReasonKind};
    use crate::db::{Db, now};
    use axum::http::StatusCode;
    use serde_json::json;

    /// A server only its members open (`club`), with a text channel, `bob` its admin and `alice`
    /// a member.
    async fn club(db: &Db) -> i64 {
        for sql in [
            "INSERT INTO servers(name, display_name, created_at, password_hash, join_mode) VALUES('club', 'Club', 1, 'x', 'password')",
            "INSERT INTO channels(server, name, kind, created_at) VALUES('club', 'chat', 'text', 1)",
        ] {
            sqlx::query(sql).execute(db).await.expect(sql);
        }
        add_member(db, "club", "alice", 0, 0, now()).await;
        add_member(db, "club", "bob", 1, 0, now()).await;
        sqlx::query("SELECT id FROM channels WHERE server = 'club'")
            .fetch_one(db)
            .await
            .expect("chat")
            .try_get(0)
            .expect("id")
    }

    async fn patch(
        state: &AppState,
        who: &str,
        features: serde_json::Value,
    ) -> Result<PlaceFeatures, ApiError> {
        let req: FeaturesPatch =
            serde_json::from_value(json!({ "features": features })).expect("body");
        update_server_features(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Path("club".to_string()),
            Json(req),
        )
        .await
        .map(|j| j.0)
    }

    fn text(content: &str, media: Option<&str>) -> SendReq {
        serde_json::from_value(json!({ "content": content, "media_id": media })).expect("send")
    }

    async fn send(
        state: &AppState,
        cid: i64,
        req: SendReq,
    ) -> Result<crate::api::Message, ApiError> {
        send_channel_message(
            State(state.clone()),
            Path(cid),
            Authed(mem_user("alice", false)),
            Json(req),
        )
        .await
        .map(|j| j.0)
    }

    async fn media(db: &Db, id: &str) {
        sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES($1, 'a.txt', 'text/plain', 1, $2, 'alice', $3)")
            .bind(id)
            .bind(vec![0u8])
            .bind(now())
            .execute(db)
            .await
            .expect("media");
    }

    fn choice(list: &PlaceFeatures, key: &str) -> Option<bool> {
        list.features.iter().find(|c| c.key == key).map(|c| c.on)
    }

    #[tokio::test]
    async fn a_server_turns_files_off_and_on_for_everyone_in_it() {
        let (state, path) = temp_state("server_files_switch").await;
        let db = &state.db;
        let cid = club(db).await;
        let ApiError(status, _, _) = patch(&state, "carol", json!({"attachments": false}))
            .await
            .expect_err("a non-member");
        assert_eq!(status, StatusCode::NOT_FOUND, "the uniform denial");
        let ApiError(status, _, reason) = patch(&state, "alice", json!({"attachments": false}))
            .await
            .expect_err("a member without Manage server");
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(reason.map(|r| r.kind), Some(ReasonKind::Perm));
        let after = patch(&state, "bob", json!({"attachments": false}))
            .await
            .expect("bob manages the server");
        assert_eq!(choice(&after, "attachments"), Some(false));
        assert_eq!(choice(&after, "server_profiles"), Some(true), "linked");
        media(db, &"a1".repeat(16)).await;
        let ApiError(status, error, reason) = send(&state, cid, text("", Some(&"a1".repeat(16))))
            .await
            .err()
            .expect("a send with a file");
        assert_eq!(
            (status, error.as_str()),
            (StatusCode::FORBIDDEN, "Files are turned off in this server")
        );
        let reason = reason.expect("reason");
        assert_eq!(
            (reason.kind, reason.control.as_deref()),
            (ReasonKind::OffServer, Some("attachments"))
        );
        send(&state, cid, text("plain text", None))
            .await
            .expect("text still sends");
        let back = patch(&state, "bob", json!({"attachments": true}))
            .await
            .expect("on again");
        assert_eq!(
            choice(&back, "attachments"),
            None,
            "the default keeps no row"
        );
        send(&state, cid, text("", Some(&"a1".repeat(16))))
            .await
            .expect("files again");
        let logged: i64 = sqlx::query(
            "SELECT COUNT(*) FROM audit_log WHERE server = 'club' AND action = 'server.features'",
        )
        .fetch_one(db)
        .await
        .expect("audit")
        .try_get(0)
        .expect("count");
        assert_eq!(logged, 2);
        for key in ["nope", "onboarding"] {
            let ApiError(status, _, reason) = patch(&state, "bob", json!({ key: false }))
                .await
                .expect_err("not a server feature");
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let reason = reason.expect("reason");
            assert_eq!(
                (reason.kind, reason.field),
                (ReasonKind::Invalid, Some(format!("features.{key}")))
            );
        }
        done(state, path).await;
    }

    async fn set_channel(
        state: &AppState,
        cid: i64,
        who: &str,
        features: Value,
    ) -> Result<PlaceFeatures, ApiError> {
        update_channel_features(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Path(cid),
            Json(serde_json::from_value(json!({"features": features})).expect("choices")),
        )
        .await
        .map(|j| j.0)
    }

    #[tokio::test]
    async fn channel_choices_preserve_history_and_follow_their_parent() {
        let (state, path) = temp_state("channel_features").await;
        let db = &state.db;
        let cid = club(db).await;
        let card = || {
            serde_json::from_value(json!({"content":"", "embeds": [{"title":"Meeting"}]}))
                .expect("card")
        };
        let original = send(&state, cid, card()).await.expect("a card");
        for (who, wanted) in [
            ("carol", StatusCode::NOT_FOUND),
            ("alice", StatusCode::FORBIDDEN),
        ] {
            let error = set_channel(&state, cid, who, json!({"custom_embeds":false}))
                .await
                .expect_err("permission");
            assert_eq!(error.0, wanted);
        }
        let bad = set_channel(&state, cid, "bob", json!({"scheduled_messages":false}))
            .await
            .expect_err("server only");
        assert_eq!(bad.0, StatusCode::BAD_REQUEST);
        sqlx::query("INSERT INTO channel_features(channel_id, server, feature, enabled) VALUES($1, 'club', 'future_key', 0)")
            .bind(cid).execute(db).await.expect("an unknown choice");
        let mut events = state.hub.subscribe();
        let off = json!({"custom_embeds":false,"attachments":false,"asset_previews":false});
        let first = set_channel(&state, cid, "bob", off.clone())
            .await
            .expect("off");
        assert_eq!(choice(&first, "custom_embeds"), Some(false));
        assert_eq!(choice(&first, "future_key"), None);
        assert!(
            matches!(events.try_recv(), Ok(WsEvent::ChannelUpdated { server, channel }) if server=="club" && channel.id==cid && channel.features==first.features)
        );
        set_channel(&state, cid, "bob", off)
            .await
            .expect("same choices");
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM audit_log WHERE server='club' AND action='channel.features'",
        )
        .fetch_one(db)
        .await
        .expect("audit");
        assert_eq!(count, 1);
        let attached = "b1".repeat(16);
        media(db, &attached).await;
        for (key, req) in [
            ("custom_embeds", card()),
            ("attachments", text("", Some(&attached))),
        ] {
            let error = send(&state, cid, req).await.err().expect("channel refusal");
            let reason = error.reason().expect("reason");
            assert_eq!(
                (error.0, &reason.kind, reason.control.as_deref()),
                (StatusCode::FORBIDDEN, &ReasonKind::OffChannel, Some(key))
            );
        }
        send(&state, cid, text("Plain message", None))
            .await
            .expect("text");
        use crate::api::messages::{EditReq, edit_message};
        let edited = edit_message(
            State(state.clone()),
            Path(original.id),
            Authed(mem_user("alice", false)),
            Json(
                serde_json::from_value::<EditReq>(json!({"content":"Earlier card"})).expect("edit"),
            ),
        )
        .await
        .expect("edit while keeping the card")
        .0;
        assert_eq!(edited.rich_embeds, original.rich_embeds);
        patch(&state, "bob", json!({"custom_embeds":false}))
            .await
            .expect("server off");
        let reset = set_channel(&state, cid, "bob", json!({"custom_embeds":true}))
            .await
            .expect("default");
        assert_eq!(choice(&reset, "custom_embeds"), None);
        let refused = send(&state, cid, card()).await.err().expect("parent");
        assert_eq!(
            refused.reason().expect("reason").kind,
            ReasonKind::OffServer
        );
        patch(&state, "bob", json!({"custom_embeds":true}))
            .await
            .expect("server on");
        send(&state, cid, card()).await.expect("on");
        let saved: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM channel_features WHERE channel_id=$1 AND feature='future_key'",
        )
        .bind(cid)
        .fetch_one(db)
        .await
        .expect("kept");
        assert_eq!(saved, 1);
        done(state, path).await;
    }

    #[tokio::test]
    async fn replies_and_forwarded_copies_follow_their_places_and_remain_readable() {
        use crate::api::messages::{SendTo, send_to};

        let (state, path) = temp_state("reply_forward_switches").await;
        let db = &state.db;
        let first = club(db).await;
        let second:i64 = sqlx::query_scalar("INSERT INTO channels(server,name,kind,created_at) VALUES('club','plans','text',1) RETURNING id").fetch_one(db).await.expect("channel");
        let original = send(&state, first, text("source", None))
            .await
            .expect("original");
        let other = send(&state, second, text("destination", None))
            .await
            .expect("other");
        let quote =
            |id| serde_json::from_value(json!({"content":"a reply","reply_to":id})).expect("quote");
        let forward =
            |id| serde_json::from_value(json!({"content":"","forward_of":id})).expect("forward");
        let quoted = send(&state, first, quote(original.id))
            .await
            .expect("quote");
        let sent = send(&state, second, forward(original.id))
            .await
            .expect("copy");
        set_channel(
            &state,
            first,
            "bob",
            json!({"replies":false,"forwarding":false}),
        )
        .await
        .expect("switches");
        for (where_to, request, key) in [
            (first, quote(original.id), "replies"),
            (first, forward(other.id), "forwarding"),
            (second, forward(original.id), "forwarding"),
        ] {
            let refused = send(&state, where_to, request)
                .await
                .err()
                .expect("refused");
            let reason = refused.reason().expect("reason");
            assert_eq!(
                (refused.0, &reason.kind, reason.control.as_deref()),
                (StatusCode::FORBIDDEN, &ReasonKind::OffChannel, Some(key))
            );
        }
        let saved = crate::api::messages::load_message(
            db,
            quoted.id,
            crate::api::messages::Quotes::Since(&crate::api::access::HistoryFloor::NONE),
        )
        .await
        .expect("quoted")
        .expect("existing reply");
        assert!(saved.reply_to.is_some());
        let saved =
            crate::api::messages::load_message(db, sent.id, crate::api::messages::Quotes::Skip)
                .await
                .expect("copy")
                .expect("existing copy");
        assert!(saved.forward.is_some());
        send(&state, first, text("normal", None))
            .await
            .expect("ordinary text");
        crate::db::NewUser::plain("carol").add(db).await;
        let outside: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES('carol','carol') RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("outside DM");
        for id in [original.id, i64::MAX] {
            let refused = send_to(
                &state,
                &mem_user("carol", false),
                SendTo::Dm(outside),
                forward(id),
                None,
            )
            .await
            .err()
            .expect("unknown source");
            assert_eq!(
                (refused.0, refused.1),
                (
                    StatusCode::BAD_REQUEST,
                    "Cannot forward that message".to_owned()
                )
            );
        }

        send(&state, second, quote(other.id))
            .await
            .expect("unaffected channel");
        let dm: i64 = sqlx::query_scalar(
            "INSERT INTO dms(user_a,user_b) VALUES('alice','alice') RETURNING id",
        )
        .fetch_one(db)
        .await
        .expect("self DM");
        let alice = mem_user("alice", false);
        for key in ["replies", "forwarding"] {
            sqlx::query("UPDATE settings SET value='0' WHERE key=$1")
                .bind(key)
                .execute(db)
                .await
                .expect("site setting");
        }
        crate::api::Settings::forget(db);
        for (request, key) in [
            (quote(other.id), "replies"),
            (forward(other.id), "forwarding"),
        ] {
            let refused = send_to(&state, &alice, SendTo::Dm(dm), request, None)
                .await
                .err()
                .expect("site refusal");
            let reason = refused.reason().expect("reason");
            assert_eq!(
                (refused.0, &reason.kind, reason.control.as_deref()),
                (StatusCode::NOT_FOUND, &ReasonKind::OffSite, Some(key))
            );
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn previews_turned_off_in_a_server_leave_new_messages_without_them() {
        let (state, path) = temp_state("server_previews_switch").await;
        let db = &state.db;
        let cid = club(db).await;
        let before = send(&state, cid, text("https://example.com/a", None))
            .await
            .expect("send");
        assert!(!before.no_previews);
        patch(&state, "bob", json!({"asset_previews": false}))
            .await
            .expect("off");
        let after = send(&state, cid, text("https://example.com/b", None))
            .await
            .expect("the text still sends");
        assert!(after.no_previews, "the part is left out");
        done(state, path).await;
    }

    #[tokio::test]
    async fn linked_features_write_their_own_settings() {
        let (state, path) = temp_state("server_linked_switches").await;
        let db = &state.db;
        club(db).await;
        let hidden = patch(&state, "bob", json!({"member_lists": false}))
            .await
            .expect("hide list");
        assert_eq!(choice(&hidden, "member_lists"), Some(false));
        let hide: i64 = sqlx::query_scalar("SELECT hide_members FROM servers WHERE name = 'club'")
            .fetch_one(db)
            .await
            .expect("linked column");
        assert_eq!(hide, 1);
        let mode = async || -> String {
            sqlx::query("SELECT profiles_mode FROM servers WHERE name = 'club'")
                .fetch_one(db)
                .await
                .expect("mode")
                .try_get(0)
                .expect("text")
        };
        sqlx::query("UPDATE servers SET profiles_mode = 'no_names' WHERE name = 'club'")
            .execute(db)
            .await
            .expect("mode");
        let kept = patch(&state, "bob", json!({"server_profiles": true}))
            .await
            .expect("on");
        assert_eq!(mode().await, "no_names", "on keeps a narrower mode");
        assert_eq!(choice(&kept, "server_profiles"), Some(true));
        let off = patch(&state, "bob", json!({"server_profiles": false}))
            .await
            .expect("off");
        assert_eq!(mode().await, "off");
        assert_eq!(choice(&off, "server_profiles"), Some(false));
        patch(&state, "bob", json!({"server_profiles": true}))
            .await
            .expect("on");
        assert_eq!(mode().await, "all");
        let ApiError(status, error, reason) =
            patch(&state, "bob", json!({"guest_chat_enabled": true}))
                .await
                .expect_err("the site switch is off");
        assert_eq!(
            (status, error.as_str()),
            (
                StatusCode::FORBIDDEN,
                "Guest text chat is turned off on this site"
            )
        );
        assert_eq!(reason.map(|r| r.kind), Some(ReasonKind::OffSite));
        done(state, path).await;
    }
}
