//! Encrypted edits, reactions, votes and poll closes of encrypted messages.

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::send::{Sealed, envelope};
use crate::api::access::{AnnotationKind, Proof, ResolvedMessage, not_found, resolve_message};
use crate::api::{ApiError, ApiErrorBody, Authed, Message, OkResp, Paged, ok};
use crate::db::{Db, User};
use crate::e2ee::content::Annotation;
use crate::state::AppState;
use crate::ws::{Updated, WsEvent};

const PAGE: i64 = 50;
/// Most reactions one author keeps on one message.
pub const REACTIONS_PER_AUTHOR: i64 = 20;
/// Superseded edits kept for reports.
pub const TRAIL_KEEP: i64 = 5;
const TOO_MANY: &str = "Too many reactions";

/// An encrypted edit.
#[derive(Deserialize, ToSchema)]
pub struct SealedEdit {
    /// The envelope, base64url without padding, with the timer of the message.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
}

/// A new encrypted annotation.
#[derive(Deserialize, ToSchema)]
pub struct AnnotationReq {
    /// `react`, `vote` or `poll_close`.
    pub kind: String,
    /// The envelope, base64url without padding, with the timer of the message.
    pub env: String,
    /// The franking commitment in lowercase hexadecimal. Senders use HMAC-SHA512.
    pub frank: String,
}

/// An annotation as stored.
#[derive(Serialize, ToSchema)]
pub struct AnnotationOut {
    /// The annotation as stored.
    pub annotation: Annotation,
}

/// The DM of an encrypted message, its other participant, and the device that writes.
async fn place(
    state: &AppState,
    message: &ResolvedMessage,
    user: &User,
    headers: &HeaderMap,
) -> Result<(i64, String, super::E2eeDevice, u32), ApiError> {
    let db = &state.db;
    let scope = message.scope();
    if !user.principal.reads_encrypted(db, scope).await? {
        return Err(ApiError::insufficient_scope("encrypted.send"));
    }
    let dm = scope
        .dm_id()
        .ok_or_else(|| ApiError::invalid("This place doesn't take encrypted messages", "id"))?;
    let peer = scope
        .dm_users()
        .and_then(|users| users.iter().find(|u| **u != user.username).cloned())
        .unwrap_or_else(|| user.username.clone());
    let token = crate::api::bearer_token(headers).unwrap_or_default();
    let device = super::E2eeDevice::sender(db, user, token).await?;
    let timer: i64 = sqlx::query_scalar("SELECT timer FROM e2ee_bodies WHERE message_id = $1")
        .bind(scope.id())
        .fetch_optional(db)
        .await?
        .ok_or_else(not_found)?;
    Ok((dm, peer, device, u32::try_from(timer).unwrap_or(0)))
}

const ANNOTATION_COLS: &str =
    "id, kind, author, device_id, group_id, epoch, sender_leaf, env, frank, created_at";

fn annotation_of(r: &sqlx::any::AnyRow) -> sqlx::Result<Annotation> {
    Ok(Annotation {
        id: r.try_get(0)?,
        kind: r.try_get(1)?,
        author: r.try_get(2)?,
        device: r.try_get(3)?,
        group: r.try_get(4)?,
        epoch: r.try_get(5)?,
        sender_leaf: r.try_get(6)?,
        env: URL_SAFE_NO_PAD.encode(r.try_get::<Vec<u8>, _>(7)?),
        frank: r.try_get(8)?,
        created_at: r.try_get(9)?,
    })
}

async fn insert(
    conn: &mut AnyConnection,
    message: i64,
    kind: AnnotationKind,
    author: &str,
    sealed: &Sealed,
    now: i64,
) -> sqlx::Result<Annotation> {
    let sql = format!(
        "INSERT INTO e2ee_annotations(message_id, kind, author, device_id, group_id, epoch, sender_leaf, env, frank, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8, $9, $10) RETURNING {ANNOTATION_COLS}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(message)
        .bind(kind.as_str())
        .bind(author)
        .bind(&sealed.device)
        .bind(&sealed.group)
        .bind(sealed.epoch)
        .bind(sealed.sender_leaf)
        .bind(&sealed.env)
        .bind(&sealed.frank)
        .bind(now)
        .fetch_one(&mut *conn)
        .await?;
    annotation_of(&row)
}

/// Stores an encrypted edit of message `id` by `user`: the edit becomes the message's newest
/// `edit` annotation, the one before it moves to the trail (the newest five are kept), and the
/// message is marked edited. Emits `message_updated`.
pub(crate) async fn edit(
    state: &AppState,
    user: &User,
    headers: &HeaderMap,
    id: i64,
    req: SealedEdit,
) -> Result<Message, ApiError> {
    let db = &state.db;
    let message = resolve_message(db, id, Some(user), &Proof::none()).await?;
    let message = user.edit_target(&message, true)?.message();
    if !message.scope().e2ee() {
        return Err(ApiError::invalid(
            "Plain messages can't be edited into encrypted ones",
            "e2ee",
        ));
    }
    let right = message.annotate_right(db, AnnotationKind::Edit).await?;
    let settings = crate::api::Settings::cached(db).await;
    crate::api::access::switches::Switches::site(&settings)
        .on::<rchat_settings::features::Edits>()?;
    let (dm, peer, device, timer) = place(state, right.message(), user, headers).await?;
    let now = state.clock.unix();
    let sealed = envelope(
        state,
        dm,
        &peer,
        &device,
        (&req.env, &req.frank),
        timer,
        now,
    )
    .await?;
    let mut tx = db.begin().await?;
    let before = sqlx::query("SELECT id, device_id, group_id, epoch, sender_leaf, frank, created_at FROM e2ee_annotations WHERE message_id = $1 AND kind = 'edit'")
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    for r in &before {
        let aid: i64 = r.try_get(0)?;
        sqlx::query("INSERT INTO e2ee_edit_trail(annotation_id, message_id, device_id, group_id, epoch, sender_leaf, frank, created_at) VALUES($1, $2, $3, $4, $5, $6, $7, $8)")
            .bind(aid)
            .bind(id)
            .bind(r.try_get::<String, _>(1)?)
            .bind(r.try_get::<String, _>(2)?)
            .bind(r.try_get::<i64, _>(3)?)
            .bind(r.try_get::<i64, _>(4)?)
            .bind(r.try_get::<String, _>(5)?)
            .bind(r.try_get::<i64, _>(6)?)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM e2ee_annotations WHERE id = $1")
            .bind(aid)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM e2ee_edit_trail WHERE message_id = $1 AND annotation_id NOT IN (SELECT annotation_id FROM e2ee_edit_trail WHERE message_id = $1 ORDER BY annotation_id DESC LIMIT $2)")
        .bind(id)
        .bind(TRAIL_KEEP)
        .execute(&mut *tx)
        .await?;
    insert(
        &mut tx,
        id,
        AnnotationKind::Edit,
        &user.username,
        &sealed,
        now,
    )
    .await?;
    sqlx::query("UPDATE messages SET edited_at = $2 WHERE id = $1")
        .bind(id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    let updated = crate::api::messages::load_broadcast(db, id)
        .await?
        .ok_or_else(not_found)?;
    state.hub.broadcast(WsEvent::MessageUpdated {
        server: None,
        channel_id: None,
        update: Updated::full(updated.clone()),
        dm_users: message
            .scope()
            .dm_users()
            .map(<[String]>::to_vec)
            .unwrap_or_default(),
    });
    Ok(updated)
}

fn broadcast(
    state: &AppState,
    message: &ResolvedMessage,
    ev: impl FnOnce(Option<Vec<String>>) -> WsEvent,
) {
    state
        .hub
        .broadcast(ev(message.scope().dm_users().map(<[String]>::to_vec)));
}

/// Annotate an encrypted message
///
/// An encrypted reaction (`react`), vote (`vote`) or poll close (`poll_close`, its author
/// only) of an encrypted DM message, sealed like a message with the message's timer. Reactions
/// and votes need what plain ones need. An author keeps at most 20 reactions on one message,
/// and a message at most `E2EE_ANNOTATIONS_PER_MESSAGE` (2000) by default (400 `Too many
/// reactions`); an author's new vote replaces their last. Emits `e2ee_annotation`. Requires a
/// bearer token and a registered device in the DM's group. General rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/messages/{id}/annotations", tag = "End-to-end encryption", operation_id = "e2ee_annotate", params(("id" = i64, Path, description = "Message id")), request_body = AnnotationReq, responses((status = 200, description = "The annotation", body = AnnotationOut), (status = 400, description = "An unknown kind, `That message isn't end-to-end encrypted`, `Too many reactions`, `Invalid envelope`, `Timer mismatch` or `Register this device first`", body = ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 403, description = "A block between the DM participants, or not the poll's author", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, or one you can't read; identical responses. Also while the site's `e2ee` switch is off", body = ApiErrorBody), (status = 409, description = "The group moved on or waits (reason `encryption`)", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn annotate(
    State(state): State<AppState>,
    Authed(user): Authed,
    headers: HeaderMap,
    Path(id): Path<i64>,
    Json(req): Json<AnnotationReq>,
) -> Result<Json<AnnotationOut>, ApiError> {
    let db = &state.db;
    let kind = match AnnotationKind::from_text(&req.kind) {
        Some(AnnotationKind::Edit) | None => {
            return Err(ApiError::invalid(
                "kind must be react, vote or poll_close",
                "kind",
            ));
        }
        Some(kind) => kind,
    };
    let message = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    let right = message.annotate_right(db, kind).await?;
    let (dm, peer, device, timer) = place(&state, right.message(), &user, &headers).await?;
    let now = state.clock.unix();
    let sealed = envelope(
        &state,
        dm,
        &peer,
        &device,
        (&req.env, &req.frank),
        timer,
        now,
    )
    .await?;
    let mut tx = db.begin().await?;
    match kind {
        AnnotationKind::React => {
            let counts = sqlx::query("SELECT COUNT(*), SUM(CASE WHEN author = $2 THEN 1 ELSE 0 END) FROM e2ee_annotations WHERE message_id = $1 AND kind = 'react'")
                .bind(id)
                .bind(&user.username)
                .fetch_one(&mut *tx)
                .await?;
            let (all, mine): (i64, Option<i64>) = (counts.try_get(0)?, counts.try_get(1)?);
            if mine.unwrap_or(0) >= REACTIONS_PER_AUTHOR
                || all >= i64::from(state.limits.e2ee_annotations_per_message)
            {
                return Err(ApiError::limit(
                    StatusCode::BAD_REQUEST,
                    TOO_MANY,
                    &rchat_settings::items::E2EE_ANNOTATIONS_PER_MESSAGE,
                ));
            }
        }
        AnnotationKind::Vote => {
            sqlx::query("DELETE FROM e2ee_annotations WHERE message_id = $1 AND kind = 'vote' AND author = $2")
                .bind(id)
                .bind(&user.username)
                .execute(&mut *tx)
                .await?;
        }
        AnnotationKind::PollClose | AnnotationKind::Edit => {}
    }
    let annotation = insert(&mut tx, id, kind, &user.username, &sealed, now).await?;
    tx.commit().await?;
    let scope = message.scope();
    let sent = annotation.clone();
    broadcast(&state, &message, |dm_users| WsEvent::E2eeAnnotation {
        at: crate::ws::At {
            server: scope.server().map(str::to_string),
            channel_id: scope.channel_id(),
            dm_id: scope.dm_id(),
            dm_users,
        },
        message_id: id,
        annotation: Box::new(sent),
    });
    Ok(Json(AnnotationOut { annotation }))
}

/// Remove an encrypted annotation
///
/// Its author takes back a reaction or a vote. Emits `e2ee_annotation_removed`. Requires a
/// bearer token. General rate-limit bucket.
#[utoipa::path(delete, path = "/api/v1/messages/{id}/annotations/{aid}", tag = "End-to-end encryption", operation_id = "e2ee_remove_annotation", params(("id" = i64, Path, description = "Message id"), ("aid" = i64, Path, description = "Annotation id")), responses((status = 200, description = "Removed", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message or annotation of yours; identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn remove(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path((id, aid)): Path<(i64, i64)>,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let message = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    if !user.principal.reads_encrypted(db, message.scope()).await? {
        return Err(not_found());
    }
    let gone = sqlx::query("DELETE FROM e2ee_annotations WHERE id = $1 AND message_id = $2 AND author = $3 AND kind IN ('react', 'vote')")
        .bind(aid)
        .bind(id)
        .bind(&user.username)
        .execute(db)
        .await?
        .rows_affected();
    if gone != 1 {
        return Err(not_found());
    }
    let scope = message.scope();
    broadcast(&state, &message, |dm_users| {
        WsEvent::E2eeAnnotationRemoved {
            at: crate::ws::At {
                server: scope.server().map(str::to_string),
                channel_id: scope.channel_id(),
                dm_id: scope.dm_id(),
                dm_users,
            },
            message_id: id,
            id: aid,
        }
    });
    Ok(ok())
}

/// Where a page of annotations starts.
#[derive(Deserialize, IntoParams)]
pub struct AnnotationsQuery {
    /// The last annotation id read.
    #[serde(default)]
    pub after: i64,
    /// Only this kind.
    #[serde(default)]
    pub kind: Option<String>,
}

/// List an encrypted message's annotations
///
/// Its encrypted edits, reactions, votes and poll closes after `after`, oldest first, 50 a
/// page with `X-Next-Cursor`. For anyone who can read the message. Requires a bearer token.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/messages/{id}/annotations", tag = "End-to-end encryption", operation_id = "e2ee_annotations", params(("id" = i64, Path, description = "Message id"), AnnotationsQuery), responses((status = 200, description = "The page", body = Vec<Annotation>), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "`Not found`: no such message, or one you can't read; identical responses", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(q): Query<AnnotationsQuery>,
) -> Result<Paged<Annotation>, ApiError> {
    let db = &state.read();
    let message = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    if !user.principal.reads_encrypted(db, message.scope()).await? {
        return Err(not_found());
    }
    let sql = format!(
        "SELECT {ANNOTATION_COLS} FROM e2ee_annotations WHERE message_id = $1 AND id > $2 AND ($3 = '' OR kind = $3) ORDER BY id LIMIT $4"
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .bind(q.after)
        .bind(q.kind.unwrap_or_default())
        .bind(PAGE + 1)
        .fetch_all(db)
        .await?;
    let more = rows.len() as i64 > PAGE;
    let page = rows
        .iter()
        .take(PAGE as usize)
        .map(annotation_of)
        .collect::<sqlx::Result<Vec<_>>>()?;
    if let Some(grant) = user.principal.grant()
        && !page.iter().all(|a| {
            grant
                .encryption
                .as_ref()
                .is_some_and(|access| access.reads(&a.group, a.epoch, message.scope().dm_id()))
        })
    {
        return Err(not_found());
    }
    let next = match (more, page.last()) {
        (true, Some(last)) => Some(last.id.to_string()),
        (_, _) => None,
    };
    Ok(Paged(page, next))
}

/// The annotations messages carry: per message, its newest edit and up to 200 others, oldest
/// first, and whether there are more.
pub(crate) async fn carried(
    db: &Db,
    ids: &[i64],
) -> sqlx::Result<std::collections::HashMap<i64, (Vec<Annotation>, bool)>> {
    let mut out: std::collections::HashMap<i64, (Vec<Annotation>, bool)> = Default::default();
    if ids.is_empty() {
        return Ok(out);
    }
    let list = crate::api::placeholders(1, ids.len());
    let sql = format!(
        "SELECT {ANNOTATION_COLS}, message_id FROM (SELECT a.*, ROW_NUMBER() OVER (PARTITION BY a.message_id, a.kind = 'edit' ORDER BY CASE WHEN a.kind = 'edit' THEN -a.id ELSE a.id END) AS n FROM e2ee_annotations a WHERE a.message_id IN ({list})) t WHERE (t.kind = 'edit' AND t.n = 1) OR (t.kind <> 'edit' AND t.n <= 201) ORDER BY t.message_id, t.id"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
    for id in ids {
        query = query.bind(*id);
    }
    for r in &query.fetch_all(db).await? {
        let annotation = annotation_of(r)?;
        let message: i64 = r.try_get(10)?;
        let (list, more) = out.entry(message).or_default();
        let others = list.iter().filter(|a| a.kind != "edit").count();
        match annotation.kind.as_str() {
            "edit" => list.push(annotation),
            _ if others < 200 => list.push(annotation),
            _ => *more = true,
        }
    }
    for (list, _) in out.values_mut() {
        list.sort_by_key(|a| a.id);
    }
    Ok(out)
}
