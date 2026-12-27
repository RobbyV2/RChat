//! Build the visible presentation without changing the stored content.
//! Suppressing a poll or an image by policy must never discard it on edit.
use super::{
    ApiError, AppState, ProfilePost, ProfilePostAudience, User, media, not_found, notices, polls,
    publications, reactions, replies, tags,
};
use crate::api::social_policy;

pub(super) async fn enrich(
    state: &AppState,
    viewer: Option<&User>,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    if posts.is_empty() {
        return Ok(());
    }
    let policy = social_policy::load(state, viewer).await?;
    if !policy.profile_posts {
        return Err(not_found());
    }
    let uid = viewer.map(|u| u.uid);
    if let Some(me) = viewer {
        publications::own_grants(state, me, posts).await?;
    }
    if policy.post_media {
        media::fill(state, posts).await?;
    }
    if policy.post_polls {
        polls::fill(state, uid, posts).await?;
    }
    if policy.post_replies {
        replies::fill(state, viewer, posts).await?;
    }
    reactions::fill(&state.db, uid, posts).await?;
    let names = posts
        .iter()
        .map(|p| p.author.username.clone())
        .collect::<Vec<_>>();
    let policies = social_policy::authors(state, &names).await?;
    for post in posts.iter_mut() {
        let name = &post.author.username;
        let author = policies.get(name).ok_or_else(not_found)?;
        if !author.profile_posts
            || (viewer.is_none() && !(author.public_posts && author.guest_posts))
        {
            return Err(not_found());
        }
        media::strip(post, &policy);
        media::strip(post, author);
        if !policy.post_polls || !author.post_polls {
            post.poll = None;
        }
        if !policy.post_replies || !author.post_replies {
            post.stats.replies = 0;
            post.reply_to = None;
            post.thread_root = None;
            post.parent_unavailable = false;
        }
        if !policy.post_boosts || !author.post_boosts {
            post.stats.boosts = 0;
            post.boosted_by = None;
            post.boosted_at = None;
        }
        if !policy.post_favorites || !author.post_favorites {
            post.stats.favourites = 0
        }
        if policy.post_tags && author.post_tags {
            let refs = tags::extract(&post.body);
            post.tags = refs.tags;
            post.mentions = refs.mentions;
        }
    }
    Ok(())
}

pub(super) async fn mentions(
    conn: &mut sqlx::AnyConnection,
    me: &User,
    post: &ProfilePost,
    prior: Option<(&str, ProfilePostAudience)>,
    at: i64,
) -> Result<(), ApiError> {
    let previous = prior
        .filter(|(_, audience)| *audience != ProfilePostAudience::Private)
        .map(|(body, _)| body);
    for uid in tags::update(conn, me, post, previous).await? {
        notices::record(conn, uid, me.uid, notices::Kind::Mention, Some(post.id), at).await?;
    }
    Ok(())
}
