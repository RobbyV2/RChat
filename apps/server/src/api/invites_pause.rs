use axum::Json;
use axum::extract::{Path, State};
use rchat_place::invites::{PauseFor, pause_until};
use serde::Deserialize;
use utoipa::ToSchema;

use crate::api::access::{Proof, ServerAccess, grants, resolve_server};
use crate::api::audit::{self, Action, Details, Entry};
use crate::api::servers::guard_rchat;
use crate::api::{ApiError, ApiErrorBody, Authed, JoinPause, OkResp, ok};
use crate::db::{User, lock_server};
use crate::state::AppState;
use crate::ws::WsEvent;

/// How long new memberships and guest grants are paused.
#[derive(Deserialize, ToSchema)]
pub struct PauseInvites {
    /// Hours to pause for: 1, 6 or 24. Send null to pause until resumed.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(required)]
    hours: Option<i64>,
}

/// Pause server invites
///
/// Stops new memberships by name, password and invite, and new guest grants. Members and
/// existing guest grants keep their access. Links may still be made during the pause.
/// Requires Manage invites. Emits a server update.
#[utoipa::path(put, path = "/api/v1/servers/{name}/invites/pause", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    request_body = PauseInvites,
    responses((status = 200, description = "When the pause ends", body = JoinPause),
              (status = 400, description = "Unsupported number of hours", body = ApiErrorBody),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage invites, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 422, description = "Malformed request body", content_type = "text/plain", body = String),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn pause_invites(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Json(req): Json<PauseInvites>,
) -> Result<Json<JoinPause>, ApiError> {
    let access = server(&state, &user, &name).await?;
    let manage = access.grant::<grants::ManageInvites>(&state.db).await?;
    let invalid = || ApiError::invalid("Choose 1, 6 or 24 hours, or until resumed", "hours");
    let duration = match req.hours {
        Some(h) => PauseFor::Hours(u8::try_from(h).map_err(|_| invalid())?),
        None => PauseFor::UntilResumed,
    };
    let now = state.clock.unix();
    let pause = JoinPause {
        until: pause_until(duration, now).map_err(|_| invalid())?,
    };
    pause_in(&state, &manage.managing(), Some(&pause), now).await?;
    Ok(Json(pause))
}

/// Resume server invites
///
/// Allows new memberships and guest grants again under the server's join mode.
/// Requires Manage invites. Emits a server update.
#[utoipa::path(delete, path = "/api/v1/servers/{name}/invites/pause", tag = "Servers",
    params(("name" = String, Path, description = "Server name, case-insensitive")),
    responses((status = 200, description = "Invites are open", body = OkResp),
              (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody),
              (status = 403, description = "Missing Manage invites, or the built-in server", body = ApiErrorBody),
              (status = 404, description = "No access to the server", body = ApiErrorBody),
              (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn resume_invites(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let access = server(&state, &user, &name).await?;
    let manage = access.grant::<grants::ManageInvites>(&state.db).await?;
    pause_in(&state, &manage.managing(), None, state.clock.unix()).await?;
    Ok(ok())
}

async fn server(state: &AppState, user: &User, name: &str) -> Result<ServerAccess, ApiError> {
    let access = resolve_server(&state.db, name, Some(user), &Proof::none()).await?;
    guard_rchat(&state.db, access.name()).await?;
    Ok(access)
}

/// Pauses the server's joins until `pause` ends, or resumes them with `None`: the write, the
/// audit entry and the server update. Pausing by hand and an automation's pause both go
/// through it.
pub(crate) async fn pause_in<B: grants::PausesJoins>(
    state: &AppState,
    manage: &grants::Managing<'_, B>,
    pause: Option<&JoinPause>,
    now: i64,
) -> Result<(), ApiError> {
    let access = manage.access();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, access.name()).await?;
    let until = pause.and_then(|p| p.until);
    sqlx::query("UPDATE servers SET joins_paused_at = $2, joins_paused_until = $3 WHERE name = $1")
        .bind(access.name())
        .bind(pause.map(|_| now))
        .bind(until)
        .execute(&mut *tx)
        .await?;
    let action = if pause.is_some() {
        Action::InvitesPause
    } else {
        Action::InvitesResume
    };
    audit::record(
        &mut tx,
        Entry::new(access.name(), manage.actor(), action)
            .details(Details::new().set("until", until)),
    )
    .await?;
    tx.commit().await?;
    let mut server = access.lite().clone();
    server.joins_paused = pause.cloned();
    state.hub.broadcast(WsEvent::ServerUpdated { server });
    Ok(())
}
