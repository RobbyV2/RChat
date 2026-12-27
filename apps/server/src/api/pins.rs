use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use sqlx::Row;

use crate::api::access::{
    HistoryFloor, PinRight, Proof, not_found, resolve_channel, resolve_dm, resolve_message,
};
use crate::api::audit;
use crate::api::messages::{Quotes, load_broadcast, load_message, moderated, pinned_messages};
use crate::api::{
    ApiError, ApiErrorBody, Authed, MaybeAuthed, Message, OkResp, ok, require_guest_ok,
};
use crate::db::messages::{self as store, Pinned, Pinning};
use crate::db::{Db, User};
use crate::state::AppState;
use crate::ws::WsEvent;

/// The most pins a list returns: every pin, also those kept from before `CHANNEL_PINS_MAX` was
/// lowered.
fn pins_listed() -> i64 {
    rchat_settings::items::CHANNEL_PINS_MAX.max()
}

/// A message pinned again within this many seconds of its last pin notice gets no new notice.
pub const PIN_NOTICE_SECS: i64 = 600;

/// When `id` was pinned (Unix seconds); `None` when it is not pinned or does not exist.
pub(crate) async fn pinned_at(db: &Db, id: i64) -> Result<Option<i64>, ApiError> {
    let row = sqlx::query("SELECT pinned_at / 1000 FROM messages WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?;
    match row {
        Some(r) => Ok(r.try_get(0)?),
        None => Ok(None),
    }
}

fn full_text(right: &PinRight<'_>) -> Result<&'static str, ApiError> {
    let scope = right.message().scope();
    match (scope.channel_id(), scope.dm_id()) {
        (Some(_), _) => Ok("This channel has reached the pin limit"),
        (None, Some(_)) => Ok("This conversation has reached the pin limit"),
        (None, None) => Err(not_found()),
    }
}

fn cannot_pin() -> ApiError {
    ApiError::invalid("Cannot pin this message", "id")
}

/// Pin a message
///
/// Pins a top-level message of a channel or DM. Requires a bearer token. Guests cannot pin.
/// Needs read access and Pins enabled in the place. In server channels, also needs membership and the channel's
/// Pin messages and Send messages permissions. In DMs, needs to be a participant. Only normal messages can be pinned
/// (not thread replies, call logs or pin notices). A channel or DM has at most 100 pins by default
/// (`CHANNEL_PINS_MAX`). Pinning
/// a pinned message changes nothing. A new pin adds a `pin` message ("alice pinned a message";
/// empty `content`, `pin_message_id` is the pinned message) and emits `message` with it, unless
/// the same message got a pin notice in the last 10 minutes. In a channel with read-history
/// rules the live `message` leaves `pin_message_id` out; the message list has it. Then it emits
/// `message_pinned` (`{server, channel_id, dm_id, dm_users, message_id, pinned_at, pinned_by}`,
/// ids only) to clients that can see the channel, or to both DM participants. General rate-limit
/// bucket.
#[utoipa::path(put, path = "/api/v1/messages/{id}/pin", tag = "Messages", params(("id" = i64, Path, description = "Message id")), responses((status = 200, description = "Pinned (or already pinned); body `{\"ok\": true}`", body = OkResp), (status = 400, description = "`Cannot pin this message`: a thread reply, a call log or a pin notice. A non-numeric id gives a plain-text 400", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not a member of the channel's server, no Pin messages permission in the channel, or no permission to send in the channel, or a block between the DM participants (`This user is not accepting messages from you.` for the blocked side, `You blocked this user. Unblock them to send messages.` for the blocker)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 409, description = "`This channel has reached the pin limit` or `This conversation has reached the pin limit`: 100 pinned messages by default (`CHANNEL_PINS_MAX`, reason `limit`)", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket, or `Too many attempts. Try again later` (JSON) after more than 30 reactions, pins and edits in 10 seconds", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn pin_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    pin_as(&state, &user, &user.username, id, None).await?;
    Ok(ok())
}

/// Whether `user` may pin message `id` now, as pinning it would check.
pub(crate) async fn may_pin(state: &AppState, user: &User, id: i64) -> Result<bool, ApiError> {
    let pinned = async {
        let resolved = resolve_message(&state.db, id, Some(user), &Proof::none()).await?;
        let switches = resolved.switches(&crate::api::Settings::cached(&state.db).await);
        resolved.pin_right(&state.db, &switches).await.map(|_| ())
    };
    match pinned.await {
        Ok(()) => Ok(true),
        Err(e) if e.failed() => Err(e),
        Err(_) => Ok(false),
    }
}

/// Pins message `id` through the access of `user`, as `by`: the member themselves, or the
/// author key of an automation that pins for its owner `user`, whose audit entries name it
/// (`actor`). False when it was pinned already.
pub(crate) async fn pin_as(
    state: &AppState,
    user: &User,
    by: &str,
    id: i64,
    actor: Option<audit::Actor>,
) -> Result<bool, ApiError> {
    let resolved = resolve_message(&state.db, id, Some(user), &Proof::none()).await?;
    user.principal.at_message("pin_message", &resolved)?;
    let switches = resolved.switches(&crate::api::Settings::cached(&state.db).await);
    let right = resolved.pin_right(&state.db, &switches).await?;
    let message = load_message(&state.db, id, Quotes::Skip)
        .await?
        .ok_or_else(not_found)?;
    if !matches!(message.kind.as_str(), "user" | "poll") || message.thread_root_id.is_some() {
        return Err(cannot_pin());
    }
    let audit = match actor {
        None => moderated(&state.db, id, &resolved, user, false).await?,
        Some(actor) => match resolved.channel() {
            Some(channel) => audit::channel_ref(&state.db, channel.id())
                .await?
                .map(|found| (channel.server().name().to_string(), actor, found)),
            None => None,
        },
    };
    let scope = resolved.scope();
    let full = full_text(&right)?;
    let at = state.clock.unix_ms();
    let mut tx = crate::db::begin_write(&state.db).await?;
    let edit = Box::pin(crate::fed::rooms::interactions::begin(
        state,
        &mut tx,
        scope.server(),
        id,
        by,
    ))
    .await?;
    let pinned = store::pin(
        &state.db,
        &mut tx,
        &right,
        by,
        at,
        state.limits.channel_pins_max,
    )
    .await?;
    match pinned {
        Pinning::Pinned => {}
        Pinning::Already => {
            tx.rollback().await?;
            return Ok(false);
        }
        Pinning::Full => {
            tx.rollback().await?;
            return Err(ApiError::limit(
                StatusCode::CONFLICT,
                full,
                &rchat_settings::items::CHANNEL_PINS_MAX,
            ));
        }
    }
    let t = state.clock.unix();
    let notice = if let Some(edit) = edit {
        Box::pin(edit.finish(
            state,
            &mut tx,
            crate::fed::rooms::interactions::Change::Pin(true),
        ))
        .await?;
        None
    } else {
        store::pin_notice(&mut tx, &right, by, t, t - PIN_NOTICE_SECS).await?
    };
    if let Some((server, actor, channel)) = &audit {
        audit::record(
            &mut tx,
            audit::message_entry(
                server,
                actor,
                audit::Action::MessagePin,
                id,
                scope.author(),
                channel,
            ),
        )
        .await?;
    }
    tx.commit().await?;
    let history_rules = match scope.channel_id() {
        Some(cid) => crate::api::access::limits_history(&state.db, cid).await?,
        None => false,
    };
    let msg = scope;
    let (channel_id, dm_id, server, dm_users) = (
        msg.channel_id(),
        msg.dm_id(),
        msg.server().map(str::to_string),
        msg.dm_users().map(<[String]>::to_vec),
    );
    if let Some(notice) = notice
        && let Some(mut row) = load_broadcast(&state.db, notice).await?
    {
        if history_rules {
            row.pin_message_id = None;
        }
        if let (Some(id), Some(users)) = (dm_id, &dm_users) {
            crate::api::dms::reopen_for(state, id, by, users).await;
        }
        state.hub.broadcast(WsEvent::Message {
            at: crate::ws::At {
                server: server.clone(),
                channel_id,
                dm_id,
                dm_users: dm_users.clone(),
            },
            message: Box::new(row),
        });
    }
    state.hub.broadcast(WsEvent::MessagePinned {
        at: crate::ws::At {
            server,
            channel_id,
            dm_id,
            dm_users,
        },
        message_id: id,
        pinned_at: at / 1000,
        pinned_by: by.to_string(),
    });
    Ok(true)
}

/// Unpin a message
///
/// Removes a message from the pinned messages of its channel or DM, with the same access rules
/// as pinning. Pins can be removed even where new pins are disabled. Unpinning adds no message. Unpinning a message that is not pinned changes
/// nothing. Emits `message_unpinned` (`{server, channel_id, dm_id, dm_users, message_id}`) to
/// clients that can see the channel, or to both DM participants. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/messages/{id}/pin", tag = "Messages", params(("id" = i64, Path, description = "Message id")), responses((status = 200, description = "Unpinned (or was not pinned); body `{\"ok\": true}`", body = OkResp), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "Not a member of the channel's server, no Pin messages permission in the channel, or no permission to send in the channel, or a block between the DM participants (`This user is not accepting messages from you.` for the blocked side, `You blocked this user. Unblock them to send messages.` for the blocker)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, its author's account is being deleted, or you cannot read it (hidden channel, before your join without read history, a server you have no access to, or a DM you are not in); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket, or `Too many attempts. Try again later` (JSON) after more than 30 reactions, pins and edits in 10 seconds", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn unpin_message(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    let resolved = resolve_message(&state.db, id, Some(&user), &Proof::none()).await?;
    user.principal.at_message("unpin_message", &resolved)?;
    let right = resolved.unpin_right(&state.db).await?;
    let audit = moderated(&state.db, id, right.message(), &user, false).await?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    let edit = Box::pin(crate::fed::rooms::interactions::begin(
        &state,
        &mut tx,
        resolved.scope().server(),
        id,
        &user.username,
    ))
    .await?;
    let unpinned = store::unpin(&mut tx, &right).await?;
    if unpinned && let Some(edit) = edit {
        Box::pin(edit.finish(
            &state,
            &mut tx,
            crate::fed::rooms::interactions::Change::Pin(false),
        ))
        .await?;
    }
    if unpinned && let Some((server, actor, channel)) = &audit {
        audit::record(
            &mut tx,
            audit::message_entry(
                server,
                actor,
                audit::Action::MessageUnpin,
                id,
                resolved.scope().author(),
                channel,
            ),
        )
        .await?;
    }
    tx.commit().await?;
    if unpinned {
        let msg = resolved.scope();
        let (channel_id, dm_id, server, dm_users) = (
            msg.channel_id(),
            msg.dm_id(),
            msg.server().map(str::to_string),
            msg.dm_users().map(<[String]>::to_vec),
        );
        state.hub.broadcast(WsEvent::MessageUnpinned {
            at: crate::ws::At {
                server,
                channel_id,
                dm_id,
                dm_users,
            },
            message_id: id,
        });
    }
    Ok(ok())
}

/// List channel pins
///
/// Returns the pinned messages of a channel, most recently pinned first, with link previews
/// and `pinned_at`. Access is checked like reading the channel (guests allowed when guest
/// access is on, password-protected servers, bans, channel view permission). Without
/// read-history access only messages sent since you joined are listed, so older pins stay
/// hidden. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/channels/{id}/pins", tag = "Messages", params(("id" = i64, Path, description = "Channel id")), responses((status = 200, description = "Every pinned top-level message (a channel holds 100 by default, `CHANNEL_PINS_MAX`), most recently pinned first", body = Vec<Message>), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "No valid token and guest access is disabled (`Guest access is disabled`)", body = ApiErrorBody), (status = 404, description = "`Not found`: no such channel, a channel you cannot see, or one in a server you have no access to (password-protected without access, or banned); identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security((), ("bearer" = [])))]
pub(crate) async fn channel_pins(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Json<Vec<Message>>, ApiError> {
    let db = &state.read();
    require_guest_ok(db, user.as_ref()).await?;
    let channel = resolve_channel(
        db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    let floor = &channel.history_floor(db).await?;
    Ok(Json(
        pinned_messages(
            user.as_ref(),
            db,
            Pinned::Channel(channel.key()),
            floor,
            pins_listed(),
        )
        .await?,
    ))
}

/// List DM pins
///
/// Returns the pinned messages of a direct-message conversation, most recently pinned first,
/// with link previews and `pinned_at`. Requires a bearer token and being one of the two
/// participants. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/dms/{id}/pins", tag = "Direct messages", params(("id" = i64, Path, description = "DM conversation id")), responses((status = 200, description = "Every pinned message (a conversation holds 100 by default, `CHANNEL_PINS_MAX`), most recently pinned first", body = Vec<Message>), (status = 400, description = "Non-numeric id (plain-text framework error)", content_type = "text/plain", body = String), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such DM, you are not a participant, or a participant's account is being deleted; identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn dm_pins(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<Vec<Message>>, ApiError> {
    let db = &state.read();
    let dm = resolve_dm(db, id, &user).await?;
    Ok(Json(
        pinned_messages(
            Some(&user),
            db,
            Pinned::Dm(dm.key()),
            &HistoryFloor::NONE,
            pins_listed(),
        )
        .await?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::messages::{send_thread_message, thread_messages};
    use crate::api::test_util::{add_member, done, mem_user, temp_state};
    use crate::db::now;
    use crate::limits::Limits;
    use axum::extract::Query;

    async fn exec(db: &Db, sql: &str) {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(db)
            .await
            .expect(sql);
    }

    async fn id_of(db: &Db, sql: &str) -> i64 {
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .fetch_one(db)
            .await
            .expect(sql)
            .try_get(0)
            .expect("id")
    }

    async fn count(db: &Db, sql: &str) -> i64 {
        id_of(db, sql).await
    }

    async fn add_user(db: &Db, name: &str) {
        crate::db::NewUser::plain(name)
            .shown(&name.to_uppercase())
            .at(1)
            .add(db)
            .await;
    }

    async fn post(db: &Db, cid: Option<i64>, dm: Option<i64>, author: &str, at: i64) -> i64 {
        sqlx::query("INSERT INTO messages(channel_id, dm_id, author, content, created_at) VALUES($1, $2, $3, 'secret words', $4) RETURNING id")
            .bind(cid)
            .bind(dm)
            .bind(author)
            .bind(at)
            .fetch_one(db)
            .await
            .expect("message")
            .try_get(0)
            .expect("id")
    }

    async fn pin(state: &AppState, who: &str, id: i64) -> Result<(), ApiError> {
        pin_message(State(state.clone()), Path(id), Authed(mem_user(who, false)))
            .await
            .map(|_| ())
    }

    async fn unpin(state: &AppState, who: &str, id: i64) -> Result<(), ApiError> {
        unpin_message(State(state.clone()), Path(id), Authed(mem_user(who, false)))
            .await
            .map(|_| ())
    }

    async fn pins_of(state: &AppState, who: Option<&str>, cid: i64) -> Result<Vec<i64>, ApiError> {
        channel_pins(
            State(state.clone()),
            MaybeAuthed(who.map(|w| mem_user(w, false))),
            HeaderMap::new(),
            Path(cid),
        )
        .await
        .map(|Json(list)| list.iter().map(|m| m.id).collect())
    }

    fn code(res: Result<(), ApiError>) -> Option<(StatusCode, String)> {
        res.err().map(|ApiError(code, e, _)| (code, e))
    }

    fn events(rx: &mut tokio::sync::broadcast::Receiver<WsEvent>) -> Vec<String> {
        std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(|ev| match ev {
                WsEvent::Message { message, .. } => Some(format!(
                    "message {} by {} '{}' -> {:?}",
                    message.kind, message.author.username, message.content, message.pin_message_id
                )),
                WsEvent::MessagePinned {
                    message_id,
                    pinned_by,
                    at:
                        crate::ws::At {
                            channel_id, dm_id, ..
                        },
                    ..
                } => Some(format!(
                    "pinned {message_id} by {pinned_by} c{channel_id:?} d{dm_id:?}"
                )),
                WsEvent::MessageUnpinned { message_id, .. } => {
                    Some(format!("unpinned {message_id}"))
                }
                _ => None,
            })
            .collect()
    }

    async fn world(tag: &str) -> (AppState, std::path::PathBuf, i64) {
        let (state, path) = temp_state(tag).await;
        let db = &state.db;
        for name in ["alice", "bob", "carol", "dora", "nina"] {
            add_user(db, name).await;
        }
        let pins = Perm::DeleteMessages as i64 | Perm::PinMessages as i64;
        add_member(db, "rchat", "alice", 1, pins, 1).await;
        add_member(db, "rchat", "bob", 0, 0, 1).await;
        add_member(db, "rchat", "carol", 1, Perm::Kick as i64, 1).await;
        add_member(db, "rchat", "dora", 0, 0, 100).await;
        let cid = id_of(db, "SELECT id FROM channels WHERE server = 'rchat'").await;
        (state, path, cid)
    }

    use crate::api::access::perms::Perm;

    #[tokio::test]
    async fn disabled_pins_preserve_the_list_and_allow_unpinning() {
        let (state, path, cid) = world("pins_switch").await;
        let db = &state.db;
        let channel_msg = post(db, Some(cid), None, "alice", 10).await;
        let dm = id_of(
            db,
            "INSERT INTO dms(user_a,user_b) VALUES('alice','alice') RETURNING id",
        )
        .await;
        let dm_msg = post(db, None, Some(dm), "alice", 10).await;
        for (msg, in_dm) in [(channel_msg, false), (dm_msg, true)] {
            pin(&state, "alice", msg).await.expect("earlier pin");
            if in_dm {
                sqlx::query("UPDATE settings SET value='0' WHERE key='pins'")
                    .execute(db)
                    .await
                    .expect("site switch");
                crate::api::Settings::forget(db);
            } else {
                sqlx::query("INSERT INTO channel_features(channel_id, server, feature, enabled) VALUES($1,'rchat','pins',0)").bind(cid).execute(db).await.expect("channel switch");
                assert_eq!(
                    pins_of(&state, Some("alice"), cid).await.expect("pins"),
                    vec![msg]
                );
            }
            let refused = pin(&state, "alice", msg)
                .await
                .expect_err("pinning disabled");
            let reason = refused.reason().expect("switch refusal");
            assert_eq!(reason.control.as_deref(), Some("pins"));
            assert_eq!(
                reason.kind,
                if in_dm {
                    crate::api::ReasonKind::OffSite
                } else {
                    crate::api::ReasonKind::OffChannel
                }
            );
            assert!(pinned_at(db, msg).await.expect("earlier pin").is_some());
            unpin(&state, "alice", msg).await.expect("remove old pin");
            assert_eq!(pinned_at(db, msg).await.expect("unpinned"), None);
        }
        done(state, path).await;
    }

    #[tokio::test]
    async fn manage_messages_pins_top_level_user_messages_with_a_notice() {
        let (state, path, cid) = world("pins_perms").await;
        let db = &state.db;
        let msg = post(db, Some(cid), None, "bob", 5).await;
        let reply = id_of(db, &format!("INSERT INTO messages(channel_id, thread_root_id, author, content, created_at) VALUES({cid}, {msg}, 'bob', 'reply', 6) RETURNING id")).await;
        let call = id_of(db, &format!("INSERT INTO messages(channel_id, author, content, kind, created_at) VALUES({cid}, 'bob', '', 'call', 6) RETURNING id")).await;
        let mut rx = state.hub.subscribe();

        let forbidden = Some((
            StatusCode::FORBIDDEN,
            "No permission to pin messages in this channel".to_string(),
        ));
        assert_eq!(code(pin(&state, "bob", msg).await), forbidden);
        assert_eq!(
            code(pin(&state, "carol", msg).await),
            forbidden,
            "kick only"
        );
        assert_eq!(
            code(pin(&state, "nina", msg).await),
            Some((StatusCode::FORBIDDEN, "Not a member".to_string()))
        );
        assert_eq!(
            code(pin(&state, "alice", 999_999).await),
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        let bad = Some((
            StatusCode::BAD_REQUEST,
            "Cannot pin this message".to_string(),
        ));
        assert_eq!(code(pin(&state, "alice", reply).await), bad);
        assert_eq!(code(pin(&state, "alice", call).await), bad);
        assert!(events(&mut rx).is_empty());

        pin(&state, "alice", msg).await.expect("pin");
        assert_eq!(
            events(&mut rx),
            vec![
                format!("message pin by alice '' -> Some({msg})"),
                format!("pinned {msg} by alice c Some({cid}) dNone").replace("c Some", "cSome"),
            ]
        );
        let notice = id_of(db, "SELECT id FROM messages WHERE kind = 'pin'").await;
        let loaded = load_message(db, notice, Quotes::Skip)
            .await
            .expect("load")
            .expect("notice");
        assert_eq!((loaded.kind.as_str(), loaded.content.as_str()), ("pin", ""));
        assert_eq!(loaded.pin_message_id, Some(msg));
        assert_eq!(loaded.channel_id, Some(cid));
        assert!(loaded.pinned_at.is_none());
        assert_eq!(
            code(pin(&state, "alice", notice).await),
            bad,
            "pin notices cannot be pinned"
        );
        let pinned = load_message(db, msg, Quotes::Skip)
            .await
            .expect("load")
            .expect("pinned");
        assert!(pinned.pinned_at.is_some_and(|t| (now() - t).abs() < 5));
        assert_eq!(
            count(db, &format!("SELECT COUNT(*) FROM messages WHERE id = {msg} AND pinned_by = 'alice' AND pinned_at > 1000000000000")).await,
            1,
            "stored in milliseconds"
        );

        pin(&state, "alice", msg).await.expect("pin again");
        assert!(events(&mut rx).is_empty(), "pinning twice changes nothing");
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE kind = 'pin'").await,
            1
        );

        assert_eq!(code(unpin(&state, "bob", msg).await), forbidden);
        unpin(&state, "alice", msg).await.expect("unpin");
        assert_eq!(events(&mut rx), vec![format!("unpinned {msg}")]);
        assert_eq!(
            count(db, "SELECT COUNT(*) FROM messages WHERE kind = 'pin'").await,
            1,
            "unpinning adds no message"
        );
        unpin(&state, "alice", msg).await.expect("unpin again");
        assert!(events(&mut rx).is_empty());
        assert_eq!(
            pins_of(&state, Some("bob"), cid).await.expect("list"),
            Vec::<i64>::new()
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn pins_list_newest_first_and_respect_read_history() {
        let (state, path, cid) = world("pins_list").await;
        let db = &state.db;
        let old = post(db, Some(cid), None, "bob", 50).await;
        let newer = post(db, Some(cid), None, "bob", 150).await;
        let third = post(db, Some(cid), None, "bob", 160).await;
        for id in [newer, old, third] {
            pin(&state, "alice", id).await.expect("pin");
        }
        assert_eq!(
            pins_of(&state, Some("bob"), cid).await.expect("list"),
            vec![third, old, newer],
            "most recently pinned first"
        );
        assert_eq!(
            pins_of(&state, None, cid).await.expect("guest"),
            vec![third, old, newer]
        );
        exec(db, &format!("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES({cid}, 'u:dora', 1, 1, 0), ({cid}, 'u:bob', 1, 1, 1), ({cid}, 'u:alice', 1, 1, 1)")).await;
        crate::api::test_util::restrict_ruled(db).await;
        assert_eq!(
            pins_of(&state, Some("dora"), cid)
                .await
                .expect("no history"),
            vec![third, newer],
            "pins older than the viewer's floor are left out"
        );
        assert_eq!(
            code(pin(&state, "alice", 999).await).map(|c| c.0),
            Some(StatusCode::NOT_FOUND)
        );

        let page: crate::api::messages::PageQuery = serde_json::from_str("{}").expect("page query");
        let rows = |who: &str| {
            crate::api::messages::channel_messages(
                State(state.clone()),
                MaybeAuthed(Some(mem_user(who, false))),
                HeaderMap::new(),
                Path(cid),
                Query(page),
            )
        };
        let Json(list) = rows("dora").await.expect("dora list");
        let links: Vec<Option<i64>> = list
            .iter()
            .filter(|m| m.kind == "pin")
            .map(|m| m.pin_message_id)
            .collect();
        assert_eq!(
            links,
            vec![Some(newer), None, Some(third)],
            "no link to a message before the floor"
        );
        assert!(
            list.iter()
                .all(|m| m.content != "secret words" || m.id != old)
        );
        let Json(list) = rows("bob").await.expect("bob list");
        let links: Vec<Option<i64>> = list
            .iter()
            .filter(|m| m.kind == "pin")
            .map(|m| m.pin_message_id)
            .collect();
        assert_eq!(links, vec![Some(newer), Some(old), Some(third)]);

        exec(db, &format!("DELETE FROM messages WHERE id = {old}")).await;
        assert_eq!(
            pins_of(&state, Some("bob"), cid).await.expect("list"),
            vec![third, newer],
            "deleting a pinned message removes the pin"
        );
        let Json(list) = rows("bob").await.expect("bob list");
        let links: Vec<Option<i64>> = list
            .iter()
            .filter(|m| m.kind == "pin")
            .map(|m| m.pin_message_id)
            .collect();
        assert_eq!(links, vec![Some(newer), None, Some(third)]);

        let hidden = id_of(db, "INSERT INTO channels(server, name, created_at) VALUES('rchat', 'staff', 1) RETURNING id").await;
        exec(db, &format!("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES({hidden}, 'r:0', 0, 1, 1), ({hidden}, 'u:alice', 1, 1, 1)")).await;
        crate::api::test_util::restrict_ruled(db).await;
        let secret = post(db, Some(hidden), None, "alice", 170).await;
        pin(&state, "alice", secret).await.expect("pin hidden");
        assert_eq!(
            pins_of(&state, Some("bob"), hidden)
                .await
                .err()
                .map(|e| e.0),
            Some(StatusCode::NOT_FOUND)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn pins_are_capped_per_channel_and_dm() {
        let (state, path, cid) = world("pins_cap").await;
        let db = &state.db;
        let max = Limits::default().channel_pins_max;
        for n in 0..max - 1 {
            let id = post(db, Some(cid), None, "bob", 10 + n).await;
            exec(
                db,
                &format!(
                    "UPDATE messages SET pinned_at = {}, pinned_by = 'alice' WHERE id = {id}",
                    1000 + n
                ),
            )
            .await;
        }
        let last = post(db, Some(cid), None, "bob", 500).await;
        let over = post(db, Some(cid), None, "bob", 501).await;
        pin(&state, "alice", last).await.expect("the 100th pin");
        assert_eq!(
            code(pin(&state, "alice", over).await),
            Some((
                StatusCode::CONFLICT,
                "This channel has reached the pin limit".to_string()
            ))
        );
        pin(&state, "alice", last)
            .await
            .expect("re-pinning at the cap is fine");
        assert_eq!(
            pins_of(&state, Some("bob"), cid).await.expect("list").len() as i64,
            max
        );
        unpin(&state, "alice", last).await.expect("unpin");
        pin(&state, "alice", over).await.expect("room again");

        let dm = id_of(
            db,
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id",
        )
        .await;
        for n in 0..max {
            let id = post(db, None, Some(dm), "alice", 10 + n).await;
            exec(
                db,
                &format!(
                    "UPDATE messages SET pinned_at = {}, pinned_by = 'bob' WHERE id = {id}",
                    1000 + n
                ),
            )
            .await;
        }
        let extra = post(db, None, Some(dm), "bob", 600).await;
        assert_eq!(
            code(pin(&state, "bob", extra).await),
            Some((
                StatusCode::CONFLICT,
                "This conversation has reached the pin limit".to_string()
            ))
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn the_pin_cap_is_configurable_and_lowering_it_unpins_nothing() {
        let (state, path, cid) = world("pins_cap_set").await;
        let with = |most: i64| {
            state.clone().with_limits(std::sync::Arc::new(Limits {
                channel_pins_max: most,
                ..Limits::default()
            }))
        };
        let two = with(2);
        let ids = [
            post(&state.db, Some(cid), None, "bob", 10).await,
            post(&state.db, Some(cid), None, "bob", 11).await,
            post(&state.db, Some(cid), None, "bob", 12).await,
        ];
        pin(&two, "alice", ids[0]).await.expect("first");
        pin(&two, "alice", ids[1]).await.expect("second");
        let over = pin(&two, "alice", ids[2]).await.expect_err("third");
        assert_eq!(over.0, StatusCode::CONFLICT);
        assert_eq!(
            over.2.and_then(|r| r.control).as_deref(),
            Some("channel_pins_max")
        );
        let one = with(1);
        assert_eq!(
            pins_of(&one, Some("bob"), cid).await.expect("list").len(),
            2,
            "pins from before the cap was lowered stay listed"
        );
        assert!(pin(&one, "alice", ids[2]).await.is_err());
        pin(&with(3), "alice", ids[2]).await.expect("a raised cap");
        done(state, path).await;
    }

    #[tokio::test]
    async fn either_dm_participant_pins_and_outsiders_get_404() {
        let (state, path, _) = world("pins_dm").await;
        let db = &state.db;
        let dm = id_of(
            db,
            "INSERT INTO dms(user_a, user_b) VALUES('alice', 'bob') RETURNING id",
        )
        .await;
        let a = post(db, None, Some(dm), "alice", 10).await;
        let b = post(db, None, Some(dm), "alice", 11).await;
        let mut rx = state.hub.subscribe();
        assert_eq!(
            code(pin(&state, "carol", a).await),
            Some((StatusCode::NOT_FOUND, "Not found".to_string()))
        );
        pin(&state, "bob", a)
            .await
            .expect("bob pins alice's message");
        pin(&state, "alice", b).await.expect("alice pins her own");
        assert_eq!(
            events(&mut rx),
            vec![
                format!("message pin by bob '' -> Some({a})"),
                format!("pinned {a} by bob cNone dSome({dm})"),
                format!("message pin by alice '' -> Some({b})"),
                format!("pinned {b} by alice cNone dSome({dm})"),
            ]
        );
        let list =
            |who: &str| dm_pins(State(state.clone()), Path(dm), Authed(mem_user(who, false)));
        let Json(got) = list("alice").await.expect("alice");
        assert_eq!(got.iter().map(|m| m.id).collect::<Vec<_>>(), vec![b, a]);
        assert!(got.iter().all(|m| m.pinned_at.is_some()));
        assert_eq!(
            list("carol").await.err().map(|e| e.0),
            Some(StatusCode::NOT_FOUND)
        );
        assert_eq!(
            code(unpin(&state, "carol", a).await).map(|c| c.0),
            Some(StatusCode::NOT_FOUND)
        );
        unpin(&state, "alice", a)
            .await
            .expect("either participant unpins");
        let Json(got) = list("bob").await.expect("bob");
        assert_eq!(got.iter().map(|m| m.id).collect::<Vec<_>>(), vec![b]);
        done(state, path).await;
    }

    #[tokio::test]
    async fn replays_follow_the_stored_pin_state() {
        let (state, path, cid) = world("pins_replay").await;
        let db = &state.db;
        let msg = post(db, Some(cid), None, "bob", 5).await;
        let pinned = |pinned_at| WsEvent::MessagePinned {
            at: crate::ws::At {
                server: Some("rchat".to_string()),
                channel_id: Some(cid),
                dm_id: None,
                dm_users: None,
            },
            message_id: msg,
            pinned_at,
            pinned_by: "alice".to_string(),
        };
        let unpinned = WsEvent::MessageUnpinned {
            at: crate::ws::At {
                server: Some("rchat".to_string()),
                channel_id: Some(cid),
                dm_id: None,
                dm_users: None,
            },
            message_id: msg,
        };
        assert!(crate::ws::current(&state, pinned(1)).await.is_none());
        assert!(crate::ws::current(&state, unpinned.clone()).await.is_some());
        pin(&state, "alice", msg).await.expect("pin");
        let at = pinned_at(db, msg).await.expect("read").expect("pinned");
        match crate::ws::current(&state, pinned(1)).await {
            Some(WsEvent::MessagePinned { pinned_at, .. }) => assert_eq!(pinned_at, at),
            _ => panic!("replay of a live pin"),
        }
        assert!(crate::ws::current(&state, unpinned).await.is_none());
        done(state, path).await;
    }

    #[tokio::test]
    async fn threads_do_not_start_on_pin_notices() {
        let (state, path, cid) = world("pins_thread").await;
        let db = &state.db;
        let msg = post(db, Some(cid), None, "bob", 5).await;
        pin(&state, "alice", msg).await.expect("pin");
        let notice = id_of(db, "SELECT id FROM messages WHERE kind = 'pin'").await;
        let reply = |id| {
            send_thread_message(
                State(state.clone()),
                Path(id),
                Authed(mem_user("bob", false)),
                Json(serde_json::from_str(r#"{"content":"hi"}"#).expect("req")),
            )
        };
        let bad = StatusCode::BAD_REQUEST;
        assert_eq!(
            reply(notice).await.err().map(|ApiError(c, _, _)| c),
            Some(bad)
        );
        let listed = thread_messages(
            State(state.clone()),
            MaybeAuthed(Some(mem_user("bob", false))),
            HeaderMap::new(),
            Path(notice),
            Query::try_from_uri(&"/thread".parse().expect("uri")).expect("query"),
        )
        .await;
        assert_eq!(listed.err().map(|ApiError(c, _, _)| c), Some(bad));
        assert!(reply(msg).await.is_ok());
        assert_eq!(
            count(
                db,
                "SELECT COUNT(*) FROM messages WHERE thread_root_id IS NOT NULL"
            )
            .await,
            1
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn repinning_soon_adds_no_second_notice() {
        let (state, path, cid) = world("pins_notice_throttle").await;
        let db = &state.db;
        let msg = post(db, Some(cid), None, "bob", 5).await;
        for _ in 0..3 {
            pin(&state, "alice", msg).await.expect("pin");
            unpin(&state, "alice", msg).await.expect("unpin");
        }
        assert_eq!(
            id_of(
                db,
                &format!(
                    "SELECT COUNT(*) FROM messages WHERE kind = 'pin' AND pin_message_id = {msg}"
                )
            )
            .await,
            1
        );
        sqlx::query("UPDATE messages SET created_at = created_at - $1 WHERE kind = 'pin'")
            .bind(PIN_NOTICE_SECS + 1)
            .execute(db)
            .await
            .expect("age");
        pin(&state, "alice", msg).await.expect("pin later");
        assert_eq!(
            id_of(
                db,
                &format!(
                    "SELECT COUNT(*) FROM messages WHERE kind = 'pin' AND pin_message_id = {msg}"
                )
            )
            .await,
            2
        );
        done(state, path).await;
    }
}
