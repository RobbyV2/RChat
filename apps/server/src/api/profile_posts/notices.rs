//! Personal activity is a reference, never a copy of a post, a ballot or a byline.
//! An event is useful only while its actor and target are still visible.

use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::routing::{get, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{ProfilePostContext, ProfilePostQuery, caller, history, tags, visible_summary};
use crate::api::access::{Caller, Proof, not_found, seen_among};
use crate::api::lookup::{self, LookupClass};
use crate::api::social_policy::{self, SocialPolicy};
use crate::api::{
    ApiError, ApiErrorBody, Authed, OkResp, UserRef, allowed, ok, placeholders, row_user_ref,
};
use crate::db::User;
use crate::state::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/profile-posts/notices", history(get(list)))
        .route("/profile-posts/notices/read", put(mark_read))
}

/// The interaction that created a profile notification.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = ProfilePostNoticeKind)]
pub enum Kind {
    Reply,
    Favourite,
    Boost,
    Mention,
    Follow,
    PollClosed,
}

impl Kind {
    fn stored(self) -> &'static str {
        match self {
            Self::Reply => "reply",
            Self::Favourite => "favourite",
            Self::Boost => "boost",
            Self::Mention => "mention",
            Self::Follow => "follow",
            Self::PollClosed => "poll_closed",
        }
    }

    fn parse(value: &str) -> Result<Self, ApiError> {
        [
            Self::Reply,
            Self::Favourite,
            Self::Boost,
            Self::Mention,
            Self::Follow,
            Self::PollClosed,
        ]
        .into_iter()
        .find(|kind| kind.stored() == value)
        .ok_or_else(|| ApiError::internal("Invalid profile notification kind"))
    }

    fn enabled(self, policy: &SocialPolicy) -> bool {
        policy.profile_posts
            && match self {
                Self::Reply => policy.post_replies,
                Self::Favourite => policy.post_favorites,
                Self::Boost => policy.post_boosts,
                Self::Mention => policy.post_tags,
                Self::Follow => policy.post_follows,
                Self::PollClosed => policy.post_polls,
            }
    }
}

/// Run on the interaction's connection, before committing. In particular, a
/// repeated PUT must not resurrect a read notice or change its position.
pub(super) async fn record(
    conn: &mut AnyConnection,
    recipient_uid: i64,
    actor_uid: i64,
    kind: Kind,
    post_id: Option<i64>,
    at: i64,
) -> Result<(), ApiError> {
    if recipient_uid == actor_uid && kind != Kind::PollClosed {
        return Ok(());
    }
    let Some(row) = sqlx::query(
        "SELECT r.username AS recipient,a.username AS actor
         FROM users r CROSS JOIN users a
         WHERE r.uid=$1 AND a.uid=$2 AND r.suspended_at IS NULL AND a.suspended_at IS NULL
           AND r.password_hash <> '!purging' AND a.password_hash <> '!purging'
           AND NOT EXISTS (SELECT 1 FROM blocks b
              WHERE (b.blocker=r.username AND b.blocked=a.username)
                 OR (b.blocker=a.username AND b.blocked=r.username))",
    )
    .bind(recipient_uid)
    .bind(actor_uid)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(());
    };
    let recipient: String = row.try_get("recipient")?;
    let actor: String = row.try_get("actor")?;
    // A missing or unavailable mention recipient must never change the
    // publishing response. A database failure still rolls the write back.
    let Some(policy) = allowed(social_policy::author_in(conn, &recipient).await)? else {
        return Ok(());
    };
    if !policy.post_notices || !kind.enabled(&policy) {
        return Ok(());
    }
    sqlx::query(
        "INSERT INTO profile_post_notices(recipient,recipient_uid,actor,actor_uid,kind,post_id,created_at)
         VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(recipient)
    .bind(recipient_uid)
    .bind(actor)
    .bind(actor_uid)
    .bind(kind.stored())
    .bind(post_id)
    .bind(at)
    .execute(conn)
    .await?;
    Ok(())
}

/// Undo remains possible after a block, lost access or a feature being disabled.
pub(super) async fn remove(
    conn: &mut AnyConnection,
    recipient_uid: i64,
    actor_uid: i64,
    kind: Kind,
    post_id: Option<i64>,
) -> Result<(), ApiError> {
    sqlx::query(
        "DELETE FROM profile_post_notices WHERE recipient_uid=$1 AND actor_uid=$2 AND kind=$3
         AND (post_id=$4 OR (post_id IS NULL AND $4 IS NULL))",
    )
    .bind(recipient_uid)
    .bind(actor_uid)
    .bind(kind.stored())
    .bind(post_id)
    .execute(conn)
    .await?;
    Ok(())
}

/// Expiry has no writer. On the newest page materialize only this account's
/// own polls and ballots, once per poll even for multiple-choice votes. The
/// actor is always the author. There is no public list or count of recipients.
async fn closed_polls(state: &AppState, me: &User) -> Result<(), ApiError> {
    sqlx::query(
        "WITH mine AS (
             SELECT q.post_id FROM profile_posts p JOIN profile_post_polls q ON q.post_id=p.id
             WHERE p.author_uid=$1
             UNION SELECT post_id FROM profile_post_votes WHERE voter_uid=$1
         )
         INSERT INTO profile_post_notices(recipient,recipient_uid,actor,actor_uid,kind,post_id,created_at)
         SELECT r.username,r.uid,p.author,p.author_uid,'poll_closed',p.id,COALESCE(q.closed_at,q.expires_at)
         FROM mine JOIN profile_post_polls q ON q.post_id=mine.post_id
         JOIN profile_posts p ON p.id=mine.post_id
         JOIN users a ON a.username=p.author AND a.uid=p.author_uid
         JOIN users r ON r.username=$2 AND r.uid=$1
         WHERE COALESCE(q.closed_at,q.expires_at)<=$3
           AND (p.author_uid=$1 OR p.audience IN ('profile','public'))
           AND a.password_hash <> '!purging' AND a.suspended_at IS NULL
           AND r.password_hash <> '!purging' AND r.suspended_at IS NULL
           AND NOT EXISTS (SELECT 1 FROM blocks b WHERE
              (b.blocker=$2 AND b.blocked=p.author) OR (b.blocker=p.author AND b.blocked=$2))
           AND NOT EXISTS (SELECT 1 FROM profile_post_notices n
              WHERE n.recipient_uid=$1 AND n.actor_uid=p.author_uid
                AND n.kind='poll_closed' AND n.post_id=p.id)
         ORDER BY COALESCE(q.closed_at,q.expires_at),p.id ON CONFLICT DO NOTHING",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(state.clock.unix())
    .execute(&state.db)
    .await?;
    Ok(())
}

/// One event on the signed-in account. Open the post to read its current contents.
#[derive(Serialize, ToSchema)]
pub struct ProfilePostNotice {
    /// Stable id on the originating instance.
    id: i64,
    /// Account responsible for this notification.
    actor: UserRef,
    /// The interaction that caused this notification.
    kind: Kind,
    /// The reply itself for replies. Absent for follows.
    post_id: Option<i64>,
    /// Profile containing the post, absent for a follow.
    post_author: Option<String>,
    /// Unix seconds.
    created_at: i64,
    /// Whether the current reader has marked this notification as read.
    read: bool,
}

/// A page of visible personal notifications, newest first.
#[derive(Serialize, ToSchema)]
pub struct ProfilePostNotices {
    /// Visible notifications in descending id order.
    notices: Vec<ProfilePostNotice>,
    /// Exclusive continuation from the last visible item, or null.
    next_before: Option<i64>,
}

/// The notifications the reader chose to mark as read.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ProfilePostNoticeRead {
    /// One to fifty notification ids from this account.
    #[schema(min_items = 1, max_items = 50)]
    ids: Vec<i64>,
}

async fn reader_policy(state: &AppState, me: &User) -> Result<SocialPolicy, ApiError> {
    if me.uid <= 0 || me.principal.grant().is_some() {
        return Err(not_found());
    }
    let policy = social_policy::load(state, Some(me)).await?;
    if !policy.profile_posts || !policy.social_feed || !policy.post_notices {
        return Err(ApiError::profile_off(
            "Post notifications are disabled.",
            "post_notices",
        ));
    }
    lookup::take_for(state, LookupClass::List, Some(me)).await?;
    Ok(policy)
}

// Both the page and its acknowledgement pass the same live gates. Every post
// is by the actor or by the reader (a favourite or boost of the reader's post).
// Check both bindings here so a malformed event cannot name a third account.
async fn visible(
    state: &AppState,
    reader: &Caller<'_>,
    policy: &SocialPolicy,
    before: &mut i64,
    ids: &[i64],
    limit: usize,
) -> Result<Vec<ProfilePostNotice>, ApiError> {
    let me = reader.user.ok_or_else(not_found)?;
    let selected = if ids.is_empty() {
        String::new()
    } else {
        format!(" AND n.id IN ({})", placeholders(5, ids.len()))
    };
    let sql = format!(
        "SELECT a.username,a.display_name,a.avatar_kind,a.avatar_color,a.avatar_image,a.reply_preference,
                n.id,n.kind,n.post_id,p.author,p.audience,n.created_at,n.read_at
         FROM profile_post_notices n JOIN users a ON a.uid=n.actor_uid AND a.username=n.actor
         LEFT JOIN profile_posts p ON p.id=n.post_id
         WHERE n.recipient_uid=$1 AND n.recipient=$2 AND n.id<$3
           AND (n.kind<>'poll_closed' OR (EXISTS (SELECT 1 FROM profile_post_polls q
                WHERE q.post_id=n.post_id AND COALESCE(q.closed_at,q.expires_at)<=$4)
                AND (p.author_uid=$1 OR EXISTS (SELECT 1 FROM profile_post_votes v
                    WHERE v.post_id=n.post_id AND v.voter_uid=$1))))
           {selected}
           AND a.suspended_at IS NULL AND a.password_hash <> '!purging'
           AND NOT EXISTS (SELECT 1 FROM blocks b WHERE
               (b.blocker=n.recipient AND b.blocked=n.actor)
               OR (b.blocker=n.actor AND b.blocked=n.recipient))
           AND (
             (n.kind='follow' AND EXISTS (SELECT 1 FROM profile_follows f
                 WHERE f.follower_uid=n.actor_uid AND f.author_uid=n.recipient_uid))
             OR (n.kind IN ('boost','favourite') AND p.author_uid=n.recipient_uid
                 AND (p.audience='public' OR (n.kind='favourite' AND p.audience='profile'))
                 AND p.author=n.recipient AND EXISTS (SELECT 1 FROM profile_post_reactions x
                    WHERE x.post_id=p.id AND x.kind=n.kind AND x.actor_uid=n.actor_uid))
             OR (n.kind IN ('mention','reply','poll_closed') AND p.author_uid=n.actor_uid
                 AND p.author=n.actor AND (p.author_uid=$1 OR p.audience IN ('profile','public'))
                 AND (n.kind<>'reply' OR EXISTS (SELECT 1 FROM profile_post_replies r
                     JOIN profile_posts parent ON parent.id=r.parent_id
                     WHERE r.post_id=p.id AND parent.author_uid=$1))))
         ORDER BY n.id DESC LIMIT 100"
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(me.uid)
        .bind(&me.username)
        .bind(*before)
        .bind(state.clock.unix());
    for id in ids {
        query = query.bind(*id);
    }
    let rows = query.fetch_all(&state.db).await?;
    *before = match rows.get(99) {
        Some(last) => last.try_get("id")?,
        None => 0,
    };
    let names = rows
        .iter()
        .map(|row| row.try_get("username"))
        .collect::<sqlx::Result<Vec<String>>>()?;
    let seen = seen_among(state, reader, &names).await?;
    let policies = social_policy::authors(state, &seen.into_keys().collect::<Vec<_>>()).await?;
    let mut notices = Vec::new();
    for (row, name) in rows.iter().zip(&names) {
        if notices.len() == limit {
            break;
        }
        let kind = Kind::parse(&row.try_get::<String, _>("kind")?)?;
        let Some(actor) = policies.get(name) else {
            continue;
        };
        if !kind.enabled(policy) || !kind.enabled(actor) {
            continue;
        }
        let post_author: Option<String> = row.try_get("author")?;
        let author_policy = if post_author.as_deref() == Some(me.username.as_str()) {
            policy
        } else {
            actor
        };
        if row.try_get::<Option<String>, _>("audience")?.as_deref() == Some("public")
            && !author_policy.public_posts
        {
            continue;
        }
        let post_id = row.try_get("post_id")?;
        // A rename changes the recipient's handle but never rewrites a sealed
        // post. Revalidate the original mention without persisting its text.
        if kind == Kind::Mention {
            let Some(id) = post_id else { continue };
            let Some(post) = allowed(visible_summary(state, Some(me), id).await)? else {
                continue;
            };
            if post.author.username != *name
                || !tags::extract(&post.body).mentions.contains(&me.username)
            {
                continue;
            }
        }
        notices.push(ProfilePostNotice {
            id: row.try_get("id")?,
            actor: row_user_ref(row)?,
            kind,
            post_id,
            post_author,
            created_at: row.try_get("created_at")?,
            read: row.try_get::<Option<i64>, _>("read_at")?.is_some(),
        });
    }
    Ok(notices)
}

/// List social notifications
///
/// Newest first. Visibility and blocks apply before pagination. No post text,
/// attachment, content warning, poll answer or ballot travels in this response.
#[utoipa::path(get, path = "/api/v1/profile-posts/notices", tag = "Users",
    operation_id = "profile_posts_notices", params(ProfilePostQuery,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Visible account activity", body = ProfilePostNotices),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Notifications disabled", body = ApiErrorBody),
        (status = 404, description = "Account unavailable", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Query(query): Query<ProfilePostQuery>,
) -> Result<Json<ProfilePostNotices>, ApiError> {
    let policy = reader_policy(&state, &me).await?;
    if policy.post_polls && query.before.is_none() {
        closed_polls(&state, &me).await?;
    }
    let proof = Proof::headers(&headers, &state.limits);
    let reader = caller(Some(&me), &proof, &headers, query.server.as_deref());
    let mut before = query.before.unwrap_or(i64::MAX);
    let mut notices = Vec::new();
    while before > 0 && notices.len() <= query.size() {
        let remaining = query.size() + 1 - notices.len();
        notices.extend(visible(&state, &reader, &policy, &mut before, &[], remaining).await?);
    }
    let more = notices.len() > query.size();
    notices.truncate(query.size());
    let next_before = notices.last().filter(|_| more).map(|notice| notice.id);
    Ok(Json(ProfilePostNotices {
        notices,
        next_before,
    }))
}

/// Mark selected social notifications as read
///
/// Idempotent. Unknown, hidden and other accounts' ids are ignored identically.
#[utoipa::path(put, path = "/api/v1/profile-posts/notices/read", tag = "Users",
    operation_id = "profile_posts_notices_read", request_body = ProfilePostNoticeRead,
    params(ProfilePostContext,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Marked read", body = OkResp),
        (status = 400, description = "Invalid notification ids", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Notifications disabled", body = ApiErrorBody),
        (status = 404, description = "Account unavailable", body = ApiErrorBody),
        (status = 422, description = "Invalid request body", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn mark_read(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Query(context): Query<ProfilePostContext>,
    Json(input): Json<ProfilePostNoticeRead>,
) -> Result<Json<OkResp>, ApiError> {
    if !(1..=50).contains(&input.ids.len()) || input.ids.iter().any(|id| *id <= 0) {
        return Err(ApiError::invalid("Choose 1 to 50 notifications.", "ids"));
    }
    let policy = reader_policy(&state, &me).await?;
    let proof = Proof::headers(&headers, &state.limits);
    let reader = caller(Some(&me), &proof, &headers, context.server.as_deref());
    let mut before = i64::MAX;
    let notices = visible(&state, &reader, &policy, &mut before, &input.ids, 50).await?;
    if !notices.is_empty() {
        let sql = format!(
            "UPDATE profile_post_notices SET read_at=$1 WHERE recipient_uid=$2 AND recipient=$3
             AND read_at IS NULL AND id IN ({})",
            placeholders(4, notices.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(state.clock.unix())
            .bind(me.uid)
            .bind(&me.username);
        for notice in notices {
            query = query.bind(notice.id);
        }
        query.execute(&state.db).await?;
    }
    Ok(ok())
}
