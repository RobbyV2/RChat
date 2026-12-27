//! Scheduled stages. Scheduling never starts a microphone or joins a call.
//! The job cursor lives on the event so edits can replace pending notifications
//! atomically and a new jobs process can resume a partially delivered batch.
use std::collections::HashSet;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use rchat_wire::{RoomEvent, VoiceStageAction};
use serde::{Deserialize, Serialize};
use sqlx::any::AnyRow;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::controls::announcement;
use crate::api::access::perms::Perm;
use crate::api::access::switches::Switches;
use crate::api::access::{
    Proof, ResolvedChannel, ServerAccess, event_viewers, not_found, resolve_channel, resolve_server,
};
use crate::api::audit::{self, Action, Details};
use crate::api::{
    ApiError, Authed, OkResp, Settings, SettingsExt as _, UserRef, cursor_int, decode_cursor,
    encode_cursor, ok, placeholders, user_from, user_refs,
};
use crate::db::{ChannelKind, Db, User, lock_server};
use crate::state::AppState;
use crate::ws::WsEvent;

mod delivery;
pub(crate) mod moderation;
pub(crate) use delivery::run_due;
#[cfg(test)]
mod tests;

const GRACE: i64 = 2 * 3600;
const PAGE: usize = 50;
const FIELDS: &str = "e.id, e.server, e.channel_id, e.title, e.description, e.starts_at, e.ends_at, e.status, e.interested, e.created_by, e.created_at, e.started_at";

/// Details a room moderator supplies when scheduling a stage.
#[derive(Clone, Deserialize, ToSchema)]
pub struct NewRoomEvent {
    /// The event title and default stage topic, 1 to 120 characters after trimming.
    pub title: String,
    #[serde(default)]
    /// An optional description of up to 1,000 characters. Defaults to empty.
    pub description: String,
    /// Unix seconds, five minutes to one year ahead.
    pub starts_at: i64,
    /// Optional planned end in Unix seconds, later than the start. A moderator ends the stage.
    pub ends_at: Option<i64>,
}

/// Changes to a scheduled event. Fields left out retain their previous values.
#[derive(Clone, Deserialize, ToSchema)]
pub struct EditRoomEvent {
    /// The new title, 1 to 120 characters after trimming.
    pub title: Option<String>,
    /// The new description, up to 1,000 characters. An empty string clears it.
    pub description: Option<String>,
    /// New start in Unix seconds. A changed time must be five minutes to one year ahead.
    pub starts_at: Option<i64>,
    /// Planned end in Unix seconds, later than the start. Send null to remove it.
    #[serde(default, deserialize_with = "end_time")]
    #[schema(value_type = Option<i64>, required = false)]
    pub ends_at: Option<Option<i64>>,
}

fn end_time<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<i64>>, D::Error> {
    Option::<i64>::deserialize(d).map(Some)
}

/// Pagination for upcoming stages and lists of interested members.
#[derive(Deserialize, IntoParams, Default)]
#[into_params(parameter_in = Query)]
pub struct RoomEventQuery {
    /// Pass the previous page's opaque `next` value. Omit this for the first page.
    pub cursor: Option<String>,
}

/// One page of upcoming and live stages visible to the signed-in member.
#[derive(Serialize, ToSchema)]
pub struct RoomEventPage {
    /// Up to 50 events in order of start time, with ties ordered by event id.
    pub events: Vec<RoomEvent>,
    /// Visible rooms where this member can schedule a stage, including empty rooms.
    pub manageable: Vec<i64>,
    /// Cursor for the next page of events, or null on the last page.
    pub next: Option<String>,
}

/// One page of the reminder list for a room moderator.
#[derive(Serialize, ToSchema)]
pub struct RoomEventPeople {
    /// Up to 50 members who requested reminders and still have access to the room.
    pub users: Vec<UserRef>,
    /// Cursor for the next page of members, or null on the last page.
    pub next: Option<String>,
}

/// The reminder list after the signed-in member changes their choice.
#[derive(Serialize, ToSchema)]
pub struct RoomEventInterest {
    /// Number of members who have requested a reminder.
    pub interested: i64,
    /// Whether the signed-in member is on the reminder list.
    pub mine: bool,
}

impl NewRoomEvent {
    fn validate(&mut self, now: i64, old: Option<i64>) -> Result<(), ApiError> {
        self.title = self.title.trim().to_owned();
        if !(1..=120).contains(&self.title.chars().count())
            || self.title.chars().any(char::is_control)
        {
            return Err(ApiError::invalid(
                "Enter a title of 1 to 120 characters",
                "title",
            ));
        }
        if self.description.chars().count() > 1000 || self.description.contains('\0') {
            return Err(ApiError::invalid(
                "Use at most 1,000 characters",
                "description",
            ));
        }
        if old != Some(self.starts_at)
            && !(300..=365 * 86400).contains(&self.starts_at.saturating_sub(now))
        {
            return Err(ApiError::invalid(
                "Choose a start time 5 minutes to a year ahead",
                "starts_at",
            ));
        }
        if self
            .ends_at
            .is_some_and(|end| end <= self.starts_at || end > 253402300799)
        {
            return Err(ApiError::invalid(
                "Choose an end time after the start",
                "ends_at",
            ));
        }
        Ok(())
    }
}

fn conflict(text: &str) -> ApiError {
    ApiError::conflict(StatusCode::CONFLICT, text)
}

fn event(r: &AnyRow) -> sqlx::Result<RoomEvent> {
    Ok(RoomEvent {
        id: r.try_get(0)?,
        server: r.try_get(1)?,
        channel_id: r.try_get(2)?,
        title: r.try_get(3)?,
        description: r.try_get(4)?,
        starts_at: r.try_get(5)?,
        ends_at: r.try_get(6)?,
        status: r.try_get(7)?,
        interested: r.try_get(8)?,
        created_by: r.try_get(9)?,
        created_at: r.try_get(10)?,
        started_at: r.try_get(11)?,
        mine: false,
        can_manage: false,
    })
}

fn announce(state: &AppState, e: &RoomEvent) {
    let item = matches!(e.status.as_str(), "scheduled" | "live").then(|| {
        Box::new(RoomEvent {
            mine: false,
            can_manage: false,
            ..e.clone()
        })
    });
    state.hub.broadcast(WsEvent::RoomEvent {
        server: e.server.clone(),
        channel_id: e.channel_id,
        id: e.id,
        event: item,
    });
}

async fn enabled(db: &Db) -> Result<(), ApiError> {
    Switches::site(&Settings::cached(db).await).on::<rchat_settings::features::RoomEvents>()?;
    Ok(())
}

async fn room(db: &Db, user: &User, id: i64) -> Result<ResolvedChannel, ApiError> {
    enabled(db).await?;
    let channel = resolve_channel(db, id, Some(&user.plain()), &Proof::none()).await?;
    channel.server().member()?;
    if channel.kind() != ChannelKind::Voice || !channel.rights().view() {
        return Err(not_found());
    }
    Ok(channel)
}

pub(super) async fn managed(
    db: &Db,
    access: &ServerAccess,
    user: &str,
) -> Result<HashSet<i64>, ApiError> {
    access.member()?;
    let bits = match access.member_own_perms(db).await? {
        Some(bits) => bits,
        None => access.perms(db).await?,
    };
    managed_for(db, access, user, bits).await
}

async fn managed_for(
    db: &Db,
    access: &ServerAccess,
    user: &str,
    bits: i64,
) -> Result<HashSet<i64>, ApiError> {
    let all = bits & (Perm::ManageChannels as i64 | Perm::TimeoutMembers as i64) != 0;
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT c.id FROM channels c JOIN servers s ON s.name = c.server WHERE c.server = $1 AND c.kind = 'voice'
         AND ($3 = 1 OR s.creator = $2 OR EXISTS(
           SELECT 1 FROM channel_moderators cm JOIN users u ON u.username = $2
           WHERE cm.channel_id = c.id AND ((cm.subject = 'u:' || $2 AND (cm.account_since IS NULL OR cm.account_since = u.created_at))
             OR EXISTS(SELECT 1 FROM user_roles ur WHERE ur.server = c.server AND ur.username = $2 AND cm.subject = 'r:' || ur.role_id))))"
    ).bind(access.name()).bind(user).bind(i64::from(all)).fetch_all(db).await?;
    Ok(ids.into_iter().collect())
}

pub(crate) async fn moderator(
    db: &Db,
    channel: &ResolvedChannel,
    user: &str,
) -> Result<(), ApiError> {
    channel.timeout_gate(db).await?;
    if !managed(db, channel.server(), user)
        .await?
        .contains(&channel.id())
    {
        return Err(ApiError::perm(
            "Only room moderators can do that",
            "moderator",
        ));
    }
    Ok(())
}

async fn event_room(db: &Db, user: &User, id: i64) -> Result<ResolvedChannel, ApiError> {
    let cid = sqlx::query_scalar("SELECT channel_id FROM room_events WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    room(db, user, cid).await
}

async fn list(
    state: &AppState,
    access: &ServerAccess,
    username: &str,
    only: Option<i64>,
    q: RoomEventQuery,
) -> Result<Json<RoomEventPage>, ApiError> {
    let db = &state.db;
    let (start, id) = match q.cursor {
        None => (0, 0),
        Some(raw) => {
            let parts = decode_cursor(&raw, 2)?;
            (cursor_int(&parts[0])?, cursor_int(&parts[1])?)
        }
    };
    let rights = access.channel_rights(db).await?;
    // A list entry or ownership must not bypass a timeout or a pending gate.
    // Keep the schedule readable without offering a write the API will refuse.
    let managers = if crate::api::access::acting_refusal(db, access.name(), username)
        .await?
        .is_some()
    {
        HashSet::new()
    } else {
        managed(db, access, username).await?
    };
    let mut manageable: Vec<_> = managers
        .iter()
        .copied()
        .filter(|&cid| rights.shows(cid) && only.is_none_or(|c| cid == c))
        .collect();
    manageable.sort_unstable();
    let mut events = Vec::new();
    // Page through hidden rows too, without exposing them in a cursor or leaving gaps.
    let mut cursor = (start, id);
    while events.len() <= PAGE {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {FIELDS}, i.username FROM room_events e LEFT JOIN room_event_interest i ON i.event_id = e.id AND i.username = $2
             WHERE e.server = $1 AND (e.status = 'live' OR (e.status = 'scheduled' AND e.starts_at > $3))
             AND ($4 = 0 OR e.channel_id = $4) AND (e.starts_at > $5 OR (e.starts_at = $5 AND e.id > $6))
             ORDER BY e.starts_at, e.id LIMIT 51"
        ))).bind(access.name()).bind(username).bind(state.clock.unix() - GRACE)
            .bind(only.unwrap_or(0)).bind(cursor.0).bind(cursor.1).fetch_all(db).await?;
        for r in &rows {
            let mut item = event(r)?;
            cursor = (item.starts_at, item.id);
            if rights.shows(item.channel_id) {
                item.can_manage = managers.contains(&item.channel_id);
                item.mine = r.try_get::<Option<String>, _>(12)?.is_some();
                events.push(item);
            }
        }
        if rows.len() <= PAGE {
            break;
        }
    }
    let next = (events.len() > PAGE).then(|| {
        let last = &events[PAGE - 1];
        encode_cursor(&[&last.starts_at.to_string(), &last.id.to_string()])
    });
    events.truncate(PAGE);
    Ok(Json(RoomEventPage {
        events,
        manageable,
        next,
    }))
}

/// The next few stages across this account's servers for Home.
///
/// Returns up to eight upcoming or live events, soonest first, across servers the signed-in
/// member has joined. Rooms the member cannot view are excluded. Use the server or room list to
/// check management rights.
#[utoipa::path(get, path = "/api/v1/me/events", tag = "Servers",
    responses((status = 200, description = "Upcoming events by start", body = [RoomEvent]), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn upcoming_events(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<RoomEvent>>, ApiError> {
    let db = &state.db;
    enabled(db).await?;
    let rights = crate::api::access::member_channel_rights(db, &user.plain()).await?;
    let hidden = rights
        .iter()
        .filter(|(_, r)| !r.view())
        .map(|(id, _)| id.to_string())
        .collect::<Vec<_>>();
    let exclude = if hidden.is_empty() {
        String::new()
    } else {
        format!(" AND e.channel_id NOT IN ({})", hidden.join(","))
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {FIELDS}, i.username FROM room_events e
         JOIN members m ON m.server = e.server AND m.username = $1
         LEFT JOIN room_event_interest i ON i.event_id = e.id AND i.username = $1
         WHERE (e.status = 'live' OR (e.status = 'scheduled' AND e.starts_at > $2)){exclude}
         ORDER BY e.starts_at, e.id LIMIT 8"
    )))
    .bind(&user.username)
    .bind(state.clock.unix() - GRACE)
    .fetch_all(db)
    .await?;
    let mut out = Vec::new();
    for row in &rows {
        let mut item = event(row)?;
        item.mine = row.try_get::<Option<String>, _>(12)?.is_some();
        out.push(item);
    }
    Ok(Json(out))
}

/// List upcoming and live stages in rooms the member can see, soonest first.
///
/// Lists up to 50 upcoming and live events in this server per page. Only members can read the
/// schedule. Each event includes the caller's reminder choice and management rights.
#[utoipa::path(get, path = "/api/v1/servers/{name}/events", tag = "Servers",
    params(("name" = String, Path, description = "Server name"), RoomEventQuery),
    responses((status = 200, description = "Up to 50 events", body = RoomEventPage), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn server_events(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(q): Query<RoomEventQuery>,
) -> Result<Json<RoomEventPage>, ApiError> {
    enabled(&state.db).await?;
    let access = resolve_server(&state.db, &name, Some(&user.plain()), &Proof::none()).await?;
    access.member()?;
    list(&state, &access, &user.username, None, q).await
}

/// List upcoming and live stages in one room.
///
/// Returns up to 50 events for a voice room the signed-in member can view. The manageable list
/// includes the room when the caller can schedule a stage there, even if its schedule is empty.
#[utoipa::path(get, path = "/api/v1/channels/{id}/events", tag = "Servers",
    params(("id" = i64, Path, description = "Room id"), RoomEventQuery),
    responses((status = 200, description = "Up to 50 events", body = RoomEventPage), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn channel_events(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<RoomEventQuery>,
) -> Result<Json<RoomEventPage>, ApiError> {
    let channel = room(&state.db, &user, id).await?;
    list(&state, channel.server(), &user.username, Some(id), q).await
}

async fn record(
    conn: &mut AnyConnection,
    channel: &ResolvedChannel,
    action: Action,
    id: i64,
) -> Result<(), ApiError> {
    let at = audit::channel_ref(&mut *conn, channel.id())
        .await?
        .ok_or_else(not_found)?;
    let server = channel.server();
    audit::record(
        conn,
        audit::channel_entry(server.name(), &server.channel_actor(false), action, &at)
            .details(Details::new().channel(&at).set("event_id", id)),
    )
    .await?;
    Ok(())
}

async fn loaded(conn: &mut AnyConnection, id: i64, username: &str) -> sqlx::Result<RoomEvent> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {FIELDS}, i.username FROM room_events e LEFT JOIN room_event_interest i ON i.event_id = e.id AND i.username = $2 WHERE e.id = $1"
    ))).bind(id).bind(username).fetch_one(conn).await?;
    let mut out = event(&row)?;
    out.mine = row.try_get::<Option<String>, _>(12)?.is_some();
    out.can_manage = true;
    Ok(out)
}

/// Schedule a stage as a room moderator.
///
/// A room moderator sets the title, description and planned start. The server allows up to
/// ROOM_EVENTS_MAX upcoming stages. A moderator must start the stage within two hours of the
/// planned time or the server cancels it.
#[utoipa::path(post, path = "/api/v1/channels/{id}/events", tag = "Servers", request_body = NewRoomEvent,
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Scheduled event", body = RoomEvent), (status = 409, description = "Upcoming event limit reached"), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_event(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(mut req): Json<NewRoomEvent>,
) -> Result<Json<RoomEvent>, ApiError> {
    let db = &state.db;
    let channel = room(db, &user, id).await?;
    moderator(db, &channel, &user.username).await?;
    let now = state.clock.unix();
    req.validate(now, None)?;
    let server = channel.server().name();
    let mut tx = db.begin().await?;
    lock_server(&mut tx, server).await?;
    let eid: i64 = sqlx::query_scalar(
        "INSERT INTO room_events(server, channel_id, title, description, starts_at, ends_at, created_by, created_at)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8 WHERE (SELECT COUNT(*) FROM room_events WHERE server = $1 AND status = 'scheduled' AND starts_at > $9) < $10 RETURNING id"
    ).bind(server).bind(id).bind(req.title).bind(req.description).bind(req.starts_at).bind(req.ends_at)
        .bind(&user.username).bind(now).bind(now - GRACE).bind(state.limits.room_events_max)
        .fetch_optional(&mut *tx).await?.ok_or_else(|| conflict("This server has too many upcoming events"))?;
    record(&mut tx, &channel, Action::EventCreate, eid).await?;
    let out = loaded(&mut tx, eid, &user.username).await?;
    tx.commit().await?;
    announce(&state, &out);
    Ok(Json(out))
}

// A write first locks the event. On both databases this serializes edits,
// delivery cursor changes and the count check with changes to membership.
async fn scheduled(conn: &mut AnyConnection, id: i64, now: i64) -> Result<(), ApiError> {
    let n = sqlx::query("UPDATE room_events SET revision = revision + 1 WHERE id = $1 AND status = 'scheduled' AND starts_at > $2")
        .bind(id).bind(now - GRACE).execute(conn).await?.rows_affected();
    if n == 0 {
        return Err(conflict("This event is no longer scheduled"));
    }
    Ok(())
}

/// Change the schedule or details of an upcoming stage.
///
/// A room moderator can edit an event until it starts or is cancelled. Moving its start by more
/// than 15 minutes updates the inbox of each member who asked for reminders.
#[utoipa::path(patch, path = "/api/v1/events/{id}", tag = "Servers", request_body = EditRoomEvent,
    params(("id" = i64, Path, description = "Event id")),
    responses((status = 200, description = "Updated event", body = RoomEvent), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn edit_event(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<EditRoomEvent>,
) -> Result<Json<RoomEvent>, ApiError> {
    let channel = event_room(&state.db, &user, id).await?;
    moderator(&state.db, &channel, &user.username).await?;
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    scheduled(&mut tx, id, now).await?;
    let old = loaded(&mut tx, id, &user.username).await?;
    let mut event = NewRoomEvent {
        title: req.title.unwrap_or(old.title),
        description: req.description.unwrap_or(old.description),
        starts_at: req.starts_at.unwrap_or(old.starts_at),
        ends_at: req.ends_at.unwrap_or(old.ends_at),
    };
    event.validate(now, Some(old.starts_at))?;
    sqlx::query("UPDATE room_events SET title = $2, description = $3, reminded = CASE WHEN starts_at = $4 THEN reminded ELSE 0 END, starts_at = $4, ends_at = $5 WHERE id = $1")
        .bind(id).bind(event.title).bind(event.description).bind(event.starts_at).bind(event.ends_at).execute(&mut *tx).await?;
    if event.starts_at.abs_diff(old.starts_at) > 15 * 60 {
        delivery::queue(&mut tx, id, "moved", now).await?;
    } else if old.starts_at != event.starts_at {
        sqlx::query("UPDATE room_events SET notice = NULL WHERE id = $1 AND notice = 'due'")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    record(&mut tx, &channel, Action::EventUpdate, id).await?;
    let out = loaded(&mut tx, id, &user.username).await?;
    tx.commit().await?;
    announce(&state, &out);
    Ok(Json(out))
}

/// Cancel an upcoming stage and notify the people who asked.
///
/// A room moderator removes a scheduled event from upcoming lists. The server updates the inbox
/// of members who requested reminders. Use the stage endpoint to end a live event.
#[utoipa::path(delete, path = "/api/v1/events/{id}", tag = "Servers",
    params(("id" = i64, Path, description = "Event id")),
    responses((status = 200, description = "Cancelled", body = OkResp), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn cancel_event(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let channel = event_room(&state.db, &user, id).await?;
    moderator(&state.db, &channel, &user.username).await?;
    let mut tx = state.db.begin().await?;
    let now = state.clock.unix();
    scheduled(&mut tx, id, now).await?;
    sqlx::query("UPDATE room_events SET status = 'cancelled' WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    delivery::queue(&mut tx, id, "cancelled", now).await?;
    record(&mut tx, &channel, Action::EventCancel, id).await?;
    let out = loaded(&mut tx, id, &user.username).await?;
    tx.commit().await?;
    announce(&state, &out);
    Ok(ok())
}

async fn interest(
    state: &AppState,
    user: &User,
    id: i64,
    mine: bool,
) -> Result<Json<RoomEventInterest>, ApiError> {
    event_room(&state.db, user, id).await?;
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    let count: i64 = sqlx::query_scalar(
        "UPDATE room_events SET interested = interested WHERE id = $1 AND ((status = 'scheduled' AND starts_at > $2) OR $3 = 0) RETURNING interested"
    )
    .bind(id)
    .bind(now - GRACE)
    .bind(i64::from(mine))
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| conflict("This event is no longer scheduled"))?;
    let delta = if mine {
        let inserted = sqlx::query("INSERT INTO room_event_interest(event_id, username, created_at) VALUES($1,$2,$3) ON CONFLICT(event_id, username) DO NOTHING")
            .bind(id).bind(&user.username).bind(now).execute(&mut *tx).await?.rows_affected();
        if inserted > 0 && count >= state.limits.room_event_interest_max {
            return Err(conflict("This event is full"));
        }
        inserted as i64
    } else {
        let removed =
            sqlx::query("DELETE FROM room_event_interest WHERE event_id = $1 AND username = $2")
                .bind(id)
                .bind(&user.username)
                .execute(&mut *tx)
                .await?
                .rows_affected();
        -(removed as i64)
    };
    if delta != 0 {
        sqlx::query("UPDATE room_events SET interested = interested + $2 WHERE id = $1")
            .bind(id)
            .bind(delta)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(Json(RoomEventInterest {
        interested: count + delta,
        mine,
    }))
}

/// Ask for a reminder at the scheduled time and an alert when the moderator starts.
///
/// A member who can view the room can opt in while the event is scheduled. Repeating the request
/// keeps one subscription. New subscriptions stop at ROOM_EVENT_INTEREST_MAX members per event.
#[utoipa::path(put, path = "/api/v1/events/{id}/interest", tag = "Servers",
    params(("id" = i64, Path, description = "Event id")),
    responses((status = 200, description = "Your reminder choice", body = RoomEventInterest), (status = 409, description = "This event is full or over"), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn notify_me(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<RoomEventInterest>, ApiError> {
    interest(&state, &user, id, true).await
}

/// Stop receiving reminders for this event.
///
/// Removes the signed-in member from the event's reminder list. Repeating the request leaves the
/// member unsubscribed. Existing inbox updates remain readable while the member has access.
#[utoipa::path(delete, path = "/api/v1/events/{id}/interest", tag = "Servers",
    params(("id" = i64, Path, description = "Event id")),
    responses((status = 200, description = "Your reminder choice", body = RoomEventInterest), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn stop_notifying(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<RoomEventInterest>, ApiError> {
    interest(&state, &user, id, false).await
}

/// List the members who asked for alerts. Room moderators only.
///
/// Room moderators can page through the reminder list in username order. Each page lists up to 50
/// subscribers who are still members and can still view the room.
#[utoipa::path(get, path = "/api/v1/events/{id}/interested", tag = "Servers",
    params(("id" = i64, Path, description = "Event id"), RoomEventQuery),
    responses((status = 200, description = "Up to 50 people", body = RoomEventPeople), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn interested(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<RoomEventQuery>,
) -> Result<Json<RoomEventPeople>, ApiError> {
    let db = &state.db;
    let channel = event_room(db, &user, id).await?;
    moderator(db, &channel, &user.username).await?;
    let mut cursor = match q.cursor {
        Some(raw) => decode_cursor(&raw, 1)?[0].clone(),
        None => String::new(),
    };
    let mut names = Vec::new();
    while names.len() <= PAGE {
        let rows: Vec<String> = sqlx::query_scalar("SELECT username FROM room_event_interest WHERE event_id = $1 AND username > $2 ORDER BY username LIMIT 51")
            .bind(id).bind(&cursor).fetch_all(db).await?;
        names.extend(channel.viewers_among(db, &rows, None).await?);
        if rows.len() <= PAGE {
            break;
        }
        cursor.clone_from(&rows[PAGE]);
    }
    let next = (names.len() > PAGE).then(|| encode_cursor(&[&names[PAGE - 1]]));
    names.truncate(PAGE);
    let refs = user_refs(db, &names).await;
    Ok(Json(RoomEventPeople {
        users: names.iter().map(|n| user_from(&refs, n)).collect(),
        next,
    }))
}

/// The scheduled event to start and how to announce it.
#[derive(Deserialize, ToSchema)]
pub struct StartRoomEvent {
    /// Id of the scheduled event in this room. Only one stage can be live at a time.
    pub event_id: i64,
    /// Stage topic, 1 to 120 characters. Defaults to the event title.
    pub topic: Option<String>,
    /// Use `interested` (the default), `everyone` with Mention everyone, or `none`.
    pub notify: Option<String>,
}

async fn stage_room(state: &AppState, user: &User, id: i64) -> Result<ResolvedChannel, ApiError> {
    enabled(&state.db).await?;
    super::controls::seated(state, user, id, true).await
}

/// Start a scheduled stage from a seat in the room.
///
/// A moderator connected to this room can start a scheduled event. The server marks it live and
/// opens the stage with the moderator speaking. By default it alerts members who requested
/// reminders.
#[utoipa::path(put, path = "/api/v1/channels/{id}/stage", tag = "Servers", request_body = StartRoomEvent,
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Live stage", body = RoomEvent), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn start_event(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<StartRoomEvent>,
) -> Result<Json<RoomEvent>, ApiError> {
    let channel = stage_room(&state, &user, id).await?;
    let notify = match req.notify.as_deref() {
        None | Some("interested") => true,
        Some("none") => false,
        Some("everyone") => {
            announcement::authorize(&state, &channel).await?;
            false
        }
        Some(_) => {
            return Err(ApiError::invalid(
                "Choose interested, everyone or none",
                "notify",
            ));
        }
    };
    let now = state.clock.unix();
    let mut tx = state.db.begin().await?;
    lock_server(&mut tx, channel.server().name()).await?;
    let updated = sqlx::query(
        "UPDATE room_events SET status = 'live', started_at = $3, reminded = 1, notice = NULL, revision = revision + 1
         WHERE id = $1 AND channel_id = $2 AND status = 'scheduled' AND starts_at > $4
         AND NOT EXISTS(SELECT 1 FROM room_events WHERE channel_id = $2 AND status = 'live')"
    ).bind(req.event_id).bind(id).bind(now).bind(now - GRACE).execute(&mut *tx).await?.rows_affected();
    if updated == 0 || state.hub.stage_live(id) {
        return Err(conflict("There is no available stage for that event"));
    }
    let out = loaded(&mut tx, req.event_id, &user.username).await?;
    let topic = req.topic.as_deref().unwrap_or(&out.title).trim();
    if !(1..=120).contains(&topic.chars().count()) || topic.chars().any(char::is_control) {
        return Err(ApiError::invalid(
            "Enter a topic of 1 to 120 characters",
            "topic",
        ));
    }
    if notify {
        delivery::queue(&mut tx, out.id, "started", now).await?;
    }
    let notice = if req.notify.as_deref() == Some("everyone") {
        Some(announcement::store(&state, &mut tx, &channel, &user.username, topic, now).await?)
    } else {
        None
    };
    tx.commit().await?;
    state.hub.voice_stage(
        &user.username,
        id,
        VoiceStageAction::Start {
            topic: topic.into(),
            event_id: Some(out.id),
        },
    );
    announce(&state, &out);
    if let Some(message) = notice {
        announcement::publish(&state, &channel, message).await?;
    }
    Ok(Json(out))
}

/// End the current stage, including one started without an event.
///
/// A moderator connected to this room can close its live stage. The event is marked ended and
/// disappears from upcoming lists. People in the room stay connected.
#[utoipa::path(delete, path = "/api/v1/channels/{id}/stage", tag = "Servers",
    params(("id" = i64, Path, description = "Room id")),
    responses((status = 200, description = "Stage ended", body = OkResp), (status = 401, description = "Sign in with a valid bearer token", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn end_event(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    super::controls::seated(&state, &user, id, true).await?;
    if !state.hub.stage_live(id) {
        return Err(conflict("No stage is live here"));
    }
    if let Some(current) = state.hub.live_event(id)
        && !finish(&state, id, current).await?
    {
        return Err(conflict("No event is live here"));
    }
    state
        .hub
        .voice_stage(&user.username, id, VoiceStageAction::End);
    Ok(ok())
}

/// Also called for a regular websocket stage end and after the last seat leaves.
pub(crate) async fn finish(state: &AppState, channel: i64, expected: i64) -> sqlx::Result<bool> {
    // Starting atomically replaced any time reminder. Keep the start notice
    // and its cursor even if the stage ended before all batches ran.
    let row = sqlx::query("UPDATE room_events SET status = 'ended', revision = revision + 1 WHERE channel_id = $1 AND status = 'live' AND id = $2 RETURNING id, server")
        .bind(channel).bind(expected).fetch_optional(&state.db).await?;
    if let Some(row) = row {
        state.hub.broadcast(WsEvent::RoomEvent {
            server: row.try_get(1)?,
            channel_id: channel,
            id: row.try_get(0)?,
            event: None,
        });
        return Ok(true);
    }
    Ok(false)
}
