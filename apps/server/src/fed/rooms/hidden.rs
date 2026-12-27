//! Instance moderation of a retained copy. A hide changes local reads only.
//! Never alter an admitted event, delete the payload, or sign as a moderator.
use super::*;
use crate::api::admin::SiteAdmin;
use axum::extract::Query;
use utoipa::IntoParams;

mod visibility;
pub(crate) use visibility::{
    event_visible, file_visible, media_visible, media_visible_on, member_visible,
};
#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/fed/rooms", get(admin_fed_rooms))
        .route("/admin/fed/rooms/{room}/hidden", get(admin_fed_room_hides))
        .route(
            "/admin/fed/rooms/{room}/actions",
            axum::routing::post(admin_fed_room_action),
        )
}

/// Page through shared servers kept by this instance or one server's local rules.
#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HeldRoomQuery {
    /// An opaque continuation from the previous page.
    cursor: Option<String>,
}

/// A local copy held for a server on another instance.
#[derive(Serialize, ToSchema)]
pub struct HeldRoom {
    /// Immutable room id.
    room: String,
    /// Local server key.
    server: String,
    /// Server name at its home instance.
    original: String,
    /// Host and optional port of the home instance.
    home: String,
    /// Sharing state, including a retained copy after leaving.
    state: String,
    /// Number of local hide rules.
    hidden: i64,
}

/// One page of shared servers held on this instance.
#[derive(Serialize, ToSchema)]
pub struct HeldRoomPage {
    /// Up to fifty local copies ordered by id.
    items: Vec<HeldRoom>,
    /// The next page, if any.
    next: Option<String>,
}

/// One local rule. There is no actor in a server's projected history.
#[derive(Serialize, ToSchema)]
pub struct RoomHide {
    /// One of event, file or host.
    kind: String,
    /// Signed message event id, SHA-256 of a file or member instance.
    target: String,
    /// Private explanation for local site administrators.
    reason: Option<String>,
    /// Unix seconds of the most recent change.
    at: i64,
}

/// One page of the local hide rules for a single retained server copy.
#[derive(Serialize, ToSchema)]
pub struct RoomHidePage {
    /// Up to fifty local rules in kind and target order.
    items: Vec<RoomHide>,
    /// The next page, if any.
    next: Option<String>,
}

/// A site administrator's instruction to hide, restore or stop holding a local copy.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RoomAction {
    /// One of hide, unhide or stop.
    action: String,
    /// For hide and unhide, one of event, file or host.
    kind: Option<String>,
    /// A signed event, file digest or host. Hide also accepts a local message id.
    target: Option<String>,
    /// Optional private note of at most 500 characters.
    reason: Option<String>,
    /// Required for stop. The purpose is fed_room_stop, with the immutable room id as context.
    reauth: Option<ReAuthBody>,
}

/// The committed result of a local shared-server moderation action.
#[derive(Serialize, ToSchema)]
pub struct RoomActionResult {
    /// Local rule or holding state changed.
    changed: bool,
    /// Canonical rule target, absent when stopping.
    target: Option<String>,
}

fn admin(user: User) -> Result<SiteAdmin, ApiError> {
    if user.principal.grant().is_some() {
        return Err(not_found());
    }
    SiteAdmin::of(user)
}

/// List copies of shared servers held here
///
/// Only local site administrators can see these copies and the local hide counts.
#[utoipa::path(get,path="/api/v1/admin/fed/rooms",tag="Admin",params(HeldRoomQuery),
    responses((status=200,description="Held server copies",body=HeldRoomPage),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_fed_rooms(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<HeldRoomQuery>,
) -> Result<Json<HeldRoomPage>, ApiError> {
    admin(user)?;
    let after = match query.cursor {
        Some(cursor) => api::decode_cursor(&cursor, 1)?.remove(0),
        None => String::new(),
    };
    let rows = sqlx::query(
        "SELECT r.room,r.server,r.original,r.home,r.state,
            (SELECT COUNT(*) FROM room_hidden h WHERE h.room=r.room) AS hidden
        FROM fed_rooms r WHERE r.home=r.host AND r.state IN ('joining','live','leaving','stopped')
        AND r.room>$1 ORDER BY r.room LIMIT 51",
    )
    .bind(after)
    .fetch_all(&state.db)
    .await?;
    let mut items = Vec::new();
    for r in rows.iter().take(50) {
        items.push(HeldRoom {
            room: r.try_get(0)?,
            server: r.try_get(1)?,
            original: r.try_get(2)?,
            home: r.try_get(3)?,
            state: r.try_get(4)?,
            hidden: r.try_get(5)?,
        });
    }
    let next = items
        .last()
        .filter(|_| rows.len() > 50)
        .map(|r| api::encode_cursor(&[&r.room]));
    Ok(Json(HeldRoomPage { items, next }))
}

async fn held(conn: &mut AnyConnection, room: &str) -> Result<(String, String), ApiError> {
    sqlx::query_as(
        "SELECT server,state FROM fed_rooms WHERE room=$1 AND home=host
        AND state IN ('joining','live','leaving','stopped')",
    )
    .bind(room)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)
}

/// List local hide rules on a shared server
///
/// The list is private to this instance's site administrators.
#[utoipa::path(get,path="/api/v1/admin/fed/rooms/{room}/hidden",tag="Admin",
    params(("room"=String,Path,description="Room id"),HeldRoomQuery),
    responses((status=200,description="Local rules",body=RoomHidePage),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_fed_room_hides(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(room): Path<String>,
    Query(query): Query<HeldRoomQuery>,
) -> Result<Json<RoomHidePage>, ApiError> {
    admin(user)?;
    held(&mut *state.db.acquire().await?, &room).await?;
    let after = match query.cursor {
        Some(cursor) => api::decode_cursor(&cursor, 2)?,
        None => vec![String::new(), String::new()],
    };
    let rows = sqlx::query(
        "SELECT kind,target,reason,at FROM room_hidden WHERE room=$1
        AND (kind>$2 OR (kind=$2 AND target>$3)) ORDER BY kind,target LIMIT 51",
    )
    .bind(room)
    .bind(&after[0])
    .bind(&after[1])
    .fetch_all(&state.db)
    .await?;
    let mut items = Vec::new();
    for r in rows.iter().take(50) {
        items.push(RoomHide {
            kind: r.try_get(0)?,
            target: r.try_get(1)?,
            reason: r.try_get(2)?,
            at: r.try_get(3)?,
        });
    }
    let next = items
        .last()
        .filter(|_| rows.len() > 50)
        .map(|r| api::encode_cursor(&[&r.kind, &r.target]));
    Ok(Json(RoomHidePage { items, next }))
}

fn bad_target() -> ApiError {
    ApiError::invalid(
        "Choose a message, attachment or member instance in this shared server.",
        "target",
    )
}

/// Resolve local ids to signed ids inside the selected room. An unhide must
/// still work after a redaction or expiry removed its original hosted row.
async fn canonical(
    tx: &mut AnyConnection,
    room: &str,
    kind: &str,
    input: &str,
    hide: bool,
) -> Result<String, ApiError> {
    if input.is_empty()
        || input.len() > 300
        || input.trim() != input
        || input.chars().any(char::is_control)
    {
        return Err(bad_target());
    }
    let id = input.parse::<i64>().ok().filter(|id| *id > 0).unwrap_or(0);
    match kind {
        "event" if hide || id != 0 => sqlx::query_scalar(
            "SELECT l.event FROM fed_room_log l
                JOIN fed_room_channels c ON c.room=l.room AND c.ch=l.ch
                WHERE l.room=$1 AND l.layer='c' AND l.message IS NOT NULL AND (l.event=$2 OR l.message=$3)",
        )
        .bind(room)
        .bind(input)
        .bind(id)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found),
        "event" if bytes_of::<32>(input).is_some() => Ok(input.to_owned()),
        "file" if hide || id != 0 => sqlx::query_scalar(
            "SELECT sha256 FROM fed_room_files WHERE room=$1
                AND (sha256=$2 OR media=$3 OR message=$4) LIMIT 1",
        )
        .bind(room)
        .bind(input.to_ascii_lowercase())
        .bind(input)
        .bind(id)
        .fetch_optional(tx)
        .await?
        .ok_or_else(not_found),
        "file" if input.len() == 64 && input.bytes().all(|c| c.is_ascii_hexdigit()) => {
            Ok(input.to_ascii_lowercase())
        }
        "host" => {
            let host = peers::origin(input)
                .filter(|o| o.authority() == input)
                .ok_or_else(bad_target)?;
            if hide
                && sqlx::query(
                    "SELECT 1 FROM fed_room_identities i
                WHERE i.room=$1 AND i.door=$2 AND i.uid IS NULL AND i.secrets IS NULL LIMIT 1",
                )
                .bind(room)
                .bind(host.authority())
                .fetch_optional(tx)
                .await?
                .is_none()
            {
                return Err(not_found());
            }
            Ok(host.authority().to_owned())
        }
        _ => Err(bad_target()),
    }
}

async fn change(
    state: &AppState,
    user: &User,
    room: &str,
    action: &str,
    kind: Option<&str>,
    input: Option<&str>,
    reason: Option<&str>,
) -> Result<RoomActionResult, ApiError> {
    let reason = reason.map(str::trim).filter(|s| !s.is_empty());
    if reason.is_some_and(|s| s.chars().count() > 500 || s.contains('\0')) {
        return Err(ApiError::invalid("Use at most 500 characters.", "reason"));
    }
    let mut tx = db::begin_write(&state.db).await?;
    api::servers::lock_account(&mut tx, &user.username).await?;
    holders::lock_server(&mut tx, room).await?;
    let (_server, status) = held(&mut tx, room).await?;
    // Check the current account id again after taking the room lock.
    let active = db::get_user(&mut *tx, &user.username)
        .await?
        .filter(|actor| actor.uid == user.uid && actor.suspended_at.is_none())
        .ok_or_else(not_found)?;
    admin(active)?;
    let now = state.clock.unix();
    let (target, changed) = match action {
        "hide" | "unhide" => {
            let kind = kind.ok_or_else(bad_target)?;
            let target = canonical(
                &mut tx,
                room,
                kind,
                input.ok_or_else(bad_target)?,
                action == "hide",
            )
            .await?;
            let result = if action == "hide" {
                sqlx::query("INSERT INTO room_hidden(room,kind,target,reason,at) VALUES($1,$2,$3,$4,$5)
                    ON CONFLICT(room,kind,target) DO UPDATE SET reason=excluded.reason,at=excluded.at
                    WHERE COALESCE(room_hidden.reason,'')<>COALESCE(excluded.reason,'')")
                    .bind(room).bind(kind).bind(&target).bind(reason).bind(now).execute(&mut *tx).await?
            } else {
                sqlx::query("DELETE FROM room_hidden WHERE room=$1 AND kind=$2 AND target=$3")
                    .bind(room)
                    .bind(kind)
                    .bind(&target)
                    .execute(&mut *tx)
                    .await?
            };
            (Some(target), result.rows_affected() != 0)
        }
        "stop" if kind.is_none() && input.is_none() => {
            let changed = matches!(status.as_str(), "live" | "joining");
            if changed {
                sqlx::query("UPDATE fed_rooms SET state='leaving',next_at=0,reason=NULL WHERE room=$1 AND home=host")
                    .bind(room).execute(&mut *tx).await?;
                holders::erase_if_idle(&mut tx, room, now).await?;
            }
            (None, changed)
        }
        _ => return Err(ApiError::invalid("Choose hide, unhide or stop.", "action")),
    };
    let audit_action = match action {
        "hide" => "fed.room_hide",
        "unhide" => "fed.room_unhide",
        _ => "fed.room_stop",
    };
    api::instance_audit::record_in(
        &mut tx,
        &user.username,
        audit_action,
        Some(room),
        json!({"kind":kind,"target":target,"reason":reason,"changed":changed}),
        now,
    )
    .await?;
    tx.commit().await?;
    if changed {
        state.hub.reannounce_all();
    }
    Ok(RoomActionResult { changed, target })
}

/// Change a local shared-server rule or stop holding a copy
///
/// Hides and restores local reads only. A stop needs a fresh reauthentication
/// for purpose fed_room_stop with the room id as context.
#[utoipa::path(post,path="/api/v1/admin/fed/rooms/{room}/actions",tag="Admin",
    params(("room"=String,Path,description="Room id")),request_body=RoomAction,
    responses((status=200,description="Local action recorded",body=RoomActionResult),
    (status=400,description="Invalid action or target",body=ApiErrorBody),
    (status=401,description="Fresh confirmation required",body=ApiErrorBody),
    (status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_fed_room_action(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(room): Path<String>,
    Json(req): Json<RoomAction>,
) -> Result<Json<RoomActionResult>, ApiError> {
    admin(session.user.clone())?;
    if req.action == "stop" {
        held(&mut *state.db.acquire().await?, &room).await?;
        let proof = req
            .reauth
            .ok_or_else(|| ApiError::invalid("Confirm before stopping this copy.", "reauth"))?;
        reauth::check(
            &state,
            &session,
            proof.try_into()?,
            reauth::Purpose::FedRoomStop {
                target: room.clone(),
            },
        )
        .await?;
    } else if req.reauth.is_some() {
        return Err(ApiError::invalid("Unexpected confirmation.", "reauth"));
    }
    Ok(Json(
        change(
            &state,
            &session.user,
            &room,
            &req.action,
            req.kind.as_deref(),
            req.target.as_deref(),
            req.reason.as_deref(),
        )
        .await?,
    ))
}
