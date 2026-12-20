//! Entrant counts, ending a draw early and rerolling without past winners.
use crate::api::access::{self, Proof, grants, resolve_message};
use crate::api::{ApiError, ApiErrorBody, Authed, OkResp, Settings, SettingsExt as _, ok};
use crate::automations::{press, queue};
use crate::db::{User, db_now};
use crate::state::AppState;
use axum::{
    Json,
    extract::{Path, State},
};
use rchat_settings::features::Automations;
use serde::Serialize;
use sqlx::Row;
use utoipa::ToSchema;

/// A giveaway's entry status and the result of its latest draw.
#[derive(Debug, Serialize, ToSchema)]
pub struct GiveawayState {
    /// Deadline for entering the draw in Unix seconds.
    pub ends_at: i64,
    /// Number of distinct entrants.
    pub count: i64,
    /// Whether the signed-in account entered.
    pub entered: bool,
    /// Number of completed draws including rerolls.
    pub round: i64,
    /// The deadline passed or a manager ended the draw.
    pub closed: bool,
    /// Names selected in the latest completed draw.
    pub winners: Vec<String>,
    /// The latest 32-byte random seed in hexadecimal.
    pub seed: Option<String>,
}

/// Read a giveaway
///
/// Reports a giveaway's entrant count, your own entry and the latest draw. Requires access to
/// the original message. The list of entrants is private.
#[utoipa::path(get,path="/api/v1/messages/{id}/giveaway", tag="Messages",
 params(("id"=i64, Path, description="Giveaway message id")),
 responses((status=200, description="Current giveaway", body=GiveawayState),
 (status=401,description="Missing or unknown bearer token",body=ApiErrorBody),
 (status=403,description="Automations disabled in this channel",body=ApiErrorBody),
 (status=404,description="No such visible giveaway or automations disabled on this site",body=ApiErrorBody),
 (status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn get_giveaway(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<GiveawayState>, ApiError> {
    let db = &state.db;
    let message = resolve_message(db, id, Some(&user), &Proof::none()).await?;
    message
        .switches(&Settings::cached(db).await)
        .on::<Automations>()?;
    let row=sqlx::query("SELECT ends_at, round_no, requested, seed, (SELECT COUNT(*) FROM component_entries WHERE message_id=$1), (SELECT COUNT(*) FROM component_entries WHERE message_id=$1 AND username=$2) FROM giveaways WHERE message_id=$1")
       .bind(id).bind(&user.username).fetch_optional(db).await?.ok_or_else(access::not_found)?;
    let round: i64 = row.try_get(1)?;
    let ends_at: i64 = row.try_get(0)?;
    let winners = if round == 0 {
        vec![]
    } else {
        sqlx::query_scalar("SELECT username FROM component_entries WHERE message_id=$1 AND won_in=$2 ORDER BY username").bind(id).bind(round).fetch_all(db).await?
    };
    Ok(Json(GiveawayState {
        ends_at,
        count: row.try_get(4)?,
        entered: row.try_get::<i64, _>(5)? != 0,
        round,
        closed: round > 0 || row.try_get::<i64, _>(2)? > 0 || ends_at <= state.clock.unix(),
        winners,
        seed: row.try_get(3)?,
    }))
}

async fn request(
    state: &AppState,
    user: &User,
    id: i64,
    reroll: bool,
) -> Result<Json<OkResp>, ApiError> {
    let db = &state.db;
    let message = resolve_message(db, id, Some(user), &Proof::none()).await?;
    message
        .switches(&Settings::cached(db).await)
        .on::<Automations>()?;
    let ch = message.channel().ok_or_else(access::not_found)?;
    let grant = ch.server().grant::<grants::ManageAutomations>(db).await?;
    let mut edit = grant.editing(db).await?;
    edit.channel(ch).await?;
    let server = edit.server();
    let row=sqlx::query("SELECT g.round_no,g.requested,p.cause FROM giveaways g JOIN automation_posts p ON p.message_id=g.message_id JOIN messages m ON m.id=g.message_id WHERE g.message_id=$1 AND p.server=$2 AND m.channel_id=$3")
        .bind(id).bind(server).bind(ch.id()).fetch_optional(edit.conn()).await?.ok_or_else(access::not_found)?;
    let round: i64 = row.try_get(0)?;
    if reroll != (round > 0) || row.try_get::<i64, _>(1)? > round {
        return Err(ApiError::invalid(
            "This giveaway is not ready for that action",
            "id",
        ));
    }
    let chain =
        queue::Cause::of(serde_json::from_str(&row.try_get::<String, _>(2)?).unwrap_or_default());
    let next = round + 1;
    let now = db_now(edit.conn()).await?;
    let payload = serde_json::json!({"giveaway":id,"round":next,"actor":edit.actor().named(),"staff":edit.actor().is_staff(),"manual":true});
    sqlx::query("UPDATE giveaways SET requested=$1 WHERE message_id=$2")
        .bind(next)
        .bind(id)
        .execute(edit.conn())
        .await?;
    let job = queue::insert_id(
        edit.conn(),
        &queue::NewJob {
            server: Some(server),
            username: None,
            automation: None,
            kind: queue::Kind::Finish,
            payload: &payload,
            cause: &chain,
            due_at: now,
            dedupe: Some(&format!("giveaway:{id}:request:{next}")),
        },
        now,
    )
    .await?;
    edit.commit().await?;
    press::settle_jobs(state, job.as_slice()).await;
    Ok(ok())
}

/// End a giveaway now
///
/// Closes entries and queues the draw immediately. Requires Manage automations and access to the original message.
#[utoipa::path(post,path="/api/v1/messages/{id}/giveaway/end", tag="Messages",
 params(("id"=i64, Path, description="Giveaway message id")),
 responses((status=200, description="Draw run or queued", body=OkResp),
 (status=400,description="The giveaway is not ready for this action",body=ApiErrorBody),
 (status=401,description="Missing or unknown bearer token",body=ApiErrorBody),
 (status=403,description="Requires Manage automations",body=ApiErrorBody),
 (status=404,description="No such visible giveaway or automations disabled on this site",body=ApiErrorBody),
 (status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn end_giveaway(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    Box::pin(request(&state, &user, id, false)).await
}

/// Reroll a giveaway
///
/// Queues another draw excluding every previous winner. Requires Manage automations and access to the original message.
#[utoipa::path(post,path="/api/v1/messages/{id}/giveaway/reroll", tag="Messages",
 params(("id"=i64, Path, description="Giveaway message id")),
 responses((status=200, description="Draw run or queued", body=OkResp),
 (status=400,description="The giveaway is not ready for this action",body=ApiErrorBody),
 (status=401,description="Missing or unknown bearer token",body=ApiErrorBody),
 (status=403,description="Requires Manage automations",body=ApiErrorBody),
 (status=404,description="No such visible giveaway or automations disabled on this site",body=ApiErrorBody),
 (status=429,description="Too many requests",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn reroll_giveaway(
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Authed(user): Authed,
) -> Result<Json<OkResp>, ApiError> {
    Box::pin(request(&state, &user, id, true)).await
}
