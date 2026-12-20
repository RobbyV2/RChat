//! Moderator notes and warnings for hosted server members.
//!
//! Kick holders share notes. A warning additionally requires the moderator to outrank the
//! member. Notes survive a rejoin for the same retention period as onboarding answers.

use axum::Json;
use axum::extract::{Path, State};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use utoipa::ToSchema;

use crate::api::access::grants;
use crate::api::access::{self, Proof, ServerAccess, resolve_server};
use crate::api::audit::{self, Details, Entry, Target};
use crate::api::notices::{self, NewNotice, NoticeKind};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, check_len, ok};
use crate::automations::produce;
use crate::crypt::copies;
use crate::db::Db;
use crate::state::AppState;

const NOTE_MAX: usize = 1_000;
const NOTE_CAP: i64 = 100;

#[derive(Debug, Serialize, ToSchema)]
/// A private note shared by moderators of this server.
pub struct MemberNote {
    /// Identifies this note for deletion.
    pub id: i64,
    /// Member the note is about.
    pub username: String,
    /// Moderator, or null for staff and deleted authors.
    pub author: Option<String>,
    /// Text visible only to moderators.
    pub note: String,
    /// Creation time in Unix seconds.
    pub created_at: i64,
}

#[derive(Debug, Deserialize, ToSchema)]
/// Text to add to the member's private moderation history.
pub struct MemberNoteReq {
    /// Up to 1,000 characters.
    pub note: String,
}

#[derive(Debug, Deserialize, ToSchema)]
/// The reason the member receives with the warning.
pub struct WarnMemberReq {
    /// Shown to the warned member and in the audit log. Up to 300 characters.
    pub reason: String,
}

async fn edit<'a>(
    db: &Db,
    access: &'a ServerAccess,
    target: &str,
) -> Result<grants::LockedGrant<'a, grants::Kick>, ApiError> {
    let grant = access.grant::<grants::Kick>(db).await?;
    let mut edit = grant.editing(db).await?;
    if !access.member_in(edit.conn(), target).await? {
        return Err(access::missing(access::Missing::Member));
    }
    Ok(edit)
}

/// List a member's notes
///
/// Returns up to 100 notes, newest first. Requires Kick.
#[utoipa::path(get, path = "/api/v1/servers/{name}/members/{username}/notes", tag = "Moderation",
    params(("name" = String, Path, description = "Server name"), ("username" = String, Path, description = "Member username")),
    responses((status = 200, description = "Notes", body = [MemberNote]), (status = 400, description = "Invalid input", body = ApiErrorBody),
    (status = 401, description = "Missing or unknown token", body = ApiErrorBody),
    (status = 403, description = "Requires Kick and, for warnings, higher rank", body = ApiErrorBody),
    (status = 404, description = "No such server, member or note", body = ApiErrorBody),
    (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list_member_notes(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
) -> Result<Json<Vec<MemberNote>>, ApiError> {
    let username = username.to_lowercase();
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let grant = access.grant::<grants::Kick>(db).await?;
    if !grant.has_member(db, &username).await? {
        return Err(access::missing(access::Missing::Member));
    }
    let rows=sqlx::query("SELECT id, author, note, created_at, sealed FROM member_notes WHERE server=$1 AND username=$2 AND left_at IS NULL ORDER BY id DESC LIMIT 100")
      .bind(grant.server()).bind(&username).fetch_all(db).await?;
    let opener = copies::Opener::of_rows(db, &rows, 4).await?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id: i64 = r.try_get(0)?;
        let note = match r.try_get::<Option<Vec<u8>>, _>(4)? {
            Some(bytes) => opener
                .text(copies::MEMBER_NOTES, &id.to_string(), &bytes)
                .ok_or_else(|| ApiError::keys("Cannot read this note"))?,
            None => r.try_get(2)?,
        };
        out.push(MemberNote {
            id,
            username: username.clone(),
            author: r.try_get(1)?,
            note,
            created_at: r.try_get(3)?,
        });
    }
    Ok(Json(out))
}

/// Add a private moderator note
///
/// Shares the note with moderators who have Kick. The member receives no notification.
#[utoipa::path(post, path = "/api/v1/servers/{name}/members/{username}/notes", tag = "Moderation",
    params(("name" = String, Path, description = "Server name"), ("username" = String, Path, description = "Member username")), request_body = MemberNoteReq,
    responses((status = 200, description = "Added note", body = MemberNote), (status = 400, description = "Invalid input", body = ApiErrorBody),
    (status = 401, description = "Missing or unknown token", body = ApiErrorBody),
    (status = 403, description = "Requires Kick and, for warnings, higher rank", body = ApiErrorBody),
    (status = 404, description = "No such server, member or note", body = ApiErrorBody),
    (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn add_member_note(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
    Json(req): Json<MemberNoteReq>,
) -> Result<Json<MemberNote>, ApiError> {
    let username = username.to_lowercase();
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let note = req.note.trim().to_owned();
    check_len(&note, NOTE_MAX, "Note")?;
    if note.is_empty() {
        return Err(ApiError::invalid("Note cannot be empty", "note"));
    }
    let mut edit = edit(db, &access, &username).await?;
    let name = edit.server();
    let author = edit.actor().named().map(str::to_owned);
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM member_notes WHERE server=$1 AND username=$2")
            .bind(name)
            .bind(&username)
            .fetch_one(edit.conn())
            .await?;
    if n >= NOTE_CAP {
        return Err(ApiError::invalid(
            "Each member can have up to 100 notes",
            "note",
        ));
    }
    let created_at = state.clock.unix();
    let sealer = crate::api::seal::copy_sealer_of(
        &crate::db::ring(db),
        edit.conn(),
        crate::api::seal::Source::Server(name),
    )
    .await?;
    let id:i64=sqlx::query_scalar("INSERT INTO member_notes(server, username, author, note, created_at) VALUES($1,$2,$3,$4,$5) RETURNING id")
        .bind(name).bind(&username).bind(&author).bind(if sealer.is_some(){""}else{note.as_str()}).bind(created_at).fetch_one(edit.conn()).await?;
    if let Some(sealer) = sealer {
        let record = sealer.seal(copies::MEMBER_NOTES, &id.to_string(), note.as_bytes());
        sqlx::query("UPDATE member_notes SET sealed=$1 WHERE id=$2")
            .bind(record)
            .bind(id)
            .execute(edit.conn())
            .await?;
    }
    edit.commit().await?;
    Ok(Json(MemberNote {
        id,
        username,
        author,
        note,
        created_at,
    }))
}

/// Delete a moderator note
///
/// Removes the specified note from this member's history. Requires Kick.
#[utoipa::path(delete, path = "/api/v1/servers/{name}/members/{username}/notes/{id}", tag = "Moderation",
    params(("name" = String, Path, description = "Server name"), ("username" = String, Path, description = "Member username"), ("id" = i64, Path, description = "Note id")),
    responses((status = 200, description = "Done", body = OkResp), (status = 400, description = "Invalid input", body = ApiErrorBody),
    (status = 401, description = "Missing or unknown token", body = ApiErrorBody),
    (status = 403, description = "Requires Kick and, for warnings, higher rank", body = ApiErrorBody),
    (status = 404, description = "No such server, member or note", body = ApiErrorBody),
    (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn delete_member_note(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username, id)): Path<(String, String, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let username = username.to_lowercase();
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let mut edit = edit(db, &access, &username).await?;
    let changed = sqlx::query("DELETE FROM member_notes WHERE id=$1 AND server=$2 AND username=$3")
        .bind(id)
        .bind(edit.server())
        .bind(username)
        .execute(edit.conn())
        .await?;
    if changed.rows_affected() == 0 {
        return Err(access::not_found());
    }
    edit.commit().await?;
    Ok(ok())
}

/// Warn a member
///
/// Records the warning in the audit log, increments the warning count and sends a private
/// notice even when the member is offline. Requires Kick and a higher rank than the member.
#[utoipa::path(post, path = "/api/v1/servers/{name}/members/{username}/warn", tag = "Moderation",
    params(("name" = String, Path, description = "Server name"), ("username" = String, Path, description = "Member username")), request_body = WarnMemberReq,
    responses((status = 200, description = "Done", body = OkResp), (status = 400, description = "Invalid input", body = ApiErrorBody),
    (status = 401, description = "Missing or unknown token", body = ApiErrorBody),
    (status = 403, description = "Requires Kick and, for warnings, higher rank", body = ApiErrorBody),
    (status = 404, description = "No such server, member or note", body = ApiErrorBody),
    (status = 429, description = "Too many requests", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn warn_member(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((name, username)): Path<(String, String)>,
    Json(req): Json<WarnMemberReq>,
) -> Result<Json<OkResp>, ApiError> {
    let username = username.to_lowercase();
    let user = access::acting_on(&user, &username);
    let db = &state.db;
    let access = resolve_server(db, &name, Some(&user), &Proof::none()).await?;
    let grant = access.grant::<grants::Kick>(db).await?;
    let moderated = grant.moderate(db, &username).await?;
    let reason = crate::api::timeouts::clean_reason(Some(req.reason))?
        .ok_or_else(|| ApiError::invalid("Enter a reason", "reason"))?;
    let mut edit = edit(db, &access, &username).await?;
    let name = edit.server();
    let actor = if moderated.actor().is_staff() {
        moderated.actor()
    } else {
        edit.actor()
    }
    .clone();
    if !actor.is_staff() {
        use rchat_perms::{
            Mask,
            hier::{self, Actor},
        };
        let member = |rank, bits: i64| Actor {
            rank,
            bits: bits as Mask,
        };
        let conn = edit.conn();
        let me = member(
            access::ranks::rank_in(conn, name, &user.username).await?,
            access::plain_member_perms_in(conn, name, &user.username).await?,
        );
        let other = member(
            access::ranks::rank_in(conn, name, &username).await?,
            access::plain_member_perms_in(conn, name, &username).await?,
        );
        if !hier::may_moderate(&me, &other, 0, access::ranks::guard_in(conn, name).await?) {
            return Err(ApiError::perm("You can't moderate this member", "rank"));
        }
    }
    let id = audit::record_id(
        edit.conn(),
        Entry::new(name, &actor, audit::Action::MemberWarn)
            .target(Target::user(&username))
            .details(Details::new().set("reason", reason.as_str())),
    )
    .await?;
    let before: i64 = sqlx::query_scalar(
        "SELECT value FROM automation_counters WHERE server=$1 AND name='warnings' AND target=$2",
    )
    .bind(name)
    .bind(&username)
    .fetch_optional(edit.conn())
    .await?
    .unwrap_or(0);
    let after = before.saturating_add(1);
    sqlx::query("INSERT INTO automation_counters(server,name,target,value,window_hits,recent_jobs,updated_at) VALUES($1,'warnings',$2,$3,'[]','[]',$4) ON CONFLICT(server,name,target) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at")
        .bind(name).bind(&username).bind(after).bind(state.clock.unix()).execute(edit.conn()).await?;
    let event = produce::Event::new("counter_reached", format!("warn:{id}"))
        .about(&username)
        .counter_reached("warnings", before, after);
    produce::event(edit.conn(), &state, name, &event).await?;
    let text = format!("You got a warning in {}: {reason}", edit.display());
    let notice = notices::insert(
        edit.conn(),
        &NewNotice {
            username: &username,
            server: Some(name),
            channel_id: None,
            kind: NoticeKind::Warning,
            text: &text,
            jump: None,
        },
    )
    .await?;
    edit.commit().await?;
    notices::announce(&state, &username, notice);
    Ok(ok())
}
