//! Reminders this site holds for an account: of a message the account can read, or a note
//! alone. At the time, a personal job leaves the account a `reminder` notice with the way back
//! to the message, while the account can still read it. Encrypted messages are reminded on the
//! account's own devices.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use crate::api::access::{Proof, not_found, resolve_message, switches};
use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, ok};
use crate::automations::press::FeedbackJump;
use crate::automations::queue::{self, Cause, Job, Kind, NewJob};
use crate::db::{User, db_now};
use crate::state::AppState;

/// The soonest a reminder may be due, in seconds from now.
pub const SOONEST: i64 = 60;
/// The latest a reminder may be due, in seconds from now.
pub const LATEST: i64 = 366 * 24 * 3600;
/// The longest note.
pub const NOTE_MAX: usize = 500;
/// The largest page of the list.
const PAGE: i64 = 50;

/// A reminder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Reminder {
    /// The reminder's id.
    pub id: i64,
    /// Unix seconds.
    pub due_at: i64,
    /// Up to 500 characters; empty for none.
    pub note: String,
    /// The message it is about, if one.
    pub message_id: Option<i64>,
    /// The message's server, if in one.
    pub server: Option<String>,
    /// The message's channel, if in one.
    pub channel_id: Option<i64>,
    /// The message's DM, if in one.
    pub dm_id: Option<i64>,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds; `null` until it was delivered.
    pub delivered_at: Option<i64>,
}

const COLS: &str =
    "id, due_at, note, message_id, server, channel_id, dm_id, created_at, delivered_at";

fn reminder_of(r: &sqlx::any::AnyRow) -> sqlx::Result<Reminder> {
    Ok(Reminder {
        id: r.try_get(0)?,
        due_at: r.try_get(1)?,
        note: r.try_get(2)?,
        message_id: r.try_get(3)?,
        server: r.try_get(4)?,
        channel_id: r.try_get(5)?,
        dm_id: r.try_get(6)?,
        created_at: r.try_get(7)?,
        delivered_at: r.try_get(8)?,
    })
}

/// A new reminder.
#[derive(Deserialize, ToSchema)]
pub struct NewReminderReq {
    /// Unix seconds, from 1 minute to a year ahead.
    pub due_at: i64,
    /// Up to 500 characters.
    #[serde(default)]
    pub note: String,
    /// A message you can read, not an encrypted one.
    #[serde(default)]
    pub message_id: Option<i64>,
}

/// When a reminder is due again.
#[derive(Deserialize, ToSchema)]
pub struct SnoozeReq {
    /// Unix seconds, from 1 minute to a year ahead.
    pub due_at: i64,
}

fn site_on(settings: &Settings) -> Result<(), ApiError> {
    switches::Switches::site(settings)
        .on::<rchat_settings::features::Reminders>()
        .map(|_| ())
}

fn due(now: i64, due_at: i64) -> Result<i64, ApiError> {
    match due_at - now {
        d if (SOONEST..=LATEST).contains(&d) => Ok(due_at),
        _ => Err(ApiError::invalid(
            "Pick a time from a minute to a year from now",
            "due_at",
        )),
    }
}

/// Refuses one more reminder of `user` not yet delivered past `REMINDERS_PER_ACCOUNT`.
async fn has_room(conn: &mut AnyConnection, state: &AppState, user: &User) -> Result<(), ApiError> {
    let _held = crate::db::accounts::hold_count(conn, "reminders", &user.username).await?;
    let open: i64 =
        sqlx::query("SELECT COUNT(*) FROM reminders WHERE username = $1 AND delivered_at IS NULL")
            .bind(&user.username)
            .fetch_one(&mut *conn)
            .await?
            .try_get(0)?;
    match open >= state.limits.reminders_per_account {
        true => Err(ApiError::invalid(
            "You have as many reminders as you can",
            "due_at",
        )),
        false => Ok(()),
    }
}

/// Queues the delivery of reminder `id` at `due_at` on the caller's transaction, after taking
/// away a delivery queued before.
async fn schedule(
    conn: &mut AnyConnection,
    user: &str,
    id: i64,
    due_at: i64,
    now: i64,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM automation_jobs WHERE kind = 'personal' AND dedupe LIKE $1")
        .bind(format!("reminder:{id}:%"))
        .execute(&mut *conn)
        .await?;
    queue::insert(
        conn,
        &NewJob {
            server: None,
            username: Some(user),
            automation: None,
            kind: Kind::Personal,
            payload: &json!({ "reminder": id, "due_at": due_at }),
            cause: &Cause::none(),
            due_at,
            dedupe: Some(&format!("reminder:{id}:{due_at}")),
        },
        now,
    )
    .await?;
    Ok(())
}

/// Set a reminder
///
/// Reminds you at `due_at` of a message you can read, or of a note alone, with a notice.
/// `REMINDERS_PER_ACCOUNT` reminders not yet delivered per account (100 by default). Encrypted
/// messages are reminded on your devices instead. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/me/reminders", tag = "Account", operation_id = "create_reminder", request_body = NewReminderReq, responses((status = 200, description = "The reminder", body = Reminder), (status = 400, description = "A time outside a minute to a year from now, a note over 500 characters, an encrypted message, or too many reminders", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No such message, or one you can't read; also reminders off on the site", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<NewReminderReq>,
) -> Result<Json<Reminder>, ApiError> {
    let db = &state.db;
    let mut settings = Settings::cached(db).await;
    settings.reminders = super::access_profiles::for_caller(
        db,
        &user.username,
        rchat_access_policy::Switch::Reminders,
        settings.reminders,
        &rchat_settings::items::FEATURE_REMINDERS,
    )
    .await?;
    site_on(&settings)?;
    let note = req.note.trim().to_string();
    if note.chars().count() > NOTE_MAX {
        return Err(ApiError::invalid("The note is too long", "note"));
    }
    let (server, channel, dm) = match req.message_id {
        Some(id) => {
            let m = resolve_message(db, id, Some(&user), &Proof::none()).await?;
            if m.scope().e2ee() {
                return Err(ApiError::invalid(
                    "Encrypted messages are reminded on your devices",
                    "message_id",
                ));
            }
            (
                m.channel().map(|c| c.server().name().to_string()),
                m.scope().channel_id(),
                m.scope().dm_id(),
            )
        }
        None => (None, None, None),
    };
    let mut tx = db.begin().await?;
    let now = db_now(&mut tx).await?;
    let due_at = due(now, req.due_at)?;
    has_room(&mut tx, &state, &user).await?;
    let row = sqlx::query(sqlx::AssertSqlSafe(format!("INSERT INTO reminders(username, due_at, note, message_id, server, channel_id, dm_id, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8) RETURNING {COLS}")))
        .bind(&user.username)
        .bind(due_at)
        .bind(&note)
        .bind(req.message_id)
        .bind(&server)
        .bind(channel)
        .bind(dm)
        .bind(now)
        .fetch_one(&mut *tx)
        .await?;
    let made = reminder_of(&row)?;
    schedule(&mut tx, &user.username, made.id, due_at, now).await?;
    tx.commit().await?;
    state.automations.wake();
    Ok(Json(made))
}

#[derive(Deserialize, IntoParams)]
pub struct RemindersQuery {
    /// The `next` of the page before.
    pub after: Option<String>,
}

/// A page of reminders.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct ReminderPage {
    /// Soonest first: the ones not yet delivered, then the delivered ones.
    pub reminders: Vec<Reminder>,
    /// The `after` of the next page; `null` at the end.
    pub next: Option<String>,
}

/// List your reminders
///
/// Your reminders, the ones not yet delivered first, each soonest first, 50 at a time. General
/// rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/me/reminders", tag = "Account", operation_id = "list_reminders", params(RemindersQuery), responses((status = 200, description = "A page of reminders", body = ReminderPage), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(q): Query<RemindersQuery>,
) -> Result<Json<ReminderPage>, ApiError> {
    let (done, at, id) = match q
        .after
        .as_deref()
        .map(|a| a.splitn(3, '.').collect::<Vec<_>>())
    {
        Some(parts) if parts.len() == 3 => (
            parts[0] == "1",
            parts[1].parse::<i64>().unwrap_or(i64::MIN),
            parts[2].parse::<i64>().unwrap_or(i64::MIN),
        ),
        Some(_) | None => (false, i64::MIN, i64::MIN),
    };
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!("SELECT {COLS} FROM reminders WHERE username = $1 AND ((CASE WHEN delivered_at IS NULL THEN 0 ELSE 1 END) > $2 OR ((CASE WHEN delivered_at IS NULL THEN 0 ELSE 1 END) = $2 AND (due_at > $3 OR (due_at = $3 AND id > $4)))) ORDER BY CASE WHEN delivered_at IS NULL THEN 0 ELSE 1 END, due_at, id LIMIT $5")))
        .bind(&user.username)
        .bind(i64::from(done))
        .bind(at)
        .bind(id)
        .bind(PAGE)
        .fetch_all(&state.db)
        .await?;
    let reminders = rows
        .iter()
        .map(reminder_of)
        .collect::<sqlx::Result<Vec<_>>>()?;
    let next = match reminders.last() {
        Some(r) if reminders.len() as i64 == PAGE => Some(format!(
            "{}.{}.{}",
            u8::from(r.delivered_at.is_some()),
            r.due_at,
            r.id
        )),
        Some(_) | None => None,
    };
    Ok(Json(ReminderPage { reminders, next }))
}

async fn own(conn: &mut AnyConnection, user: &User, id: i64) -> Result<Reminder, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLS} FROM reminders WHERE id = $1 AND username = $2"
    )))
    .bind(id)
    .bind(&user.username)
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    Ok(reminder_of(&row)?)
}

/// Snooze a reminder
///
/// Makes your reminder due again at `due_at`, delivered or not; a delivered one counts against
/// `REMINDERS_PER_ACCOUNT` again. General rate-limit bucket.
#[utoipa::path(patch, path = "/api/v1/me/reminders/{id}", tag = "Account", operation_id = "snooze_reminder", params(("id" = i64, Path, description = "Reminder id")), request_body = SnoozeReq, responses((status = 200, description = "The reminder", body = Reminder), (status = 400, description = "A time outside a minute to a year from now", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No such reminder of yours", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn snooze(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<SnoozeReq>,
) -> Result<Json<Reminder>, ApiError> {
    let mut tx = state.db.begin().await?;
    let was = own(&mut tx, &user, id).await?;
    let now = db_now(&mut tx).await?;
    let due_at = due(now, req.due_at)?;
    if was.delivered_at.is_some() {
        has_room(&mut tx, &state, &user).await?;
    }
    sqlx::query("UPDATE reminders SET due_at = $1, delivered_at = NULL WHERE id = $2")
        .bind(due_at)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    schedule(&mut tx, &user.username, id, due_at, now).await?;
    let back = own(&mut tx, &user, id).await?;
    tx.commit().await?;
    state.automations.wake();
    Ok(Json(back))
}

/// Delete a reminder
///
/// Takes your reminder away, delivered or not. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/me/reminders/{id}", tag = "Account", operation_id = "delete_reminder", params(("id" = i64, Path, description = "Reminder id")), responses((status = 200, description = "Gone", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No such reminder of yours", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = state.db.begin().await?;
    own(&mut tx, &user, id).await?;
    sqlx::query("DELETE FROM automation_jobs WHERE kind = 'personal' AND dedupe LIKE $1")
        .bind(format!("reminder:{id}:%"))
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM reminders WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok())
}

/// Delivers the reminder a personal `job` names when it is still due as the job says: a
/// `reminder` notice, with the way back to its message while the account can still read it.
/// False for a job that names no reminder.
pub(crate) async fn deliver(state: &AppState, job: &Job) -> sqlx::Result<bool> {
    let Some(id) = job.payload.get("reminder").and_then(|v| v.as_i64()) else {
        return Ok(false);
    };
    let due_at = job.payload.get("due_at").and_then(|v| v.as_i64());
    let db = &state.db;
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLS}, username FROM reminders WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(db)
    .await?
    else {
        return Ok(true);
    };
    let r = reminder_of(&row)?;
    let username: String = row.try_get(9)?;
    if r.delivered_at.is_some() || Some(r.due_at) != due_at {
        return Ok(true);
    }
    deliver_pending(state, &username, &r).await?;
    Ok(true)
}

async fn deliver_pending(state: &AppState, username: &str, r: &Reminder) -> sqlx::Result<()> {
    let db = &state.db;
    let user = crate::db::get_user(db, username).await?;
    let jump = match (r.message_id, user.as_ref()) {
        (Some(m), Some(u)) => resolve_message(db, m, Some(u), &Proof::none())
            .await
            .ok()
            .and_then(|msg| {
                msg.scope().channel_id().map(|channel_id| FeedbackJump {
                    channel_id,
                    message_id: Some(m),
                })
            }),
        (Some(_) | None, _) => None,
    };
    let mut tx = db.begin().await?;
    let now = db_now(&mut tx).await?;
    let marked = sqlx::query("UPDATE reminders SET delivered_at = $1 WHERE id = $2 AND due_at = $3 AND delivered_at IS NULL")
        .bind(now)
        .bind(r.id)
        .bind(r.due_at)
        .execute(&mut *tx)
        .await?;
    if marked.rows_affected() == 0 {
        return Ok(());
    }
    let text = match r.note.is_empty() {
        true => "Reminder",
        false => &r.note,
    };
    let notice = notices::insert(
        &mut tx,
        &NewNotice {
            username,
            server: r.server.as_deref().filter(|_| jump.is_some()),
            channel_id: jump.as_ref().map(|j| j.channel_id),
            kind: NoticeKind::Reminder,
            text,
            jump,
        },
    )
    .await?;
    tx.commit().await?;
    notices::announce(state, username, notice);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{each_db, mem_user};

    #[tokio::test]
    async fn snoozing_during_delivery_keeps_the_new_reminder_pending() {
        for (state, temp) in each_db("reminder_snooze").await {
            let db = &state.db;
            crate::db::NewUser::plain("alice").add(db).await;
            let alice = || Authed(mem_user("alice", false));
            let now = db_now(&mut db.acquire().await.expect("connection"))
                .await
                .expect("database time");
            let Json(pending) = create(
                State(state.clone()),
                alice(),
                Json(NewReminderReq {
                    due_at: now + 3600,
                    note: "Call".into(),
                    message_id: None,
                }),
            )
            .await
            .expect("create");
            let Json(snoozed) = snooze(
                State(state.clone()),
                alice(),
                Path(pending.id),
                Json(SnoozeReq { due_at: now + 7200 }),
            )
            .await
            .expect("snooze");

            deliver_pending(&state, "alice", &pending)
                .await
                .expect("finish the delivery that read the earlier due time");
            let Json(page) = list(
                State(state.clone()),
                alice(),
                Query(RemindersQuery { after: None }),
            )
            .await
            .expect("list");
            assert_eq!(page.reminders, [snoozed]);
            let notices = async || {
                sqlx::query_scalar::<_, i64>(
                    "SELECT COUNT(*) FROM notices WHERE username = 'alice' AND kind = 'reminder'",
                )
                .fetch_one(db)
                .await
                .expect("count notices")
            };
            assert_eq!(notices().await, 0);
            sqlx::query("UPDATE automation_jobs SET due_at = 0 WHERE kind = 'personal'")
                .execute(db)
                .await
                .expect("make the snoozed job due");
            queue::run_due(&state).await.expect("deliver");
            assert_eq!(notices().await, 1);
            temp.done(state).await;
        }
    }
}
