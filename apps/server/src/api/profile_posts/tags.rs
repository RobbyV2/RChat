//! Hashtags are derived from the readable body. Never store a second copy or
//! plaintext terms from a sealed post. The only tag rows belong to subscribers.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use axum::Json;
use axum::extract::{Path, Query, State};
use regex::Regex;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use unicode_normalization::UnicodeNormalization;
use utoipa::{IntoParams, ToSchema};

use super::publications::searchable;
use super::{FollowingPosts, ProfilePost, ProfilePostAudience, notices};
use crate::api::access::not_found;
use crate::api::{
    ApiError, ApiErrorBody, Authed, MaybeAuthed, OkResp, check_len, decode_cursor, encode_cursor,
    ok, placeholders, require_guest_ok, search_limits, social_policy, unauthorized,
};
use crate::db::{self, Db, User};
use crate::state::AppState;

const FOLLOW_MAX: usize = 200;
const REFERENCES_MAX: usize = 20;
const TAG_MAX: usize = 64;
const WINDOW: i64 = 100;

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    // An explicit opening boundary keeps URL fragments, mail and remote
    // addresses out. Braces disambiguate local names containing spaces.
    Regex::new(r#"(?:^|[\s(\[{"'\p{Pi}])(#(?:[\p{L}\p{N}\p{M}_]+)|@(?:[\p{L}\p{N}\p{M}_]+(?:[.-][\p{L}\p{N}\p{M}_]+)*|\{[^{}@\r\n]+\}))"#).unwrap()
});
static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{N}_][\p{L}\p{N}\p{M}_]*$").unwrap());
static SEARCH_TERM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@\{[^{}@\r\n]+\}|\S+").unwrap());

fn local_name(raw: &str) -> Option<String> {
    let name = match raw.strip_prefix('{') {
        Some(value) => value.strip_suffix('}')?,
        None => raw,
    }
    .to_lowercase();
    (crate::api::names::could_be_username(&name)
        && name.trim() == name
        && !name.chars().any(crate::api::names::hidden_char))
    .then_some(name)
}

fn tag_name(raw: &str) -> Option<String> {
    let name: String = raw.to_lowercase().nfc().collect();
    (name.chars().count() <= TAG_MAX
        && TAG.is_match(&name)
        && name.chars().any(char::is_alphanumeric)
        && !name.chars().any(crate::api::names::hidden_char))
    .then_some(name)
}

fn checked_tag(raw: &str) -> Result<String, ApiError> {
    tag_name(raw.strip_prefix('#').unwrap_or(raw))
        .ok_or_else(|| ApiError::invalid("Enter a hashtag of up to 64 characters", "tag"))
}

#[derive(Default)]
pub(super) struct References {
    pub tags: Vec<String>,
    pub mentions: Vec<String>,
}

/// Return spellings only. The response to a post must be identical whether or
/// not an account named in the text exists, is hidden or blocks the author.
pub(super) fn extract(body: &str) -> References {
    let mut found = References::default();
    if !body.contains(['#', '@']) {
        return found;
    }
    let text = rchat_content::mentions::mask_code(body);
    for capture in TOKEN.captures_iter(&text) {
        let token = capture.get(1).unwrap();
        if text[token.end()..].starts_with('@') {
            continue;
        }
        let raw = &token.as_str()[1..];
        let (tokens, key) = if token.as_str().starts_with('#') {
            let Some(tag) = tag_name(raw) else { continue };
            (&mut found.tags, tag)
        } else {
            let Some(name) = local_name(raw) else {
                continue;
            };
            (&mut found.mentions, name)
        };
        if tokens.len() < REFERENCES_MAX && !tokens.contains(&key) {
            tokens.push(key);
        }
    }
    found
}

/// Called under the author's write lock. Remove withdrawn notifications by
/// their original immutable recipient ids, including after a recipient rename.
/// Only the newly added names can trigger another alert.
pub(super) async fn update(
    conn: &mut AnyConnection,
    me: &User,
    post: &ProfilePost,
    previous_body: Option<&str>,
) -> Result<Vec<i64>, ApiError> {
    let mut names = extract(&post.body).mentions;
    if matches!(post.audience, ProfilePostAudience::Private) {
        names.clear();
    } else if !names.is_empty() {
        let policy = social_policy::author_in(conn, &me.username).await?;
        // The recipient's notification preference is checked by notices::record.
        if !policy.profile_posts || !policy.post_tags {
            names.clear();
        }
    }
    if let Some(old) = previous_body {
        let existing = sqlx::query(
            "SELECT recipient_uid,recipient FROM profile_post_notices
             WHERE post_id=$1 AND actor_uid=$2 AND kind='mention'",
        )
        .bind(post.id)
        .bind(me.uid)
        .fetch_all(&mut *conn)
        .await?;
        for row in existing {
            if !names.contains(&row.try_get::<String, _>("recipient")?) {
                notices::remove(
                    conn,
                    row.try_get("recipient_uid")?,
                    me.uid,
                    notices::Kind::Mention,
                    Some(post.id),
                )
                .await?;
            }
        }
        let previous = extract(old).mentions;
        names.retain(|name| !previous.contains(name));
    }
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT u.uid FROM users u WHERE u.uid<>$1 AND u.password_hash<>'!purging'
         AND u.suspended_at IS NULL AND u.username IN ({})
         AND NOT EXISTS (SELECT 1 FROM blocks b
             WHERE (b.blocker=$2 AND b.blocked=u.username)
                OR (b.blocker=u.username AND b.blocked=$2))
         ORDER BY u.uid",
        placeholders(3, names.len()),
    );
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(me.uid)
        .bind(&me.username);
    for name in names {
        query = query.bind(name);
    }
    Ok(query.fetch_all(conn).await?)
}

pub(in crate::api) async fn subscriptions(
    db: &Db,
    viewer: Option<&User>,
) -> Result<BTreeSet<String>, ApiError> {
    let Some(me) = viewer else {
        return Ok(BTreeSet::new());
    };
    Ok(sqlx::query_scalar(
        "SELECT tag FROM profile_tag_follows WHERE follower_uid=$1 AND follower=$2 LIMIT $3",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(FOLLOW_MAX as i64)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect())
}

pub(super) async fn set_follow(
    conn: &mut AnyConnection,
    me: &User,
    tag: &str,
    on: bool,
) -> Result<(), ApiError> {
    let name = checked_tag(tag)?;
    if !on {
        sqlx::query("DELETE FROM profile_tag_follows WHERE follower_uid=$1 AND tag=$2")
            .bind(me.uid)
            .bind(name)
            .execute(conn)
            .await?;
        return Ok(());
    }
    // Serialize cap checks and additions even for concurrent requests.
    let locked = sqlx::query(
        "UPDATE users SET username=username WHERE uid=$1 AND username=$2
         AND suspended_at IS NULL AND password_hash<>'!purging'",
    )
    .bind(me.uid)
    .bind(&me.username)
    .execute(&mut *conn)
    .await?;
    if locked.rows_affected() != 1 {
        return Err(not_found());
    }
    let policy = social_policy::author_in(conn, &me.username).await?;
    if !(policy.profile_posts
        && policy.post_follows
        && policy.post_tags
        && policy.post_search
        && policy.social_feed)
    {
        return Err(ApiError::profile_off(
            "Following hashtags is unavailable here.",
            "post_tags",
        ));
    }
    let other: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM profile_tag_follows WHERE follower_uid=$1 AND tag<>$2",
    )
    .bind(me.uid)
    .bind(&name)
    .fetch_one(&mut *conn)
    .await?;
    if other >= FOLLOW_MAX as i64 {
        return Err(ApiError::invalid(
            "You can follow up to 200 hashtags",
            "tag",
        ));
    }
    sqlx::query(
        "INSERT INTO profile_tag_follows(follower,follower_uid,tag) VALUES($1,$2,$3)
         ON CONFLICT(follower_uid,tag) DO NOTHING",
    )
    .bind(&me.username)
    .bind(me.uid)
    .bind(name)
    .execute(conn)
    .await?;
    Ok(())
}

/// Follow a hashtag
///
/// Saves a private subscription without checking whether any posts use this tag.
/// A subscription grants no reading permission.
#[utoipa::path(put, path = "/api/v1/me/following/tags/{tag}", tag = "Users",
    operation_id = "profile_posts_follow_tag",
    params(("tag" = String, Path, description = "Hashtag without its leading #")),
    responses((status = 200, description = "Following", body = OkResp),
        (status = 400, description = "Invalid hashtag or too many subscriptions", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Following hashtags disabled", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn follow_tag(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(tag): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    set_follow(&mut tx, &me, &tag, true).await?;
    tx.commit().await?;
    Ok(ok())
}

/// Unfollow a hashtag
///
/// Remains available when posting, following or reading has been disabled.
#[utoipa::path(delete, path = "/api/v1/me/following/tags/{tag}", tag = "Users",
    operation_id = "profile_posts_unfollow_tag",
    params(("tag" = String, Path, description = "Hashtag without its leading #")),
    responses((status = 200, description = "No longer following", body = OkResp),
        (status = 400, description = "Invalid hashtag", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn unfollow_tag(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(tag): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    set_follow(&mut *state.db.acquire().await?, &me, &tag, false).await?;
    Ok(ok())
}

#[derive(Default, Deserialize, IntoParams)]
pub struct ProfilePostSearchQuery {
    /// Match all words in text or byline, exact #hashtags and local @mentions.
    q: Option<String>,
    /// Require this exact hashtag, without the leading #.
    tag: Option<String>,
    /// Limit results to posts with a hashtag you follow. Requires sign-in.
    followed: Option<bool>,
    /// Continue at older posts using the preceding response's next_before.
    before: Option<i64>,
    /// Number of results from 1 through 50. Defaults to 20.
    limit: Option<i64>,
}

#[derive(Default, Deserialize, IntoParams)]
pub struct ProfileTagsQuery {
    /// Prefix to match, with or without the leading #.
    q: Option<String>,
    /// List your subscriptions instead of recent public hashtags.
    followed: Option<bool>,
    /// Opaque continuation returned by the previous page.
    before: Option<String>,
    /// Number of hashtags from 1 through 50. Defaults to 20.
    limit: Option<i64>,
}

/// A topic appearing in eligible profile posts.
#[derive(Serialize, ToSchema)]
pub struct ProfileTag {
    /// Lowercase, without the leading #.
    name: String,
    /// The caller's own subscription. Always false for visitors.
    following: bool,
}

/// A page of visible or followed profile topics.
#[derive(Serialize, ToSchema)]
pub struct ProfileTags {
    /// Unique hashtags in name order, filtered before pagination.
    tags: Vec<ProfileTag>,
    /// Opaque continuation or null on the last page.
    next_before: Option<String>,
}

fn folded(text: &str) -> String {
    caseless::default_case_fold_str(text).nfc().collect()
}

enum Term {
    Text(String),
    Tag(String),
    Mention(String),
}

impl ProfilePostSearchQuery {
    fn terms(&self) -> Result<Vec<Term>, ApiError> {
        let q = self.q.as_deref().unwrap_or_default().trim();
        check_len(q, 200, "q")?;
        let mut terms = Vec::new();
        for term in SEARCH_TERM.find_iter(q) {
            let part = term.as_str();
            terms.push(if part.starts_with('#') {
                Term::Tag(checked_tag(part)?)
            } else if let Some(name) = part.strip_prefix('@') {
                Term::Mention(
                    local_name(name)
                        .ok_or_else(|| ApiError::invalid("Enter a local username", "q"))?,
                )
            } else {
                Term::Text(folded(part))
            });
        }
        if let Some(tag) = &self.tag {
            terms.push(Term::Tag(checked_tag(tag)?));
        }
        if terms.is_empty() && self.followed != Some(true) {
            return Err(ApiError::invalid("Enter search text or a hashtag", "q"));
        }
        Ok(terms)
    }
}

fn matches(post: &ProfilePost, terms: &[Term], follows: Option<&BTreeSet<String>>) -> bool {
    if let Some(names) = follows
        && !post.tags.iter().any(|tag| names.contains(tag))
    {
        return false;
    }
    // Enrichment omits both lists when either account disables topics. Never
    // reconstruct them from the raw body while matching a tag or a mention.
    let mut text = None;
    terms.iter().all(|term| match term {
        Term::Tag(name) => post.tags.contains(name),
        Term::Mention(name) => post.mentions.contains(name),
        Term::Text(word) => text
            .get_or_insert_with(|| {
                folded(&format!(
                    "{} {} {}",
                    post.author.username, post.author.display_name, post.body
                ))
            })
            .contains(word),
    })
}

async fn access(
    state: &AppState,
    viewer: Option<&User>,
    tags: bool,
    following: bool,
) -> Result<search_limits::Admitted, ApiError> {
    require_guest_ok(&state.db, viewer).await?;
    if following && viewer.is_none() {
        return Err(unauthorized());
    }
    let policy = social_policy::load(state, viewer).await?;
    if !policy.profile_posts
        || !policy.social_feed
        || !policy.post_search
        || (viewer.is_none() && !(policy.guest_posts && policy.public_posts))
    {
        return Err(ApiError::profile_off(
            "Post search is unavailable here.",
            "post_search",
        ));
    }
    if (tags && !policy.post_tags) || (following && !policy.post_follows) {
        return Err(ApiError::profile_off(
            "Hashtag discovery is unavailable here.",
            "post_tags",
        ));
    }
    search_limits::admit(state, viewer).await
}

/// Search public profile posts
///
/// Checks public visibility, blocks and author choices before matching.
/// One request examines up to 99 eligible posts. A sparse page can be empty
/// and still have a next_before pointing to older posts.
#[utoipa::path(get, path = "/api/v1/profile-posts/search", tag = "Users",
    operation_id = "profile_posts_search", params(ProfilePostSearchQuery),
    responses((status = 200, description = "Matching posts, newest first", body = FollowingPosts),
        (status = 400, description = "Invalid search", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Search disabled", body = ApiErrorBody),
        (status = 429, description = "Too many searches", body = ApiErrorBody),
        (status = 503, description = "Search is busy", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn search(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Query(query): Query<ProfilePostSearchQuery>,
) -> Result<Json<FollowingPosts>, ApiError> {
    let terms = query.terms()?;
    let following = query.followed == Some(true);
    let tags = following || terms.iter().any(|term| !matches!(term, Term::Text(_)));
    let viewer = viewer.as_ref();
    let _admitted = access(&state, viewer, tags, following).await?;
    let follows = if following {
        Some(subscriptions(&state.db, viewer).await?)
    } else {
        None
    };
    let size = query.limit.unwrap_or(20).clamp(1, 50) as usize;
    let mut posts: Vec<ProfilePost> = Vec::new();
    let mut next_before = None;
    if !follows.as_ref().is_some_and(BTreeSet::is_empty) {
        let mut batch = searchable(&state, viewer, query.before, WINDOW).await?;
        if batch.len() == WINDOW as usize {
            batch.pop();
            next_before = batch.last().map(|post| post.id);
        }
        for post in batch {
            if matches(&post, &terms, follows.as_ref()) {
                if posts.len() == size {
                    next_before = posts.last().map(|post| post.id);
                    break;
                }
                posts.push(post);
            }
        }
    }
    Ok(Json(FollowingPosts { posts, next_before }))
}

fn tag_page(
    query: &ProfileTagsQuery,
    names: &BTreeSet<String>,
    follows: &BTreeSet<String>,
) -> Result<ProfileTags, ApiError> {
    let kind = if query.followed == Some(true) {
        "own-tags"
    } else {
        "tags"
    };
    let after = match query.before.as_deref() {
        None | Some("") => String::new(),
        Some(cursor) => {
            let parts = decode_cursor(cursor, 2)?;
            if parts[0] != kind || tag_name(&parts[1]).as_ref() != Some(&parts[1]) {
                return Err(ApiError::invalid("Invalid continuation", "before"));
            }
            parts[1].clone()
        }
    };
    let q = query.q.as_deref().unwrap_or_default().trim();
    let prefix = if q.is_empty() {
        String::new()
    } else {
        checked_tag(q)?
    };
    let size = query.limit.unwrap_or(20).clamp(1, 50) as usize;
    let mut tags: Vec<_> = names
        .iter()
        .filter(|name| **name > after && name.starts_with(&prefix))
        .take(size + 1)
        .map(|name| ProfileTag {
            name: name.clone(),
            following: follows.contains(name),
        })
        .collect();
    let next_before = (tags.len() > size).then(|| encode_cursor(&[kind, &tags[size - 1].name]));
    tags.truncate(size);
    Ok(ProfileTags { tags, next_before })
}

/// Browse hashtags
///
/// Discover hashtags on the latest 100 searchable public posts. Posts behind
/// content warnings never contribute suggestions. A signed-in account can list
/// its own subscriptions even when following has been disabled.
#[utoipa::path(get, path = "/api/v1/profile-posts/tags", tag = "Users",
    operation_id = "profile_posts_tags", params(ProfileTagsQuery),
    responses((status = 200, description = "Hashtags", body = ProfileTags),
        (status = 400, description = "Invalid prefix or continuation", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Hashtags disabled", body = ApiErrorBody),
        (status = 429, description = "Too many searches", body = ApiErrorBody),
        (status = 503, description = "Search is busy", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn tags(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Query(query): Query<ProfileTagsQuery>,
) -> Result<Json<ProfileTags>, ApiError> {
    let viewer = viewer.as_ref();
    if query.followed == Some(true) {
        let me = viewer.ok_or_else(unauthorized)?;
        let follows = subscriptions(&state.db, Some(me)).await?;
        return Ok(Json(tag_page(&query, &follows, &follows)?));
    }
    let _admitted = access(&state, viewer, true, false).await?;
    let names = searchable(&state, viewer, None, WINDOW)
        .await?
        .into_iter()
        .filter(|post| !post.sensitive && post.content_warning.is_none())
        .flat_map(|post| post.tags)
        .collect();
    let follows = subscriptions(&state.db, viewer).await?;
    Ok(Json(tag_page(&query, &names, &follows)?))
}
