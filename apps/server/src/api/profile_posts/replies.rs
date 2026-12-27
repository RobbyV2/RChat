//! Replies are independent posts. Only the edge is stored here. A missing
//! parent leaves a null edge, never a retained byline or a copy of the body.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::{ProfilePost, ProfilePostAudience, enrich, notices, store, visible_summary};
use crate::api::access::{Caller, Proof, not_found, seen_among};
use crate::api::lookup::{self, LookupClass};
use crate::api::{
    ApiError, ApiErrorBody, MaybeAuthed, placeholders, require_guest_ok, row_user_ref,
    social_policy,
};
use crate::crypt::copies;
use crate::db::User;
use crate::state::AppState;

pub(super) struct Parent {
    id: i64,
    author: String,
}

fn check_audience(parent: &str, reply: ProfilePostAudience) -> Result<(), ApiError> {
    use ProfilePostAudience::*;
    match (parent, reply) {
        ("public", _) | ("profile", Profile | Private) | ("private", Private) => Ok(()),
        _ => Err(ApiError::invalid(
            "Choose an audience no wider than the original post.",
            "audience",
        )),
    }
}

pub(super) async fn validate(
    state: &AppState,
    me: &User,
    reply_to: Option<i64>,
    audience: ProfilePostAudience,
) -> Result<Option<Parent>, ApiError> {
    let Some(id) = reply_to else { return Ok(None) };
    let policy = social_policy::load(state, Some(me)).await?;
    if !policy.profile_posts || !policy.post_replies {
        return Err(ApiError::profile_off(
            "Replies are disabled.",
            "post_replies",
        ));
    }
    let held = lookup::unmissed(state, Some(me))?;
    lookup::take_for(state, LookupClass::Profile, Some(me)).await?;
    let parent = lookup::counted(held, visible_summary(state, Some(me), id).await)?;
    let author = parent.author.username;
    let policy = social_policy::author(state, &author).await?;
    if !policy.profile_posts || !policy.post_replies {
        return Err(not_found());
    }
    check_audience(parent.audience.stored(), audience)?;
    Ok(Some(Parent { id, author }))
}

// The post writer already holds the actor's account lock. Serialize against
// concurrent changes of the parent and check both directions of a block here,
// after any slow attachment processing and before publishing the edge.
async fn live_parent(
    conn: &mut AnyConnection,
    me: &User,
    parent: &Parent,
    audience: ProfilePostAudience,
) -> Result<i64, ApiError> {
    let policy = social_policy::author_in(conn, &me.username).await?;
    if !policy.profile_posts || !policy.post_replies {
        return Err(ApiError::profile_off(
            "Replies are disabled.",
            "post_replies",
        ));
    }
    let (uid, current): (i64, String) = sqlx::query_as(
        "UPDATE profile_posts SET audience=audience
         WHERE id=$1 AND author=$2 AND (author_uid=$3 OR audience <> 'private')
         AND EXISTS (SELECT 1 FROM users u WHERE u.uid=profile_posts.author_uid
             AND u.username=$2 AND u.suspended_at IS NULL AND u.password_hash <> '!purging')
         AND NOT EXISTS (SELECT 1 FROM blocks
             WHERE (blocker=$4 AND blocked=$2) OR (blocker=$2 AND blocked=$4))
         RETURNING author_uid,audience",
    )
    .bind(parent.id)
    .bind(&parent.author)
    .bind(me.uid)
    .bind(&me.username)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    let policy = social_policy::author_in(conn, &parent.author).await?;
    if !policy.profile_posts || !policy.post_replies {
        return Err(not_found());
    }
    check_audience(&current, audience)?;
    Ok(uid)
}

pub(super) async fn attach(
    conn: &mut AnyConnection,
    me: &User,
    post: &mut ProfilePost,
    parent: Option<Parent>,
) -> Result<(), ApiError> {
    let Some(parent) = parent else { return Ok(()) };
    let recipient = live_parent(conn, me, &parent, post.audience).await?;
    sqlx::query("INSERT INTO profile_post_replies(post_id,parent_id) VALUES($1,$2)")
        .bind(post.id)
        .bind(parent.id)
        .execute(&mut *conn)
        .await?;
    post.reply_to = Some(parent.id);
    if !matches!(post.audience, ProfilePostAudience::Private) {
        notices::record(
            conn,
            recipient,
            me.uid,
            notices::Kind::Reply,
            Some(post.id),
            post.created_at,
        )
        .await?;
    }
    Ok(())
}

/// A restriction or deletion must never prevent the author from narrowing
/// their own reply. Expanding its readership requires a live parent.
pub(super) async fn check_edit(
    conn: &mut AnyConnection,
    me: &User,
    id: i64,
    audience: ProfilePostAudience,
) -> Result<(), ApiError> {
    let Some(row) = sqlx::query(
        "SELECT c.audience,r.parent_id,p.author
         FROM profile_post_replies r JOIN profile_posts c ON c.id=r.post_id
         LEFT JOIN profile_posts p ON p.id=r.parent_id
         WHERE r.post_id=$1 AND c.author_uid=$2",
    )
    .bind(id)
    .bind(me.uid)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(());
    };
    if check_audience(&row.try_get::<String, _>("audience")?, audience).is_ok() {
        return Ok(());
    }
    let parent = Parent {
        id: row
            .try_get::<Option<i64>, _>("parent_id")?
            .ok_or_else(not_found)?,
        author: row
            .try_get::<Option<String>, _>("author")?
            .ok_or_else(not_found)?,
    };
    live_parent(conn, me, &parent, audience).await?;
    Ok(())
}

async fn enabled(state: &AppState, viewer: Option<&User>) -> Result<bool, ApiError> {
    let policy = social_policy::load(state, viewer).await?;
    Ok(policy.profile_posts && policy.post_replies && (viewer.is_some() || policy.guest_posts))
}

// A single profile can have many replies in a page. Resolve each distinct
// account once, respecting the same 100-name bound as the Following feed.
async fn participants(
    state: &AppState,
    viewer: Option<&User>,
    names: HashSet<String>,
) -> Result<HashSet<String>, ApiError> {
    let proof = Proof::none();
    let caller = Caller {
        user: viewer,
        proof: &proof,
        server: None,
        badge: None,
    };
    let mut active = HashSet::new();
    let names: Vec<_> = names.into_iter().collect();
    for batch in names.chunks(100) {
        let seen = seen_among(state, &caller, batch).await?;
        for (name, policy) in social_policy::authors(state, batch).await? {
            if seen.contains_key(&name)
                && policy.profile_posts
                && policy.post_replies
                && (viewer.is_some() || (policy.public_posts && policy.guest_posts))
            {
                active.insert(name);
            }
        }
    }
    Ok(active)
}

const MAX_ANCESTORS: usize = 50;

#[derive(Default)]
struct Links {
    // An absent entry is a root. A null entry is an unavailable parent.
    parents: HashMap<i64, Option<i64>>,
    counts: HashMap<i64, i64>,
    participants: HashSet<String>,
}

impl Links {
    fn ancestors(&self, mut id: i64) -> impl Iterator<Item = i64> + '_ {
        std::iter::from_fn(move || {
            id = self.parents.get(&id).copied().flatten()?;
            Some(id)
        })
        .take(MAX_ANCESTORS)
    }
}

// Fetch edges for the whole page, grouping direct replies by author. Read
// one extra edge so a bounded chain cannot label a middle post as its root.
// Blocks between participants sever the edge even for a third-party reader.
async fn links(state: &AppState, viewer: Option<&User>, ids: &[i64]) -> Result<Links, ApiError> {
    let ids_sql = placeholders(2, ids.len());
    let sql = format!(
        "WITH RECURSIVE viewer AS (SELECT uid,username FROM users WHERE uid=$1),
         chain(post_id,parent_id,depth) AS (
             SELECT post_id,parent_id,1 FROM profile_post_replies WHERE post_id IN ({ids_sql})
             UNION ALL
             SELECT r.post_id,r.parent_id,c.depth+1 FROM profile_post_replies r
             JOIN chain c ON c.parent_id=r.post_id WHERE c.depth<={MAX_ANCESTORS}
         ), edges(post_id,other_id,kind) AS (
             SELECT DISTINCT post_id,parent_id,'parent' FROM chain
             UNION ALL
             SELECT parent_id,post_id,'child' FROM profile_post_replies
             WHERE parent_id IN ({ids_sql})
         )
         SELECT e.post_id,s.author AS owner,e.kind,
                CASE WHEN e.kind='parent' THEN p.id END AS parent_id,
                p.author,COUNT(*) AS total
         FROM edges e JOIN profile_posts s ON s.id=e.post_id
         LEFT JOIN viewer v ON 1=1
         LEFT JOIN profile_posts p ON p.id=e.other_id
           AND (p.author_uid=v.uid OR p.audience='public' OR (p.audience='profile' AND v.uid IS NOT NULL))
           AND NOT EXISTS(SELECT 1 FROM blocks b
               WHERE (b.blocker=p.author AND b.blocked IN (s.author,v.username))
                  OR (b.blocked=p.author AND b.blocker IN (s.author,v.username)))
         GROUP BY e.post_id,s.author,e.kind,CASE WHEN e.kind='parent' THEN p.id END,p.author"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer.map(|u| u.uid));
    for id in ids {
        query = query.bind(*id);
    }
    let rows = query.fetch_all(&state.db).await?;
    let mut names = HashSet::new();
    for row in &rows {
        names.insert(row.try_get::<String, _>("owner")?);
        names.extend(row.try_get::<Option<String>, _>("author")?);
    }
    let active = participants(state, viewer, names).await?;
    let mut links = Links::default();
    for row in rows {
        let id = row.try_get("post_id")?;
        let visible = active.contains(&row.try_get::<String, _>("owner")?)
            && row
                .try_get::<Option<String>, _>("author")?
                .is_some_and(|a| active.contains(&a));
        if row.try_get::<String, _>("kind")? == "parent" {
            let parent = if visible {
                row.try_get("parent_id")?
            } else {
                None
            };
            links.parents.insert(id, parent);
        } else if visible {
            *links.counts.entry(id).or_default() += row.try_get::<i64, _>("total")?;
        }
    }
    links.participants = active;
    Ok(links)
}

pub(super) async fn fill(
    state: &AppState,
    viewer: Option<&User>,
    posts: &mut [ProfilePost],
) -> Result<(), ApiError> {
    if posts.is_empty() {
        return Ok(());
    }
    let links = if enabled(state, viewer).await? {
        let ids = posts.iter().map(|p| p.id).collect::<Vec<_>>();
        links(state, viewer, &ids).await?
    } else {
        Links::default()
    };
    for post in posts {
        post.stats.replies = links.counts.get(&post.id).copied().unwrap_or_default();
        post.reply_to = links.parents.get(&post.id).copied().flatten();
        post.parent_unavailable = matches!(links.parents.get(&post.id), Some(None));
        post.thread_root = links
            .ancestors(post.id)
            .last()
            .filter(|id| !links.parents.contains_key(id));
    }
    Ok(())
}

/// Page through the direct replies to one post.
#[derive(Deserialize, IntoParams)]
pub struct ProfilePostThreadQuery {
    /// Return replies older than this id, exclusive.
    before: Option<i64>,
    /// Page size, clamped to 1 through 50. Defaults to 20.
    limit: Option<i64>,
}

/// The visible conversation around a post.
#[derive(Serialize, ToSchema)]
pub struct ProfilePostThread {
    /// Current post, rechecked along with its conversation on every page.
    post: ProfilePost,
    /// Up to 50 preceding posts, oldest first. Stops at an unavailable parent.
    ancestors: Vec<ProfilePost>,
    /// Direct replies in reverse publication order.
    replies: Vec<ProfilePost>,
    /// Use as before for older replies. Null on the last page.
    next_before: Option<i64>,
}

async fn children(
    state: &AppState,
    viewer: Option<&User>,
    parent: &ProfilePost,
    active: &HashSet<String>,
    mut before: i64,
    limit: usize,
) -> Result<Vec<i64>, ApiError> {
    let mut replies = Vec::with_capacity(limit + 1);
    // Scan past hidden authors, but never use an invisible id as a public
    // continuation. Only open bodies that can contribute to this page.
    loop {
        let batch: Vec<(i64, String)> = sqlx::query_as(
            "SELECT p.id,p.author FROM profile_post_replies r
             JOIN profile_posts p ON p.id=r.post_id LEFT JOIN users v ON v.uid=$1
             WHERE r.parent_id=$2 AND r.post_id<$3
               AND (p.author_uid=v.uid OR p.audience='public' OR (p.audience='profile' AND v.uid IS NOT NULL))
               AND NOT EXISTS(SELECT 1 FROM blocks b
                   WHERE (b.blocker=p.author AND b.blocked IN ($4,v.username))
                      OR (b.blocked=p.author AND b.blocker IN ($4,v.username)))
             ORDER BY r.post_id DESC LIMIT 100",
        )
        .bind(viewer.map(|u| u.uid))
        .bind(parent.id)
        .bind(before)
        .bind(&parent.author.username)
        .fetch_all(&state.db)
        .await?;
        for (id, author) in &batch {
            if active.contains(author) {
                replies.push(*id);
                if replies.len() > limit {
                    return Ok(replies);
                }
            }
        }
        let Some((id, _)) = batch.get(99) else { break };
        before = *id;
    }
    Ok(replies)
}

// The IDs have already passed both profile checks and the edge checks.
// Open just those bodies in a batch, using the same codec as direct links.
async fn read_posts(
    state: &AppState,
    viewer: Option<&User>,
    ids: &[i64],
) -> Result<Vec<ProfilePost>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let sql = format!(
        "SELECT u.username,u.display_name,u.avatar_kind,u.avatar_color,u.avatar_image,
                u.reply_preference,p.id,p.body,p.body_sealed,p.audience,p.created_at,p.edited_at
         FROM profile_posts p JOIN users u ON u.uid=p.author_uid AND u.username=p.author
         LEFT JOIN users v ON v.uid=$1
         WHERE p.id IN ({}) AND u.suspended_at IS NULL AND u.password_hash <> '!purging'
           AND (p.author_uid=v.uid OR p.audience='public' OR (p.audience='profile' AND v.uid IS NOT NULL))
           AND NOT EXISTS(SELECT 1 FROM blocks b
               WHERE (b.blocker=p.author AND b.blocked=v.username)
                  OR (b.blocked=p.author AND b.blocker=v.username))
         ORDER BY p.id DESC",
        placeholders(2, ids.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(viewer.map(|u| u.uid));
    for id in ids {
        query = query.bind(*id);
    }
    let rows = query.fetch_all(&state.db).await?;
    let opener = copies::Opener::of_rows(&state.db, &rows, 8).await?;
    rows.iter()
        .map(|row| store::decode(row, row_user_ref(row)?, &opener))
        .collect()
}

/// Read a profile post conversation
///
/// Rechecks the selected post, each ancestor and every direct reply against
/// current profile access, audiences, reply settings and blocks. A deleted
/// parent does not remove the replies published on other profiles.
#[utoipa::path(get, path = "/api/v1/profile-posts/{id}/context", tag = "Users",
    operation_id = "profile_posts_context",
    params(("id" = i64, Path, description = "Post id"), ProfilePostThreadQuery),
    responses((status = 200, description = "Visible conversation", body = ProfilePostThread),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Post or discussion unavailable", body = ApiErrorBody),
        (status = 429, description = "Too many lookups", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn context(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Path(id): Path<i64>,
    Query(query): Query<ProfilePostThreadQuery>,
) -> Result<Json<ProfilePostThread>, ApiError> {
    let viewer = viewer.as_ref();
    require_guest_ok(&state.db, viewer).await?;
    let held = lookup::unmissed(&state, viewer)?;
    lookup::take_for(&state, LookupClass::List, viewer).await?;
    let parent = lookup::counted(held, visible_summary(&state, viewer, id).await)?;
    if !enabled(&state, viewer).await?
        || !social_policy::author(&state, &parent.author.username)
            .await?
            .post_replies
    {
        return Err(not_found());
    }
    let edges = links(&state, viewer, &[id]).await?;
    let limit = query.limit.unwrap_or(20).clamp(1, 50) as usize;
    let mut ids = children(
        &state,
        viewer,
        &parent,
        &edges.participants,
        query.before.unwrap_or(i64::MAX),
        limit,
    )
    .await?;
    let more = ids.len() > limit;
    ids.truncate(limit);
    ids.extend(edges.ancestors(id));
    let mut replies = read_posts(&state, viewer, &ids).await?;
    replies.push(parent);
    for batch in replies.chunks_mut(100) {
        enrich(&state, viewer, batch).await?;
    }
    let post = replies.pop().ok_or_else(not_found)?;
    // Parent ids strictly decrease. In descending id order the direct
    // replies precede the ancestors, nearest ancestor first. Never bridge a
    // gap if access changed between selecting ids and enriching the page.
    let mut ancestors = replies.split_off(replies.partition_point(|p| p.id > id));
    let mut expected = post.reply_to;
    let contiguous = ancestors
        .iter()
        .take_while(|p| {
            let matches = expected == Some(p.id);
            expected = p.reply_to;
            matches
        })
        .count();
    ancestors.truncate(contiguous);
    ancestors.reverse();
    replies.retain(|p| p.reply_to == Some(id));
    let next_before = replies.last().filter(|_| more).map(|p| p.id);
    Ok(Json(ProfilePostThread {
        post,
        ancestors,
        replies,
        next_before,
    }))
}
