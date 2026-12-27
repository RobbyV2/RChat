//! A reaction stores the post key, never a second copy of its contents.
//! The only public totals are favourites and boosts. Saved lists are personal.
use std::collections::HashSet;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::HeaderMap,
    routing::{get, put},
};
use sqlx::Row;

use super::{
    FollowingPosts, ProfilePost, ProfilePostAudience, ProfilePostContext, ProfilePostQuery, enrich,
    notices, public_item, store, visible_summary,
};
use crate::{
    api::{
        ApiError, ApiErrorBody, Authed, OkResp,
        access::{Caller, Proof, not_found, seen_among},
        allowed,
        disappearing::history,
        friends, lookup,
        lookup::LookupClass,
        ok, placeholders, row_user_ref, social_policy,
    },
    crypt::copies,
    db::{self, Db, User},
    state::AppState,
};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/profile-posts/{id}/reactions/{kind}",
            put(put_reaction).delete(delete_reaction),
        )
        .route("/me/posts/saved/{kind}", history(get(saved)))
}

/// None represents a private bookmark. No notification, count, or activity
/// should reveal whether anyone else has saved a post.
fn notification(kind: &str) -> Result<Option<notices::Kind>, ApiError> {
    match kind {
        "favourite" => Ok(Some(notices::Kind::Favourite)),
        "boost" => Ok(Some(notices::Kind::Boost)),
        "bookmark" => Ok(None),
        _ => Err(ApiError::invalid("Unknown post reaction", "kind")),
    }
}

/// One query for the whole visible page. Ignore suspended actors and blocks in
/// either direction between an actor and the author or the current reader.
pub(super) async fn fill(
    db: &Db,
    viewer_uid: Option<i64>,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    if posts.is_empty() {
        return Ok(());
    }
    let sql = format!(
        "SELECT r.post_id,
           COUNT(CASE WHEN r.kind='favourite' THEN 1 END) AS favourites,
           COUNT(CASE WHEN r.kind='boost' AND p.audience='public' AND g.post_id IS NOT NULL
                      THEN 1 END) AS boosts,
           COUNT(CASE WHEN r.kind='favourite' AND r.actor_uid=$1 THEN 1 END) AS favourited,
           COUNT(CASE WHEN r.kind='boost' AND r.actor_uid=$1 THEN 1 END) AS boosted,
           COUNT(CASE WHEN r.kind='bookmark' AND r.actor_uid=$1 THEN 1 END) AS bookmarked
         FROM profile_post_reactions r
         JOIN profile_posts p ON p.id=r.post_id
         JOIN users u ON u.uid=r.actor_uid AND u.username=r.actor
         LEFT JOIN profile_post_publications g ON g.post_id=p.id
         LEFT JOIN users v ON v.uid=$1
         WHERE r.post_id IN ({}) AND (r.kind<>'bookmark' OR r.actor_uid=$1)
           AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
           AND NOT EXISTS(SELECT 1 FROM blocks b
             WHERE (b.blocker=r.actor AND b.blocked IN (p.author,v.username))
                OR (b.blocked=r.actor AND b.blocker IN (p.author,v.username)))
         GROUP BY r.post_id",
        placeholders(2, posts.len()),
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer_uid);
    for post in posts.iter_mut() {
        query = query.bind(post.id);
        post.stats.favourites = 0;
        post.stats.boosts = 0;
        post.stats.favourited = false;
        post.stats.boosted = false;
        post.stats.bookmarked = false;
    }
    for row in query.fetch_all(db).await? {
        let id: i64 = row.try_get("post_id")?;
        for post in posts.iter_mut().filter(|post| post.id == id) {
            post.stats.favourites = row.try_get("favourites")?;
            post.stats.boosts = row.try_get("boosts")?;
            post.stats.favourited = row.try_get::<i64, _>("favourited")? > 0;
            post.stats.boosted = row.try_get::<i64, _>("boosted")? > 0;
            post.stats.bookmarked = row.try_get::<i64, _>("bookmarked")? > 0;
        }
    }
    Ok(())
}

/// Preserve the context of a profile card when saving an update. Boosts
/// never use it to establish public visibility.
async fn visible_in(
    state: &AppState,
    me: &User,
    id: i64,
    headers: &HeaderMap,
    server: Option<&str>,
) -> Result<ProfilePost, ApiError> {
    if server.is_none() && !headers.contains_key("x-subject-binding") {
        return visible_summary(state, Some(me), id).await;
    }
    let author: String = sqlx::query_scalar("SELECT author FROM profile_posts WHERE id=$1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    let access = super::check_profile(state, Some(me), &author, Some((headers, server))).await?;
    store::page(&state.db, &access, &ProfilePostQuery::default(), Some(id))
        .await?
        .posts
        .pop()
        .ok_or_else(not_found)
}

/// Add a post reaction
///
/// Favourites and bookmarks require current read access. A boost also requires
/// unassisted public access to both profiles and the post. Retrying an existing
/// reaction leaves its timestamp, position and notification unchanged.
#[utoipa::path(put, path = "/api/v1/profile-posts/{id}/reactions/{kind}", tag = "Users",
    operation_id = "profile_posts_put_reaction",
    params(("id" = i64, Path, description = "Post id"),
        ("kind" = String, Path, description = "favourite, boost or bookmark"), ProfilePostContext,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Reaction present", body = OkResp),
        (status = 400, description = "Invalid reaction", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Reactions disabled", body = ApiErrorBody),
        (status = 404, description = "Unavailable post", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn put_reaction(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Path((id, kind)): Path<(i64, String)>,
    Query(context): Query<ProfilePostContext>,
) -> Result<Json<OkResp>, ApiError> {
    let notice = notification(&kind)?;
    let held = lookup::unmissed(&state, Some(&me))?;
    lookup::take_for(&state, LookupClass::Profile, Some(&me)).await?;
    let post = lookup::counted(
        held,
        if kind == "boost" {
            public_item(&state, Some(&me), id).await
        } else {
            visible_in(&state, &me, id, &headers, context.server.as_deref()).await
        },
    )?;
    if kind == "boost" {
        let actor = super::check_profile(&state, Some(&me), &me.username, None).await?;
        if actor.author.user().uid != me.uid {
            return Err(not_found());
        }
    }
    let author = &post.author.username;
    let mut tx = db::begin_write(&state.db).await?;
    friends::lock_users(&mut tx, &state.db, &[&me.username, author]).await?;
    if db::friends::either_blocked(&mut tx, &me.username, author).await? {
        return Err(not_found());
    }
    // Account locks serialize with blocks, profile edits and audience changes.
    // Bind the original account numbers and recheck the live post under them.
    let author_uid: i64 = sqlx::query_scalar(
        "SELECT p.author_uid FROM profile_posts p
         JOIN users a ON a.username=p.author AND a.uid=p.author_uid
         JOIN users m ON m.uid=$1 AND m.username=$2
         WHERE p.id=$3 AND p.author=$4
           AND a.suspended_at IS NULL AND a.password_hash <> '!purging'
           AND m.suspended_at IS NULL AND m.password_hash <> '!purging'
           AND (p.audience='public' OR p.audience='profile' OR p.author_uid=m.uid)
           AND ($5<>'boost' OR (p.audience='public' AND EXISTS
                (SELECT 1 FROM profile_post_publications g WHERE g.post_id=p.id)))",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(id)
    .bind(author)
    .bind(&kind)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(not_found)?;
    let mine = social_policy::author_in(&mut tx, &me.username).await?;
    let theirs = social_policy::author_in(&mut tx, author).await?;
    if !mine.profile_posts || !theirs.profile_posts {
        return Err(not_found());
    }
    if kind == "boost"
        && !(mine.post_boosts
            && mine.public_posts
            && mine.guest_posts
            && theirs.post_boosts
            && theirs.public_posts
            && theirs.guest_posts)
    {
        return Err(ApiError::profile_off("Boosts are disabled", "post_boosts"));
    }
    if kind == "favourite" && !(mine.post_favorites && theirs.post_favorites) {
        return Err(ApiError::profile_off(
            "Favourites are disabled",
            "post_favorites",
        ));
    }
    if kind == "bookmark" && !mine.post_bookmarks {
        return Err(ApiError::profile_off(
            "Bookmarks are disabled",
            "post_bookmarks",
        ));
    }
    let at = state.clock.unix();
    let saved = sqlx::query(
        "INSERT INTO profile_post_reactions(post_id,actor,actor_uid,kind,created_at)
         VALUES($1,$2,$3,$4,$5) ON CONFLICT(post_id,kind,actor_uid) DO NOTHING",
    )
    .bind(id)
    .bind(&me.username)
    .bind(me.uid)
    .bind(&kind)
    .bind(at)
    .execute(&mut *tx)
    .await?;
    if saved.rows_affected() == 1
        && let Some(kind) = notice
    {
        notices::record(&mut tx, author_uid, me.uid, kind, Some(id), at).await?;
    }
    tx.commit().await?;
    Ok(ok())
}

/// Remove a post reaction
///
/// Only removes this caller's reaction. Always succeeds for a valid kind, even
/// if the post disappeared or an account no longer permits new reactions.
#[utoipa::path(delete, path = "/api/v1/profile-posts/{id}/reactions/{kind}", tag = "Users",
    operation_id = "profile_posts_delete_reaction",
    params(("id" = i64, Path, description = "Post id"),
        ("kind" = String, Path, description = "favourite, boost or bookmark")),
    responses((status = 200, description = "Reaction absent", body = OkResp),
        (status = 400, description = "Invalid reaction", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn delete_reaction(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path((id, kind)): Path<(i64, String)>,
) -> Result<Json<OkResp>, ApiError> {
    let notice = notification(&kind)?;
    let mut tx = db::begin_write(&state.db).await?;
    let removed = sqlx::query(
        "DELETE FROM profile_post_reactions WHERE post_id=$1 AND kind=$2 AND actor_uid=$3",
    )
    .bind(id)
    .bind(&kind)
    .bind(me.uid)
    .execute(&mut *tx)
    .await?;
    if removed.rows_affected() == 1
        && let Some(kind) = notice
        && let Some(author_uid) =
            sqlx::query_scalar("SELECT author_uid FROM profile_posts WHERE id=$1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?
    {
        notices::remove(&mut tx, author_uid, me.uid, kind, Some(id)).await?;
    }
    tx.commit().await?;
    Ok(ok())
}

/// Read your bookmarks or favourites
///
/// Newest save first. The cursor is the last returned save, independent of
/// original publication time. Every page checks the original post again.
#[utoipa::path(get, path = "/api/v1/me/posts/saved/{kind}", tag = "Users",
    operation_id = "profile_posts_saved",
    params(("kind" = String, Path, description = "bookmark or favourite"), ProfilePostQuery,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Your currently readable posts", body = FollowingPosts),
        (status = 400, description = "Invalid list", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "List disabled", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn saved(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Path(kind): Path<String>,
    Query(query): Query<ProfilePostQuery>,
) -> Result<Json<FollowingPosts>, ApiError> {
    let policy = social_policy::load(&state, Some(&me)).await?;
    let (enabled, key) = match kind.as_str() {
        "bookmark" => (policy.post_bookmarks, "post_bookmarks"),
        "favourite" => (policy.post_favorites, "post_favorites"),
        _ => return Err(ApiError::invalid("Unknown saved posts list", "kind")),
    };
    if !enabled || !policy.profile_posts {
        return Err(ApiError::profile_off("Saved posts are disabled", key));
    }
    lookup::take_for(&state, LookupClass::List, Some(&me)).await?;
    let proof = Proof::headers(&headers, &state.limits);
    let reader = super::caller(Some(&me), &proof, &headers, query.server.as_deref());
    let mut posts = Vec::with_capacity(query.size());
    let mut before = query.before.unwrap_or(i64::MAX);
    let mut last = None;
    let mut next_before = None;
    'scan: loop {
        let rows = sqlx::query(
            "SELECT u.username,u.display_name,u.avatar_kind,u.avatar_color,u.avatar_image,u.reply_preference,
                    p.id,p.body,p.body_sealed,p.audience,p.created_at,p.edited_at,r.id AS saved_id
             FROM profile_post_reactions r
             JOIN profile_posts p ON p.id=r.post_id
             JOIN users u ON u.username=p.author AND u.uid=p.author_uid
             WHERE r.actor_uid=$1 AND r.actor=$2 AND r.kind=$3 AND r.id<$4
               AND u.password_hash <> '!purging' AND u.suspended_at IS NULL
               AND (p.author_uid=r.actor_uid OR p.audience<>'private')
               AND NOT EXISTS (SELECT 1 FROM blocks b
                 WHERE (b.blocker=r.actor AND b.blocked=p.author)
                    OR (b.blocker=p.author AND b.blocked=r.actor))
             ORDER BY r.id DESC LIMIT 100",
        )
        .bind(me.uid)
        .bind(&me.username)
        .bind(&kind)
        .bind(before)
        .fetch_all(&state.db)
        .await?;
        if rows.is_empty() {
            break;
        }
        let names = rows
            .iter()
            .map(|row| row.try_get("username"))
            .collect::<sqlx::Result<Vec<String>>>()?;
        let visible = seen_among(&state, &reader, &names).await?;
        let authors =
            social_policy::authors(&state, &visible.into_keys().collect::<Vec<_>>()).await?;
        let opener = copies::Opener::of_rows(&state.db, &rows, 8).await?;
        for (row, name) in rows.iter().zip(names) {
            before = row.try_get("saved_id")?;
            if !authors.get(&name).is_some_and(|p| p.profile_posts) {
                continue;
            }
            if posts.len() == query.size() {
                next_before = last;
                break 'scan;
            }
            last = Some(before);
            posts.push(store::decode(row, row_user_ref(row)?, &opener)?);
        }
        if rows.len() < 100 {
            break;
        }
    }
    enrich(&state, Some(&me), &mut posts).await?;
    Ok(Json(FollowingPosts { posts, next_before }))
}

/// Require unassisted public visibility for both names, plus the current
/// reader's own profile access. A batch has at most 50 pairs of names.
async fn visible_names(
    state: &AppState,
    viewer: Option<&User>,
    rows: &[sqlx::any::AnyRow],
) -> Result<HashSet<String>, ApiError> {
    let proof = Proof::none();
    let mut caller = Caller {
        user: None,
        proof: &proof,
        server: None,
        badge: None,
    };
    let mut names = Vec::with_capacity(rows.len() * 2);
    for row in rows {
        names.push(row.try_get("username")?);
        names.push(row.try_get("author")?);
    }
    let mut public = seen_among(state, &caller, &names).await?;
    if viewer.is_some() {
        caller.user = viewer;
        let signed = seen_among(state, &caller, &names).await?;
        public.retain(|name, _| signed.contains_key(name));
    }
    let mut policies =
        social_policy::authors(state, &public.into_keys().collect::<Vec<_>>()).await?;
    policies.retain(|_, p| p.profile_posts && p.public_posts && p.guest_posts && p.post_boosts);
    Ok(policies.into_keys().collect())
}

/// Attach one visible booster to each original. A more recent boost from
/// an unavailable profile must not displace a lower, visible one.
async fn bylines(
    state: &AppState,
    viewer: Option<&User>,
    posts: &mut [ProfilePost],
    following: bool,
) -> Result<(), ApiError> {
    let mut pending: HashSet<i64> = posts
        .iter()
        .filter(|post| matches!(post.audience, ProfilePostAudience::Public))
        .map(|post| post.id)
        .collect();
    let mut before = i64::MAX;
    let follower = if following {
        viewer.ok_or_else(not_found)?.uid
    } else {
        0
    };
    while !pending.is_empty() {
        let sql = format!(
            "SELECT u.username,u.display_name,u.avatar_kind,u.avatar_color,u.avatar_image,
                    u.reply_preference,r.id,r.post_id,r.created_at,p.author
             FROM profile_post_reactions r JOIN profile_posts p ON p.id=r.post_id
             JOIN profile_post_publications g ON g.post_id=p.id
             JOIN users u ON u.username=r.actor AND u.uid=r.actor_uid
             WHERE r.kind='boost' AND p.audience='public' AND r.id<$1
               AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
               AND ($2=0 OR EXISTS (SELECT 1 FROM profile_follows f
                    WHERE f.follower_uid=$2 AND f.author_uid=r.actor_uid AND f.author=r.actor))
               AND NOT EXISTS (SELECT 1 FROM blocks b
                    WHERE (b.blocker=r.actor AND b.blocked IN (p.author,$3))
                       OR (b.blocked=r.actor AND b.blocker IN (p.author,$3))
                       OR (b.blocker=p.author AND b.blocked=$3)
                       OR (b.blocked=p.author AND b.blocker=$3))
               AND NOT EXISTS (SELECT 1 FROM profile_post_mutes m
                    WHERE m.viewer_uid=$4 AND m.author_uid IN (r.actor_uid,p.author_uid))
               AND r.post_id IN ({})
             ORDER BY r.id DESC LIMIT 50",
            placeholders(5, pending.len()),
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(before)
            .bind(follower)
            .bind(viewer.map_or("", |u| u.username.as_str()))
            .bind(viewer.map(|u| u.uid));
        for id in &pending {
            query = query.bind(*id);
        }
        let rows = query.fetch_all(&state.db).await?;
        if rows.is_empty() {
            break;
        }
        let visible = visible_names(state, viewer, &rows).await?;
        for row in &rows {
            before = row.try_get("id")?;
            let id: i64 = row.try_get("post_id")?;
            if !pending.contains(&id) {
                continue;
            }
            let author: String = row.try_get("author")?;
            if !visible.contains(&author) {
                pending.remove(&id);
                continue;
            }
            let actor: String = row.try_get("username")?;
            if !visible.contains(&actor) {
                continue;
            }
            pending.remove(&id);
            if let Some(post) = posts.iter_mut().find(|post| post.id == id) {
                post.boosted_by = Some(row_user_ref(row)?);
                post.boosted_at = Some(row.try_get("created_at")?);
            }
        }
        if rows.len() < 50 {
            break;
        }
    }
    Ok(())
}

/// Public candidate selection has already checked the audience and any
/// per-post recommendation or media consent. Never introduce a new post.
pub(super) async fn annotate_boosts(
    state: &AppState,
    viewer: Option<&User>,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    if !posts.is_empty() && social_policy::load(state, viewer).await?.post_boosts {
        bylines(state, viewer, posts, false).await?;
    }
    Ok(())
}

/// Following retains its existing post-id cursor. Booster provenance changes
/// independently of the original's position, so following two boosters or
/// undoing a boost at a page boundary cannot duplicate or skip an original.
pub(super) async fn boosts(
    state: &AppState,
    viewer: &User,
    before: Option<i64>,
    limit: usize,
) -> Result<Vec<ProfilePost>, ApiError> {
    let policy = social_policy::load(state, Some(viewer)).await?;
    if !(policy.profile_posts && policy.social_feed && policy.post_boosts && policy.post_follows) {
        return Ok(vec![]);
    }
    let mut before = before.unwrap_or(i64::MAX);
    let mut result = Vec::with_capacity(limit);
    while result.len() < limit {
        let ids: Vec<i64> = sqlx::query_scalar(
            "SELECT DISTINCT r.post_id FROM profile_post_reactions r
             JOIN profile_follows f ON f.author_uid=r.actor_uid AND f.author=r.actor
             JOIN profile_posts p ON p.id=r.post_id
             JOIN profile_post_publications g ON g.post_id=p.id
             WHERE f.follower_uid=$1 AND f.follower=$2 AND r.kind='boost'
               AND p.audience='public' AND r.post_id<$3
               AND NOT EXISTS (SELECT 1 FROM profile_post_mutes m
                   WHERE m.viewer_uid=$1 AND m.author_uid IN (r.actor_uid,p.author_uid))
             ORDER BY r.post_id DESC LIMIT $4",
        )
        .bind(viewer.uid)
        .bind(&viewer.username)
        .bind(before)
        .bind((limit - result.len()) as i64)
        .fetch_all(&state.db)
        .await?;
        if ids.is_empty() {
            break;
        }
        let mut batch = Vec::with_capacity(ids.len());
        for id in ids {
            before = id;
            if let Some(post) = allowed(public_item(state, Some(viewer), id).await)? {
                batch.push(post);
            }
        }
        bylines(state, Some(viewer), &mut batch, true).await?;
        result.extend(batch.into_iter().filter(|post| post.boosted_by.is_some()));
    }
    Ok(result)
}
