//! Tickets: private channels a member opens with a server's staff from a ticket panel. The
//! ticket's automation opens the channel (`automations::exec::kits::open_ticket`); its opener and
//! staff close it, staff claim it and add or remove people, and anyone who can view its channel
//! lists it. A closed ticket loses its opener's rule, is renamed `closed-...` and locked, and is
//! deleted after the kit's `close_after_days` unless it is reopened first.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, Query, State};
use rchat_automation::model::{Automation, Kit};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::{IntoParams, ToSchema};

use crate::api::access::{Proof, ResolvedChannel, not_found, resolve_channel, resolve_server};
use crate::api::audit::{self, Actor};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, ok};
use crate::db::{Db, User};
use crate::state::AppState;
use crate::ws::WsEvent;

/// The largest page of the list.
const PAGE: i64 = 50;
/// The most pages of rows one list request reads to fill its page; past them it answers what it
/// found with the cursor where it stopped.
const SCANS: usize = 10;
/// The longest close reason.
const REASON_MAX: usize = 200;

/// One ticket.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Ticket {
    /// The ticket's id, the cursor of the list.
    pub id: i64,
    /// Counts up per server: `ticket-0042` is number 42.
    pub number: i64,
    /// Its channel; `null` once deleted.
    pub channel_id: Option<i64>,
    /// Who opened it; `null` once their account is gone.
    pub opener: Option<String>,
    /// `open` or `closed`.
    pub status: String,
    /// The staff member who claimed it.
    pub claimed_by: Option<String>,
    /// Unix seconds.
    pub opened_at: i64,
    /// Unix seconds; `null` while open.
    pub closed_at: Option<i64>,
    /// Why it was closed, as the closer wrote it.
    pub close_reason: Option<String>,
}

const COLS: &str = "id, number, channel_id, opener, status, claimed_by, opened_at, closed_at, close_reason, server, automation_id";

fn ticket_of(r: &sqlx::any::AnyRow) -> sqlx::Result<Ticket> {
    Ok(Ticket {
        id: r.try_get(0)?,
        number: r.try_get(1)?,
        channel_id: r.try_get(2)?,
        opener: r.try_get(3)?,
        status: r.try_get(4)?,
        claimed_by: r.try_get(5)?,
        opened_at: r.try_get(6)?,
        closed_at: r.try_get(7)?,
        close_reason: r.try_get(8)?,
    })
}

/// The staff roles of the ticket kit of automation `id`.
async fn staff_roles(db: &Db, id: Option<i64>) -> sqlx::Result<Vec<i64>> {
    let Some(id) = id else {
        return Ok(Vec::new());
    };
    let body: Option<String> = sqlx::query("SELECT body FROM automations WHERE id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|r| r.try_get(0))
        .transpose()?;
    let kit = body
        .and_then(|b| serde_json::from_str::<Automation>(&b).ok())
        .and_then(|a| a.kit);
    Ok(match kit {
        Some(Kit::Tickets { staff_roles, .. }) => staff_roles
            .iter()
            .filter_map(|r| match r {
                rchat_automation::eval::Id::Num(n) => Some(*n),
                rchat_automation::eval::Id::Str(_) => None,
            })
            .collect(),
        _ => Vec::new(),
    })
}

/// Who acts on the ticket of a channel and how: its opener, staff (a staff role of its kit, or
/// Manage channels), or both. Only `TicketCaller::decide` makes one, from the channel as the
/// access gate resolved it for the caller.
pub struct TicketCaller {
    ticket: Ticket,
    server: String,
    username: String,
    actor: Actor,
    opener: bool,
    staff: bool,
}

impl TicketCaller {
    async fn decide(
        db: &Db,
        channel: &ResolvedChannel,
        user: &User,
    ) -> Result<TicketCaller, ApiError> {
        let server = channel.server().name().to_string();
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLS} FROM tickets WHERE channel_id = $1 AND server = $2"
        )))
        .bind(channel.id())
        .bind(&server)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
        let ticket = ticket_of(&row)?;
        let automation: Option<i64> = row.try_get(10)?;
        let roles = staff_roles(db, automation).await?;
        let holds = match roles.is_empty() {
            true => false,
            false => {
                let held: Vec<i64> = sqlx::query(
                    "SELECT role_id FROM user_roles WHERE server = $1 AND username = $2",
                )
                .bind(&server)
                .bind(&user.username)
                .fetch_all(db)
                .await?
                .iter()
                .map(|r| r.try_get(0))
                .collect::<sqlx::Result<_>>()?;
                held.iter().any(|r| roles.contains(r))
            }
        };
        let staff = holds || channel.server().manages_channels(db).await?;
        Ok(TicketCaller {
            opener: ticket.opener.as_deref() == Some(user.username.as_str()),
            ticket,
            server,
            username: user.username.clone(),
            actor: channel.server().channel_actor(false),
            staff,
        })
    }
}

/// What a caller does to a ticket.
enum Op {
    Claim,
    Close(Option<String>),
    Reopen,
    Add(String),
    Remove(String),
}

const DENIED: &str = "Only the ticket's opener or staff can do that";

fn plain_name(name: &str) -> &str {
    name.strip_prefix("closed-").unwrap_or(name)
}

/// Carries out `op` on the caller's ticket, then tells the server of the channel's change.
async fn apply(state: &AppState, caller: &TicketCaller, op: Op) -> Result<(), ApiError> {
    let may = match &op {
        Op::Close(_) => caller.opener || caller.staff,
        Op::Claim | Op::Reopen | Op::Add(_) | Op::Remove(_) => caller.staff,
    };
    if !may {
        return Err(ApiError::perm(DENIED, "ticket"));
    }
    let db = &state.db;
    let Some(channel) = caller.ticket.channel_id else {
        return Err(not_found());
    };
    let row = sqlx::query("SELECT name, restrict_view, restrict_send FROM channels WHERE id = $1")
        .bind(channel)
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    let old_name: String = row.try_get(0)?;
    let before = crate::api::access::perms::read_restrict(&row, 1)?;
    let at = state.clock.unix();
    let opener = caller.ticket.opener.clone();
    let listed =
        crate::api::access::joining::Joined::listed_sql(&crate::api::Settings::cached(db).await);
    let mut tx = db.begin().await?;
    match op {
        Op::Claim => {
            sqlx::query("UPDATE tickets SET claimed_by = $1 WHERE id = $2")
                .bind(&caller.username)
                .bind(caller.ticket.id)
                .execute(&mut *tx)
                .await?;
        }
        Op::Close(reason) => {
            if caller.ticket.status != "open" {
                return Ok(());
            }
            let reason = reason
                .map(|r| r.trim().chars().take(REASON_MAX).collect::<String>())
                .filter(|r| !r.is_empty());
            if let Some(opener) = &opener {
                rule(
                    &mut tx,
                    &caller.server,
                    &caller.actor,
                    channel,
                    &format!("u:{opener}"),
                    false,
                )
                .await?;
            }
            let closed = format!("closed-{}", plain_name(&old_name));
            sqlx::query("UPDATE channels SET name = $1, restrict_send = 1 WHERE id = $2")
                .bind(&closed)
                .bind(channel)
                .execute(&mut *tx)
                .await?;
            log_state(
                &mut tx,
                caller,
                channel,
                (&old_name, &closed),
                (before.send, true),
            )
            .await?;
            let delete_at = crate::automations::exec::kits::schedule_delete(
                &mut tx,
                &caller.server,
                channel,
                at,
            )
            .await?;
            sqlx::query("UPDATE tickets SET status = 'closed', closed_at = $1, closed_by = $2, close_reason = $3, delete_at = $4 WHERE id = $5")
                .bind(at)
                .bind(&caller.username)
                .bind(reason)
                .bind(delete_at)
                .bind(caller.ticket.id)
                .execute(&mut *tx)
                .await?;
        }
        Op::Reopen => {
            if caller.ticket.status != "closed" {
                return Ok(());
            }
            if let Some(opener) = &opener {
                rule(
                    &mut tx,
                    &caller.server,
                    &caller.actor,
                    channel,
                    &format!("u:{opener}"),
                    true,
                )
                .await?;
            }
            sqlx::query("UPDATE channels SET name = $1, restrict_send = 0 WHERE id = $2")
                .bind(plain_name(&old_name))
                .bind(channel)
                .execute(&mut *tx)
                .await?;
            log_state(
                &mut tx,
                caller,
                channel,
                (&old_name, plain_name(&old_name)),
                (before.send, false),
            )
            .await?;
            crate::automations::exec::kits::keep(&mut tx, &caller.server, channel).await?;
            sqlx::query("UPDATE tickets SET status = 'open', closed_at = NULL, closed_by = NULL, close_reason = NULL, delete_at = NULL WHERE id = $1")
                .bind(caller.ticket.id)
                .execute(&mut *tx)
                .await?;
        }
        Op::Add(name) | Op::Remove(name) if Some(&name) == opener.as_ref() => {
            return Err(ApiError::invalid("That is the ticket's opener", "username"));
        }
        Op::Add(name) => {
            let member = sqlx::query(sqlx::AssertSqlSafe(format!(
                "SELECT 1 FROM members m WHERE server = $1 AND username = $2 AND {listed}"
            )))
            .bind(&caller.server)
            .bind(&name)
            .fetch_optional(&mut *tx)
            .await?
            .is_some();
            if !member {
                return Err(not_found());
            }
            rule(
                &mut tx,
                &caller.server,
                &caller.actor,
                channel,
                &format!("u:{name}"),
                true,
            )
            .await?;
        }
        Op::Remove(name) => {
            rule(
                &mut tx,
                &caller.server,
                &caller.actor,
                channel,
                &format!("u:{name}"),
                false,
            )
            .await?;
        }
    }
    tx.commit().await?;
    state.hub.broadcast(WsEvent::ChannelPermsChanged {
        server: caller.server.clone(),
        channel_id: channel,
    });
    crate::api::servers::announce_channel(state, caller.server.clone(), channel, before, &old_name)
        .await?;
    Ok(())
}

/// Gives `subject` view, send and history in `channel` of `server`, or takes that grant away, and
/// logs the change as `actor`. A rule of `subject` that says anything else stays as it is.
pub(crate) async fn rule(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    server: &str,
    actor: &Actor,
    channel: i64,
    subject: &str,
    on: bool,
) -> Result<(), ApiError> {
    let changed = match on {
        true => sqlx::query("INSERT INTO channel_perms(channel_id, subject, can_view, can_send, can_read_history) VALUES($1, $2, 1, 1, 1) ON CONFLICT(channel_id, subject) DO NOTHING")
            .bind(channel)
            .bind(subject)
            .execute(&mut **tx)
            .await?,
        false => sqlx::query("DELETE FROM channel_perms WHERE channel_id = $1 AND subject = $2 AND can_view = 1 AND can_send = 1 AND can_read_history = 1 AND allow = 0 AND deny = 0")
            .bind(channel)
            .bind(subject)
            .execute(&mut **tx)
            .await?,
    }
    .rows_affected()
        > 0;
    if changed && let Some(at) = audit::channel_ref(&mut **tx, channel).await? {
        let action = match on {
            true => audit::Action::ChannelPermSet,
            false => audit::Action::ChannelPermClear,
        };
        let details = audit::Details::new().channel(&at).set(
            "subject",
            crate::api::servers::rule_subject(tx, subject).await?,
        );
        audit::record(
            tx,
            audit::channel_entry(server, actor, action, &at).details(details),
        )
        .await?;
    }
    Ok(())
}

/// Logs the rename and the send lock of closing or reopening ticket channel `channel`.
async fn log_state(
    tx: &mut sqlx::Transaction<'_, sqlx::Any>,
    caller: &TicketCaller,
    channel: i64,
    names: (&str, &str),
    locked: (bool, bool),
) -> Result<(), ApiError> {
    if let Some(at) = audit::channel_ref(&mut **tx, channel).await? {
        let details = audit::Details::new()
            .change("name", names.0.to_string(), names.1.to_string())
            .change("restrict_send", locked.0, locked.1)
            .channel(&at);
        audit::record(
            tx,
            audit::channel_entry(
                &caller.server,
                &caller.actor,
                audit::Action::ChannelUpdate,
                &at,
            )
            .details(details),
        )
        .await?;
    }
    Ok(())
}

async fn caller(state: &AppState, id: i64, user: &User) -> Result<TicketCaller, ApiError> {
    let channel = resolve_channel(&state.db, id, Some(user), &Proof::none()).await?;
    TicketCaller::decide(&state.db, &channel, user).await
}

/// Read a channel's ticket
///
/// The ticket a channel belongs to, for its header, and what you may do to it. Needs read access
/// to the channel. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/channels/{id}/ticket", tag = "Channels", operation_id = "get_ticket", params(("id" = i64, Path, description = "Channel id")), responses((status = 200, description = "The ticket", body = TicketHere), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, or not a ticket's", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_ticket(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<TicketHere>, ApiError> {
    let TicketCaller {
        ticket,
        server: _,
        username: _,
        actor: _,
        opener,
        staff,
    } = caller(&state, id, &user).await?;
    Ok(Json(TicketHere {
        ticket,
        opener,
        staff,
    }))
}

/// A ticket as its channel's header shows it to you.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct TicketHere {
    /// The ticket of the channel.
    pub ticket: Ticket,
    /// You opened it: you may close it.
    pub opener: bool,
    /// You hold a staff role of its panel or Manage channels: you may claim, close, reopen, add
    /// and remove.
    pub staff: bool,
}

/// Why a ticket is closed.
#[derive(Deserialize, ToSchema)]
pub struct CloseTicketReq {
    /// Up to 200 characters; left out for none.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Claim a ticket
///
/// Marks you as the staff member on the ticket of this channel. Needs a staff role of its panel,
/// or Manage channels. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/channels/{id}/ticket/claim", tag = "Channels", operation_id = "claim_ticket", params(("id" = i64, Path, description = "Channel id")), responses((status = 200, description = "Claimed", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Only the ticket's opener or staff can do that`", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, or not a ticket's", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn claim(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let c = caller(&state, id, &user).await?;
    apply(&state, &c, Op::Claim).await?;
    Ok(ok())
}

/// Close a ticket
///
/// Closes the ticket of this channel: its opener loses the channel, it is renamed `closed-...`
/// and locked, and it is deleted after its panel's `close_after_days` (0 keeps it) unless it is
/// reopened first. Its opener or staff. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/channels/{id}/ticket/close", tag = "Channels", operation_id = "close_ticket", params(("id" = i64, Path, description = "Channel id")), request_body = CloseTicketReq, responses((status = 200, description = "Closed", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Only the ticket's opener or staff can do that`", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, or not a ticket's", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn close(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<CloseTicketReq>,
) -> Result<Json<OkResp>, ApiError> {
    let c = caller(&state, id, &user).await?;
    apply(&state, &c, Op::Close(req.reason)).await?;
    Ok(ok())
}

/// Reopen a ticket
///
/// Gives the opener the channel back, unlocks and renames it, and keeps it. Staff only. General
/// rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/channels/{id}/ticket/reopen", tag = "Channels", operation_id = "reopen_ticket", params(("id" = i64, Path, description = "Channel id")), responses((status = 200, description = "Reopened", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Only the ticket's opener or staff can do that`", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, or not a ticket's", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reopen(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let c = caller(&state, id, &user).await?;
    apply(&state, &c, Op::Reopen).await?;
    Ok(ok())
}

/// Add someone to a ticket
///
/// Lets a member of the server into the ticket's channel. Staff only. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/channels/{id}/ticket/people/{username}", tag = "Channels", operation_id = "add_ticket_person", params(("id" = i64, Path, description = "Channel id"), ("username" = String, Path, description = "The member to add")), responses((status = 200, description = "Added", body = OkResp), (status = 400, description = "`That is the ticket's opener`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Only the ticket's opener or staff can do that`", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, not a ticket's, or no such member", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn add_person(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, username)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let c = caller(&state, id, &user).await?;
    apply(&state, &c, Op::Add(username.to_lowercase())).await?;
    Ok(ok())
}

/// Remove someone from a ticket
///
/// Takes away the channel rule of someone added to the ticket. Staff only. General rate-limit
/// bucket.
#[utoipa::path(delete, path = "/api/v1/channels/{id}/ticket/people/{username}", tag = "Channels", operation_id = "remove_ticket_person", params(("id" = i64, Path, description = "Channel id"), ("username" = String, Path, description = "The member to remove")), responses((status = 200, description = "Removed", body = OkResp), (status = 400, description = "`That is the ticket's opener`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "`Only the ticket's opener or staff can do that`", body = ApiErrorBody), (status = 404, description = "No such channel, one you can't read, or not a ticket's", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn remove_person(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, username)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let c = caller(&state, id, &user).await?;
    apply(&state, &c, Op::Remove(username.to_lowercase())).await?;
    Ok(ok())
}

#[derive(Deserialize, IntoParams)]
pub struct TicketsQuery {
    /// `open` (the default) or `closed`.
    pub status: Option<String>,
    /// Tickets with a smaller id; left out for the newest.
    pub before: Option<i64>,
}

/// A page of tickets.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct TicketPage {
    /// Newest first.
    pub tickets: Vec<Ticket>,
    /// The `before` of the next page; `null` at the end.
    pub next: Option<i64>,
}

/// List a server's tickets
///
/// The tickets whose channel you can view, newest first, up to 50 at a time; a page can hold
/// fewer while `next` is set. General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/servers/{name}/tickets", tag = "Servers", operation_id = "list_tickets", params(("name" = String, Path, description = "Server name, case-insensitive"), TicketsQuery), responses((status = 200, description = "A page of tickets", body = TicketPage), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "No access to the server", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(name): Path<String>,
    Query(q): Query<TicketsQuery>,
) -> Result<Json<TicketPage>, ApiError> {
    let db = &state.db;
    let opened = resolve_server(db, &name.to_lowercase(), Some(&user), &Proof::none()).await?;
    let access = opened.member()?;
    let rights = access.channel_rights(db).await?;
    let status = match q.status.as_deref() {
        Some("closed") => "closed",
        _ => "open",
    };
    let mut tickets = Vec::new();
    let mut before = q.before.unwrap_or(i64::MAX);
    let mut next = None;
    'scan: for _ in 0..SCANS {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT {COLS} FROM tickets WHERE server = $1 AND status = $2 AND id < $3 AND channel_id IS NOT NULL ORDER BY id DESC LIMIT $4"
        )))
        .bind(access.name())
        .bind(status)
        .bind(before)
        .bind(PAGE)
        .fetch_all(db)
        .await?;
        let full = rows.len() as i64 == PAGE;
        for r in &rows {
            let t = ticket_of(r)?;
            before = t.id;
            let shows = t.channel_id.is_some_and(|id| rights.shows(id));
            if shows {
                tickets.push(t);
                if tickets.len() as i64 == PAGE {
                    next = Some(before);
                    break 'scan;
                }
            }
        }
        next = full.then_some(before);
        if !full {
            break;
        }
    }
    Ok(Json(TicketPage { tickets, next }))
}

/// Deletes the closed ticket's channel `channel` of `server` when the marker `key` is still the
/// undo job's own (nobody reopened it): audited by the ticket's automation and announced.
pub(crate) async fn delete_closed(
    state: &AppState,
    actor: &crate::api::audit::Actor,
    server: &str,
    key: &str,
    job: i64,
    channel: i64,
) -> Result<crate::api::servers::Restored, ApiError> {
    use crate::api::servers::Restored;
    let db = &state.db;
    let Some(gone) = crate::api::audit::channel_ref(db, channel).await? else {
        return Ok(Restored::Gone);
    };
    let mut tx = db.begin().await?;
    crate::db::lock_server(&mut tx, server).await?;
    if crate::automations::marks::take(&mut tx, key, job)
        .await?
        .is_none()
    {
        return Ok(Restored::Changed);
    }
    let removed = crate::api::servers::remove_ticket_channel(&mut tx, actor, server, &gone).await?;
    tx.commit().await?;
    if !removed {
        return Ok(Restored::Gone);
    }
    crate::api::servers::announce_removed(state, server, channel).await;
    Ok(Restored::Done)
}
