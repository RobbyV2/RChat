//! Public discovery and opt-in ranking. Following has its own chronological endpoint.
use serde::Deserialize;
use utoipa::ToSchema;

/// Timeline to read. Local and Media are chronological. For You needs account consent.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FeedKind {
    #[default]
    Local,
    ForYou,
    Media,
}

mod home_mixer;

use super::{
    ApiError, ApiErrorBody, MaybeAuthed,
    access::not_found,
    disappearing::history,
    lookup::{self, LookupClass},
    placeholders,
    profile_posts::{self, FollowingPosts, ProfilePost},
    social_policy,
};
use crate::{db::User, state::AppState};
use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use std::collections::HashSet;
use utoipa::IntoParams;

pub(crate) fn routes() -> Router<AppState> {
    Router::new().route("/feed", history(get(social_feed)))
}

#[derive(Deserialize, IntoParams)]
pub(crate) struct FeedQuery {
    /// Defaults to the local chronological timeline.
    kind: Option<FeedKind>,
    /// Exclusive post id from the previous response's next_before.
    before: Option<i64>,
    /// Entries per page, clamped to 1 through 50. Defaults to 20.
    limit: Option<i64>,
}

/// Read the public post timeline
///
/// Local and media pages follow publication order. For You ranks each page
/// of opted-in public posts using the signed-in reader's follows. Always use
/// next_before for paging, even when the first item has the oldest id.
#[utoipa::path(get, path = "/api/v1/feed", tag = "Users",
    operation_id = "social_feed", params(FeedQuery),
    responses((status = 200, description = "Eligible profile updates", body = FollowingPosts),
        (status = 400, description = "Invalid feed cursor", body = ApiErrorBody),
        (status = 401, description = "Guest reading is unavailable", body = ApiErrorBody),
        (status = 404, description = "Timeline unavailable for this reader", body = ApiErrorBody),
        (status = 429, description = "Too many timeline requests", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn social_feed(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Query(query): Query<FeedQuery>,
) -> Result<Json<FollowingPosts>, ApiError> {
    if query.before.is_some_and(|n| n <= 0) {
        return Err(ApiError::invalid("Invalid post cursor", "before"));
    }
    let kind = query.kind.unwrap_or_default();
    let reader = viewer.as_ref();
    lookup::take_for(&state, LookupClass::List, reader).await?;
    let size = query.limit.unwrap_or(20).clamp(1, 50);
    let mut posts = profile_posts::candidates(&state, reader, query.before, size + 1, kind).await?;
    // Cut the chronological window BEFORE reordering. A newly published post
    // or change of interests must never move a result across this boundary.
    let next_before = if posts.len() > size as usize {
        posts.truncate(size as usize);
        posts.last().map(|p| p.id)
    } else {
        None
    };
    if kind == FeedKind::ForYou {
        let me = reader.ok_or_else(not_found)?;
        posts = ranked(&state, me, posts).await?;
    }
    Ok(Json(FollowingPosts { posts, next_before }))
}

// Bound this read to the current page. In particular a large following list
// must not be fetched, truncated or sent to another service.
async fn followed(
    state: &AppState,
    me: &User,
    posts: &[ProfilePost],
) -> Result<HashSet<String>, ApiError> {
    let sql = format!(
        "SELECT f.author FROM profile_follows f
         JOIN users a ON a.uid=f.author_uid AND a.username=f.author
         WHERE f.follower_uid=$1 AND f.follower=$2 AND f.author IN ({})",
        placeholders(3, posts.len())
    );
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(me.uid)
        .bind(&me.username);
    for post in posts {
        query = query.bind(&post.author.username);
    }
    Ok(query.fetch_all(&state.db).await?.into_iter().collect())
}

async fn ranked(
    state: &AppState,
    me: &User,
    mut posts: Vec<ProfilePost>,
) -> Result<Vec<ProfilePost>, ApiError> {
    let policy = social_policy::load(state, Some(me)).await?;
    if !(policy.social_feed && policy.social_ranking && policy.recommendations) {
        return Err(not_found());
    }
    if posts.is_empty() {
        return Ok(posts);
    }
    let following = if policy.post_follows {
        followed(state, me, &posts).await?
    } else {
        HashSet::new()
    };
    let topics = if policy.post_follows && policy.post_tags {
        profile_posts::tags::subscriptions(&state.db, Some(me)).await?
    } else {
        Default::default()
    };
    let now = state.clock.unix();
    let candidates = posts
        .iter_mut()
        .map(|post| {
            let friend = following.contains(&post.author.username);
            let topic = post.tags.iter().any(|tag| topics.contains(tag));
            let stats = &post.stats;
            post.recommendation = Some(
                if friend {
                    "You follow this author"
                } else if topic {
                    "A topic you follow"
                } else if stats.boosts > 0 || stats.replies > 0 || stats.favourites > 0 {
                    "Recent activity on a public post"
                } else {
                    "Discover a public post"
                }
                .into(),
            );
            home_mixer::Candidate {
                author: &post.author.username,
                age_seconds: now.saturating_sub(post.created_at),
                following: friend,
                topic,
                replies: stats.replies,
                favourites: stats.favourites,
                boosts: stats.boosts,
                reacted: stats.favourited || stats.boosted,
            }
        })
        .collect::<Vec<_>>();
    let order = home_mixer::order(&candidates);
    let mut slots: Vec<_> = posts.into_iter().map(Some).collect();
    Ok(order
        .into_iter()
        .map(|i| slots[i].take().expect("each candidate ranked once"))
        .collect())
}
