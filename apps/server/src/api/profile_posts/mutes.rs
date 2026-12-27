//! Post mutes affect timelines, not direct visits, bookmarks or communications.
//! Store stable account ids and never notify the person being muted.
use super::{
    ApiError, ApiErrorBody, AppState, Authed, OkResp, ProfilePostContext, not_found, ok, profile,
};
use crate::{api::friends, db};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::HeaderMap,
};

const MAX: i64 = 500;

/// List accounts muted in post timelines
///
/// Returns only the current account's mute preferences. A mute does not grant profile access.
#[utoipa::path(get,path="/api/v1/me/posts/muted",operation_id="profile_posts_muted",tag="Users",
    responses((status=200,description="Muted usernames, ordered alphabetically",body=Vec<String>),
      (status=401,description="Sign-in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(me): Authed,
) -> Result<Json<Vec<String>>, ApiError> {
    let authors = sqlx::query_scalar::<_, String>(
        "SELECT x.author FROM profile_post_mutes x
        JOIN users u ON u.uid=x.author_uid AND u.username=x.author
        WHERE x.viewer_uid=$1 AND x.viewer=$2 AND u.password_hash<>'!purging'
        ORDER BY x.author LIMIT $3",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(MAX)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(authors))
}

/// Mute an author's posts
///
/// Removes the author from local, recommended and following timelines. This leaves direct visits, follows and messages unchanged.
#[utoipa::path(put,path="/api/v1/me/posts/muted/{username}",operation_id="profile_posts_mute",tag="Users",
    params(("username"=String,Path,description="Account to mute"),ProfilePostContext),
    responses((status=200,description="Posts muted",body=OkResp),
      (status=400,description="Invalid mute or limit reached",body=ApiErrorBody),
      (status=404,description="Profile unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn set(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(username): Path<String>,
    headers: HeaderMap,
    Query(q): Query<ProfilePostContext>,
) -> Result<Json<OkResp>, ApiError> {
    let access = profile(
        &state,
        Some(&me),
        &username,
        Some((&headers, q.server.as_deref())),
    )
    .await?;
    let author = access.author.user();
    if author.uid == me.uid {
        return Err(ApiError::invalid(
            "You cannot mute your own posts",
            "username",
        ));
    }
    let mut tx = db::begin_write(&state.db).await?;
    friends::lock_users(&mut tx, &state.db, &[&me.username, &author.username]).await?;
    let n = sqlx::query_scalar::<_, i64>(
        "SELECT COUNT(*) FROM profile_post_mutes WHERE viewer_uid=$1 AND author_uid<>$2",
    )
    .bind(me.uid)
    .bind(author.uid)
    .fetch_one(&mut *tx)
    .await?;
    if n >= MAX {
        return Err(ApiError::invalid(
            "Unmute another account first",
            "username",
        ));
    }
    let saved = sqlx::query(
        "INSERT INTO profile_post_mutes(viewer,viewer_uid,author,author_uid)
      SELECT m.username,m.uid,u.username,u.uid FROM users m CROSS JOIN users u
      WHERE m.uid=$1 AND u.uid=$2 AND m.username=$3 AND u.username=$4
        AND m.password_hash<>'!purging' AND u.password_hash<>'!purging'
        AND m.suspended_at IS NULL AND u.suspended_at IS NULL
      ON CONFLICT(viewer_uid,author_uid) DO UPDATE SET author=excluded.author",
    )
    .bind(me.uid)
    .bind(author.uid)
    .bind(&me.username)
    .bind(&author.username)
    .execute(&mut *tx)
    .await?;
    if saved.rows_affected() != 1 {
        return Err(not_found());
    }
    tx.commit().await?;
    Ok(ok())
}

/// Unmute an author's posts
///
/// Removes only the signed-in reader's mute. It is safe to repeat even when the author's profile has become private.
#[utoipa::path(delete,path="/api/v1/me/posts/muted/{username}",operation_id="profile_posts_unmute",tag="Users",
    params(("username"=String,Path,description="Account to unmute")),
    responses((status=200,description="Mute removed",body=OkResp),
      (status=401,description="Sign-in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn unset(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(username): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let author = username.trim().to_lowercase();
    if !crate::api::names::could_be_username(&author) {
        return Err(not_found());
    }
    sqlx::query("DELETE FROM profile_post_mutes WHERE viewer_uid=$1 AND author=$2")
        .bind(me.uid)
        .bind(author)
        .execute(&state.db)
        .await?;
    Ok(ok())
}
