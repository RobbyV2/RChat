//! A member's own choice of how one server shows them while they are connected.

use axum::Json;
use axum::extract::{Path, State};
use rchat_place::presence::Choice;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::{PresenceRight, Proof, acting_on, resolve_server};
use crate::api::{ApiError, ApiErrorBody, Authed};
use crate::db::Db;
use crate::state::AppState;
use crate::ws::WsEvent;

/// How one server shows the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ServerPresence {
    /// The server's name.
    pub server: String,
    /// `default` follows the account's Appear offline setting, `online` shows the caller while
    /// they are connected, `offline` hides them there.
    pub choice: Choice,
}

/// The caller's choices in the servers they are a member of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PresenceChoices {
    /// One entry per server with a choice other than `default`, by server name.
    pub choices: Vec<ServerPresence>,
}

/// The caller's new choice for one server.
#[derive(Deserialize, ToSchema)]
pub struct PresencePatch {
    /// `default`, `online` or `offline`.
    pub choice: Choice,
}

/// List your status choices per server
///
/// Returns the servers where the caller chose to show online or to appear offline, whatever
/// their account's Appear offline setting says. Servers left on the default are not listed, nor
/// are servers the caller is no longer a member of. A server whose `appear_offline` feature is
/// off shows every connected member and ignores the choice. General rate-limit bucket.
#[utoipa::path(
    get,
    path = "/api/v1/me/presence",
    tag = "Account",
    responses(
        (status = 200, description = "The caller's choices", body = PresenceChoices),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn my_presence(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<PresenceChoices>, ApiError> {
    let choices = sqlx::query(
        "SELECT p.server, p.choice FROM presence_choices p JOIN members m ON m.server = p.server AND m.username = p.username WHERE p.username = $1 ORDER BY p.server",
    )
    .bind(&user.username)
    .fetch_all(&state.read())
    .await?
    .iter()
    .filter_map(|row| {
        let choice = Choice::parse(&row.try_get::<String, _>(1).ok()?)?;
        Some(ServerPresence {
            server: row.try_get(0).ok()?,
            choice,
        })
    })
    .collect();
    Ok(Json(PresenceChoices { choices }))
}

/// Choose your status in a server
///
/// Sets how this server shows the caller while they are connected: `default` follows their
/// account's Appear offline setting, `online` shows them, `offline` hides them. Nothing changes
/// outside this server. Only for signed-in members. While the server's `appear_offline` feature
/// is off it shows every connected member; the choice is kept and applies once the feature is
/// on again. Emits `presence_choice` to the caller's connections, and `presence_changed` to the
/// server when the caller starts or stops showing online there. General rate-limit bucket.
#[utoipa::path(
    put,
    path = "/api/v1/servers/{name}/presence",
    tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = PresencePatch,
    responses(
        (status = 200, description = "The caller's choice in the server", body = ServerPresence),
        (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
        (status = 403, description = "`Not a member`", body = ApiErrorBody),
        (status = 404, description = "`Server not found or wrong password`: no such server, or one you have no access to (identical responses)", body = ApiErrorBody),
        (status = 422, description = "The body is not valid for this schema (plain-text framework error)", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)
    ),
    security(("bearer" = []))
)]
pub(crate) async fn put_presence(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<PresencePatch>,
) -> Result<Json<ServerPresence>, ApiError> {
    let user = acting_on(&user, &user.username);
    let access = resolve_server(&state.db, &name, Some(&user), &Proof::none()).await?;
    let right = access.own_presence()?;
    let PresencePatch { choice } = req;
    store(&state.db, &right, choice).await?;
    state.hub.broadcast(WsEvent::PresenceChoice {
        username: right.username().to_string(),
        server: right.server().to_string(),
        choice,
    });
    Ok(Json(ServerPresence {
        server: right.server().to_string(),
        choice,
    }))
}

async fn store(db: &Db, right: &PresenceRight, choice: Choice) -> sqlx::Result<()> {
    match choice {
        Choice::Default => {
            sqlx::query("DELETE FROM presence_choices WHERE server = $1 AND username = $2")
                .bind(right.server())
                .bind(right.username())
                .execute(db)
                .await?;
        }
        Choice::Online | Choice::Offline => {
            sqlx::query("INSERT INTO presence_choices(server, username, choice) VALUES($1, $2, $3) ON CONFLICT(server, username) DO UPDATE SET choice = $3")
                .bind(right.server())
                .bind(right.username())
                .bind(choice.as_str())
                .execute(db)
                .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::access::switches::FeaturesPatch;
    use crate::api::place_features::update_server_features;
    use crate::api::test_util::{add_member, each_db, mem_user};
    use crate::db::now;
    use axum::http::StatusCode;
    use serde_json::json;

    /// A server only its members open (`club`) with `bob` its admin and `alice` a member, and an
    /// open one (`plaza`) neither is in.
    async fn places(db: &Db) {
        for sql in [
            "INSERT INTO servers(name, display_name, created_at, password_hash, join_mode) VALUES('club', 'Club', 1, 'x', 'password')",
            "INSERT INTO servers(name, display_name, created_at) VALUES('plaza', 'Plaza', 1)",
        ] {
            sqlx::query(sql).execute(db).await.expect(sql);
        }
        add_member(db, "club", "alice", 0, 0, now()).await;
        add_member(db, "club", "bob", 1, 0, now()).await;
    }

    async fn choose(
        state: &AppState,
        who: &str,
        server: &str,
        choice: Choice,
    ) -> Result<ServerPresence, ApiError> {
        put_presence(
            State(state.clone()),
            Authed(mem_user(who, false)),
            Path(server.to_string()),
            Json(PresencePatch { choice }),
        )
        .await
        .map(|j| j.0)
    }

    async fn mine(state: &AppState, who: &str) -> Vec<(String, Choice)> {
        my_presence(State(state.clone()), Authed(mem_user(who, false)))
            .await
            .expect("choices")
            .0
            .choices
            .into_iter()
            .map(|c| (c.server, c.choice))
            .collect()
    }

    #[tokio::test]
    async fn a_member_chooses_their_status_per_server() {
        for (state, temp) in each_db("presence_choice").await {
            places(&state.db).await;
            let mut rx = state.hub.subscribe();
            assert!(mine(&state, "alice").await.is_empty());
            let set = choose(&state, "alice", "Club", Choice::Offline)
                .await
                .expect("offline");
            assert_eq!((set.server.as_str(), set.choice), ("club", Choice::Offline));
            assert!(matches!(
                rx.try_recv(),
                Ok(WsEvent::PresenceChoice { username, server, choice: Choice::Offline })
                    if username == "alice" && server == "club"
            ));
            assert_eq!(
                mine(&state, "alice").await,
                vec![("club".to_string(), Choice::Offline)]
            );
            assert!(mine(&state, "bob").await.is_empty());
            choose(&state, "alice", "club", Choice::Online)
                .await
                .expect("online");
            assert_eq!(
                mine(&state, "alice").await,
                vec![("club".to_string(), Choice::Online)]
            );
            choose(&state, "alice", "club", Choice::Default)
                .await
                .expect("default");
            assert!(mine(&state, "alice").await.is_empty());
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn only_a_member_chooses_and_a_closed_server_answers_as_a_missing_one() {
        for (state, temp) in each_db("presence_denied").await {
            places(&state.db).await;
            let mut rx = state.hub.subscribe();
            let closed = choose(&state, "carol", "club", Choice::Offline)
                .await
                .expect_err("no access");
            let missing = choose(&state, "carol", "nowhere", Choice::Offline)
                .await
                .expect_err("no server");
            assert_eq!(closed.status(), StatusCode::NOT_FOUND);
            assert_eq!((closed.status(), &closed.1), (missing.status(), &missing.1));
            let open = choose(&state, "carol", "plaza", Choice::Offline)
                .await
                .expect_err("not a member");
            assert_eq!(open.status(), StatusCode::FORBIDDEN);
            let staff = put_presence(
                State(state.clone()),
                Authed(mem_user("root", true)),
                Path("club".to_string()),
                Json(PresencePatch {
                    choice: Choice::Offline,
                }),
            )
            .await
            .map(|j| j.0)
            .expect_err("a site admin who is not a member");
            assert_eq!((staff.status(), &staff.1), (closed.status(), &closed.1));
            assert!(rx.try_recv().is_err());
            let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM presence_choices")
                .fetch_one(&state.db)
                .await
                .expect("rows");
            assert_eq!(rows, 0);
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn a_choice_left_behind_is_not_listed_and_the_rule_reaches_the_server() {
        for (state, temp) in each_db("presence_rule").await {
            places(&state.db).await;
            choose(&state, "alice", "club", Choice::Offline)
                .await
                .expect("offline");
            let mut rx = state.hub.subscribe();
            let patch: FeaturesPatch =
                serde_json::from_value(json!({ "features": { "appear_offline": false } }))
                    .expect("patch");
            let denied = update_server_features(
                State(state.clone()),
                Authed(mem_user("alice", false)),
                Path("club".to_string()),
                Json(
                    serde_json::from_value(json!({ "features": { "appear_offline": false } }))
                        .expect("patch"),
                ),
            )
            .await
            .expect_err("a member without Manage server");
            assert_eq!(denied.status(), StatusCode::FORBIDDEN);
            let _ = update_server_features(
                State(state.clone()),
                Authed(mem_user("bob", false)),
                Path("club".to_string()),
                Json(patch),
            )
            .await
            .expect("off");
            let told = std::iter::from_fn(|| rx.try_recv().ok())
                .find_map(|ev| match ev {
                    WsEvent::ServerUpdated { server } => Some(server),
                    _ => None,
                })
                .expect("server_updated");
            assert_eq!(told.name, "club");
            assert!(!crate::api::access::members_can_hide(&told.features));
            let off: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM server_features WHERE server = 'club' AND feature = 'appear_offline' AND enabled = 0",
            )
            .fetch_one(&state.db)
            .await
            .expect("row");
            assert_eq!(off, 1);
            assert_eq!(
                mine(&state, "alice").await,
                vec![("club".to_string(), Choice::Offline)],
                "the choice is kept while the server shows everyone"
            );
            sqlx::query("DELETE FROM members WHERE server = 'club' AND username = 'alice'")
                .execute(&state.db)
                .await
                .expect("leave");
            assert!(mine(&state, "alice").await.is_empty());
            temp.done(state).await;
        }
    }
}
