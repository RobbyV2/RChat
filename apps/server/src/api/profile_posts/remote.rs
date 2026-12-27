//! A remote follow stores a qualified address and identity pins. Neither
//! remote users nor their posts are copied into local account or post tables.

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, put},
};
use rchat_fed::pb::{
    PostsServiceReadRequest as Request, PostsServiceReadResponse as Reply, PublicProfilePost,
};
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;
use utoipa::ToSchema;

use super::{ProfilePost, ProfilePostAudience, ProfilePostQuery};
use crate::{
    api::{
        ApiError, ApiErrorBody, Authed, OkResp, ProfanityTarget, SettingsExt, access::not_found,
        access_profiles, disappearing::history, friends, lookup, lookup::LookupClass, ok,
        social_policy,
    },
    db::{self, User},
    fed::social,
    state::AppState,
};

const MAX_FOLLOWS: i64 = 200;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/profile-posts/remote/{host}/{username}",
            history(get(read)),
        )
        .route(
            "/profile-posts/remote/{host}/{username}/follow",
            put(follow).delete(unfollow),
        )
        .route("/profile-posts/remote/following", history(get(following)))
}

async fn enabled(conn: &mut AnyConnection) -> sqlx::Result<bool> {
    Ok(db::setting_on(&mut *conn, "fed").await?
        && db::setting_on(&mut *conn, "fed_profiles").await?)
}

/// Called only while creating the post. The shared publication row records
/// consent for that item. An account token alone never authorizes an export.
pub(super) async fn publish(
    conn: &mut AnyConnection,
    me: &User,
    post: &ProfilePost,
    remote: bool,
) -> Result<(), ApiError> {
    if !remote {
        return Ok(());
    }
    let policy = social_policy::author_in(conn, &me.username).await?;
    if post.audience != ProfilePostAudience::Public
        || post.author.username != me.username
        || post.edited_at.is_some()
        || !policy.profile_posts
        || !policy.public_posts
        || !policy.guest_posts
        || !enabled(conn).await?
        || !db::setting_on(&mut *conn, "guests_enabled").await?
    {
        return Err(ApiError::invalid(
            "Only new public posts visible to guests can be shared with other RChat instances.",
            "remote",
        ));
    }
    let account = hex::encode(rchat_crypto::random::array::<16>().map_err(ApiError::internal)?);
    let saved = sqlx::query(
        "INSERT INTO profile_remote_authors(author,author_uid,account)
         SELECT u.username,u.uid,$3 FROM users u LEFT JOIN privacy p ON p.username=u.username
         WHERE u.uid=$1 AND u.username=$2 AND u.password_hash<>'!purging'
           AND u.suspended_at IS NULL AND COALESCE(p.profile_remote,'known') IN ('known','everyone')
         ON CONFLICT(author_uid) DO UPDATE SET author=excluded.author",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(account)
    .execute(conn)
    .await?;
    if saved.rows_affected() != 1 {
        return Err(ApiError::invalid(
            "Your profile settings prevent sharing on other instances.",
            "remote",
        ));
    }
    Ok(())
}

pub(super) async fn revoke(conn: &mut AnyConnection, id: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE profile_post_publications SET native_export=0 WHERE post_id=$1")
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Match the full remote address. A similarly named local account is unrelated.
async fn unblocked(
    conn: &mut AnyConnection,
    local: &str,
    host: &str,
    remote: &str,
) -> Result<(), ApiError> {
    let address = format!("{remote}@{host}");
    let domain = host.split(':').next().unwrap_or(host);
    if db::friends::either_blocked(conn, local, &address).await?
        || sqlx::query(
            "SELECT 1 FROM letter_policies WHERE policy='block' AND address IN ($1,$2,$3)",
        )
        .bind(&address)
        .bind(host)
        .bind(domain)
        .fetch_optional(&mut *conn)
        .await?
        .is_some()
    {
        return Err(not_found());
    }
    let blocks: Vec<(String, i64)> =
        sqlx::query_as("SELECT pattern,subdomains FROM letter_blocks WHERE username=$1")
            .bind(local)
            .fetch_all(conn)
            .await?;
    for (pattern, subdomains) in blocks {
        if pattern == address
            || pattern == host
            || pattern == domain
            || (subdomains != 0 && domain.ends_with(&format!(".{pattern}")))
        {
            return Err(not_found());
        }
    }
    Ok(())
}

async fn author(
    conn: &mut AnyConnection,
    host: &str,
    request: &Request,
) -> Result<(i64, String, bool), ApiError> {
    let name = &request.username;
    let (uid, account): (i64, String) = sqlx::query_as(
        "SELECT a.author_uid,a.account FROM profile_remote_authors a
         JOIN users u ON u.uid=a.author_uid AND u.username=a.author
         LEFT JOIN privacy p ON p.username=u.username
         WHERE a.author=$1 AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
           AND (p.profile_remote='everyone' OR (COALESCE(p.profile_remote,'known')='known'
             AND EXISTS(SELECT 1 FROM fed_known_hosts k WHERE k.username=a.author AND k.host=$2)))",
    )
    .bind(name)
    .bind(host)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(not_found)?;
    unblocked(conn, name, host, &request.reader).await?;
    let policy = social_policy::author_in(conn, name).await?;
    if !policy.profile_posts
        || !policy.public_posts
        || !policy.guest_posts
        || (request.follow && !policy.post_follows)
        || !enabled(conn).await?
    {
        return Err(not_found());
    }
    Ok((uid, account, policy.post_follows))
}

/// The signed request supplies a local name at the verified origin. It is
/// never a guest grant, membership, or other proof of profile visibility.
pub(crate) async fn public_page(
    state: &AppState,
    host: &str,
    request: &Request,
) -> Result<Reply, ApiError> {
    let name = &request.username;
    let mut conn = state.db.acquire().await?;
    let (uid, account, can_follow) = author(&mut conn, host, request).await?;
    let limit = request.limit as usize;
    let items = || {
        sqlx::query_as::<_, (i64, i64)>(
            "SELECT p.id,COALESCE(p.edited_at,p.created_at)
         FROM profile_posts p JOIN profile_post_publications g ON g.post_id=p.id
         WHERE p.author_uid=$1 AND p.author=$2 AND p.audience='public' AND g.native_export=1
           AND p.id<$3 ORDER BY p.id DESC LIMIT $4",
        )
        .bind(uid)
        .bind(name)
        .bind(if request.before == 0 {
            i64::MAX
        } else {
            request.before
        })
        .bind(i64::from(request.limit) + 1)
    };
    let ids = items().fetch_all(&mut *conn).await?;
    drop(conn);
    let more = ids.len() > limit;
    let mut reply = Reply {
        username: name.clone(),
        account,
        can_follow,
        ..Default::default()
    };
    for &(id, version) in ids.iter().take(limit) {
        let post = super::public_item(state, None, id).await?;
        if post.author.username != *name || post.edited_at.unwrap_or(post.created_at) != version {
            return Err(not_found());
        }
        reply.display_name = post.author.display_name;
        reply.posts.push(PublicProfilePost {
            id,
            body: post.body,
            created_at: post.created_at,
            edited_at: post.edited_at.unwrap_or_default(),
            content_warning: post.content_warning.unwrap_or_default(),
            sensitive: post.sensitive,
        });
    }
    // Never reveal even the byline or account token without an eligible item.
    let last = reply.posts.last().ok_or_else(not_found)?;
    if more {
        reply.next_before = last.id;
    }
    // Anonymous DTOs intentionally omit the author's grant flags. Read
    // them from the writer again after opening the potentially sealed text.
    let mut conn = state.db.acquire().await?;
    let (current, token, follows) = author(&mut conn, host, request).await?;
    if uid != current || reply.account != token || items().fetch_all(&mut *conn).await? != ids {
        return Err(not_found());
    }
    reply.can_follow &= follows;
    Ok(reply)
}

/// Plain text from another RChat instance. Ids are local to that instance.
#[derive(Serialize, ToSchema)]
pub struct RemoteProfilePost {
    /// Stable id on the originating instance.
    id: i64,
    /// Plain text supplied by the remote author.
    body: String,
    /// Publication time in Unix seconds.
    created_at: i64,
    /// Last edit time in Unix seconds, or null if never edited.
    edited_at: Option<i64>,
    /// Text to show before revealing the update, or null.
    content_warning: Option<String>,
    /// Require explicit confirmation before displaying this update.
    sensitive: bool,
}

/// One account on a remote instance, without any local account privileges.
#[derive(Serialize, ToSchema)]
pub struct RemoteProfilePosts {
    /// Remote RChat instance host, including any non-default port.
    host: String,
    /// Account name on the remote instance.
    username: String,
    /// Current public display name.
    display_name: String,
    /// The account to confirm when following. Never a local account number.
    account: String,
    /// Whether this account is among your subscriptions.
    following: bool,
    /// Whether the remote author currently accepts subscriptions.
    can_follow: bool,
    /// Visible updates from the named remote account.
    posts: Vec<RemoteProfilePost>,
    /// Exclusive continuation, null on the last page.
    next_before: Option<i64>,
}

/// Confirm the account shown when the reader chose to follow.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteProfileFollow {
    /// Opaque remote account token from the profile response.
    #[schema(min_length = 32, max_length = 32)]
    account: String,
}

/// A qualified account address on another RChat instance.
#[derive(Serialize, ToSchema)]
pub struct RemoteProfileAddress {
    /// Remote RChat instance host, including any non-default port.
    host: String,
    /// Account name on the remote instance.
    username: String,
}

/// The viewer's own subscriptions, without cached profile or post data.
#[derive(Serialize, ToSchema)]
pub struct RemoteFollowing {
    /// Remote account addresses saved by the current reader.
    accounts: Vec<RemoteProfileAddress>,
}

async fn reader(
    conn: &mut AnyConnection,
    me: &User,
    host: &str,
    username: &str,
) -> Result<bool, ApiError> {
    let policy = social_policy::author_in(conn, &me.username).await?;
    if !policy.profile_posts
        || !policy.social_feed
        || !enabled(conn).await?
        || sqlx::query(
            "SELECT 1 FROM users WHERE uid=$1 AND username=$2
             AND password_hash<>'!purging' AND suspended_at IS NULL",
        )
        .bind(me.uid)
        .bind(&me.username)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
    {
        return Err(not_found());
    }
    unblocked(conn, &me.username, host, username).await?;
    Ok(policy.post_follows)
}

async fn subscription(
    conn: &mut AnyConnection,
    me: &User,
    page: &RemoteProfilePosts,
    instance: &str,
) -> Result<bool, ApiError> {
    let pin: Option<(String, String)> = sqlx::query_as(
        "SELECT instance_id,account FROM profile_remote_follows
         WHERE follower_uid=$1 AND follower=$2 AND host=$3 AND username=$4",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(&page.host)
    .bind(&page.username)
    .fetch_optional(conn)
    .await?;
    match pin {
        Some((site, account)) if site != instance || account != page.account => Err(not_found()),
        Some(_) => Ok(true),
        None => Ok(false),
    }
}

async fn load(
    state: &AppState,
    me: &User,
    address: (String, String),
    query: &ProfilePostQuery,
    follow: bool,
) -> Result<(RemoteProfilePosts, String), ApiError> {
    let (peer, name) = social::target(&address.0, &address.1)?;
    let host = peer.authority();
    let may_follow = reader(&mut *state.db.acquire().await?, me, host, &name).await?;
    if follow && !may_follow {
        return Err(not_found());
    }
    let held = lookup::unmissed(state, Some(me))?;
    lookup::take_for(state, LookupClass::Profile, Some(me)).await?;
    let size = if follow { 1 } else { query.size() };
    let (reply, instance) = lookup::counted(
        held,
        social::read(state, me, &peer, &name, query.before, size, follow).await,
    )?;
    let rules = access_profiles::content::profile(&state.db, &me.username, false, false).await?;
    if rules.blocks(ProfanityTarget::Usernames, &reply.username)
        || rules.blocks(ProfanityTarget::Usernames, &reply.display_name)
    {
        return Err(not_found());
    }
    let mut conn = state.db.acquire().await?;
    let may_follow = reader(&mut conn, me, host, &name).await?;
    let mut page = RemoteProfilePosts {
        host: host.to_owned(),
        username: reply.username,
        display_name: reply.display_name,
        account: reply.account,
        following: false,
        can_follow: may_follow && reply.can_follow,
        posts: reply
            .posts
            .into_iter()
            .filter(|post| {
                !rules.blocks(ProfanityTarget::Messages, &post.body)
                    && !rules.blocks(ProfanityTarget::Messages, &post.content_warning)
            })
            .map(|post| RemoteProfilePost {
                id: post.id,
                body: post.body,
                created_at: post.created_at,
                edited_at: (post.edited_at != 0).then_some(post.edited_at),
                content_warning: (!post.content_warning.is_empty()).then_some(post.content_warning),
                sensitive: post.sensitive,
            })
            .collect(),
        next_before: (reply.next_before > 0).then_some(reply.next_before),
    };
    page.following = subscription(&mut conn, me, &page, &instance).await?;
    Ok((page, instance))
}

/// Read public posts from a remote RChat profile
///
/// Sends the authenticated account name to the named instance for block checks.
/// Returns at most 20 posts. A local server context grants no remote access.
#[utoipa::path(get, path="/api/v1/profile-posts/remote/{host}/{username}", tag="Users",
    operation_id="profile_posts_remote_read",
    params(("host"=String,Path,description="Remote RChat host and optional port"),
           ("username"=String,Path,description="Account on that host"),ProfilePostQuery),
    responses((status=200,description="Fresh public posts",body=RemoteProfilePosts),
              (status=401,description="Sign-in required",body=ApiErrorBody),
              (status=404,description="Profile unavailable",body=ApiErrorBody),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn read(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(address): Path<(String, String)>,
    Query(query): Query<ProfilePostQuery>,
) -> Result<Json<RemoteProfilePosts>, ApiError> {
    Ok(Json(load(&state, &me, address, &query, false).await?.0))
}

/// Follow a remote RChat profile
///
/// Confirm the selected account with its home before saving a local subscription.
#[utoipa::path(put, path="/api/v1/profile-posts/remote/{host}/{username}/follow", tag="Users",
    operation_id="profile_posts_remote_follow",request_body=RemoteProfileFollow,
    params(("host"=String,Path,description="Remote RChat host and optional port"),
           ("username"=String,Path,description="Account on that host")),
    responses((status=200,description="Following",body=OkResp),
              (status=401,description="Sign-in required",body=ApiErrorBody),
              (status=404,description="Profile unavailable",body=ApiErrorBody),
              (status=409,description="Following limit reached",body=ApiErrorBody),
              (status=422,description="Invalid request body",content_type="text/plain",body=String),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn follow(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(address): Path<(String, String)>,
    Json(expected): Json<RemoteProfileFollow>,
) -> Result<Json<OkResp>, ApiError> {
    if !social::valid_account(&expected.account) {
        return Err(not_found());
    }
    let (page, instance) = load(&state, &me, address, &ProfilePostQuery::default(), true).await?;
    subscribe(&state, &me, &page, &instance, &expected.account).await?;
    Ok(ok())
}

/// No network operation runs under the user lock. Both the caller's current
/// permissions and the identity previously selected for this address must hold.
async fn subscribe(
    state: &AppState,
    me: &User,
    page: &RemoteProfilePosts,
    instance: &str,
    expected: &str,
) -> Result<(), ApiError> {
    if !page.can_follow || page.account != expected {
        return Err(not_found());
    }
    let mut tx = db::begin_write(&state.db).await?;
    friends::lock_users(&mut tx, &state.db, &[&me.username]).await?;
    if !reader(&mut tx, me, &page.host, &page.username).await? {
        return Err(not_found());
    }
    if !subscription(&mut tx, me, page, instance).await? {
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM profile_remote_follows WHERE follower_uid=$1")
                .bind(me.uid)
                .fetch_one(&mut *tx)
                .await?;
        if count >= MAX_FOLLOWS {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                format!("You can follow up to {MAX_FOLLOWS} remote RChat profiles."),
            ));
        }
        sqlx::query(
            "INSERT INTO profile_remote_follows(follower,follower_uid,host,username,instance_id,account)
             VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(&me.username)
        .bind(me.uid)
        .bind(&page.host)
        .bind(&page.username)
        .bind(instance)
        .bind(&page.account)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Stop following a remote RChat profile
///
/// Always local. Works after a block, account deletion or federation shutdown.
#[utoipa::path(delete, path="/api/v1/profile-posts/remote/{host}/{username}/follow", tag="Users",
    operation_id="profile_posts_remote_unfollow",
    params(("host"=String,Path,description="Remote RChat host and optional port"),
           ("username"=String,Path,description="Account on that host")),
    responses((status=200,description="Subscription removed",body=OkResp),
              (status=401,description="Sign-in required",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn unfollow(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path((host, name)): Path<(String, String)>,
) -> Result<Json<OkResp>, ApiError> {
    sqlx::query(
        "DELETE FROM profile_remote_follows WHERE follower_uid=$1 AND host=$2 AND username=$3",
    )
    .bind(me.uid)
    .bind(host.to_ascii_lowercase())
    .bind(name.to_lowercase())
    .execute(&state.db)
    .await?;
    Ok(ok())
}

/// List your remote RChat subscriptions
///
/// Returns only addresses saved by this account, even when federation is off.
#[utoipa::path(get, path="/api/v1/profile-posts/remote/following", tag="Users",
    operation_id="profile_posts_remote_following",
    responses((status=200,description="Subscribed addresses",body=RemoteFollowing),
              (status=401,description="Sign-in required",body=ApiErrorBody),
              (status=429,description="Lookup limit reached",body=ApiErrorBody)),
    security(("bearer"=[])))]
pub(crate) async fn following(
    State(state): State<AppState>,
    Authed(me): Authed,
) -> Result<Json<RemoteFollowing>, ApiError> {
    lookup::take_for(&state, LookupClass::List, Some(&me)).await?;
    let accounts = sqlx::query_as::<_, (String, String)>(
        "SELECT host,username FROM profile_remote_follows
         WHERE follower_uid=$1 AND follower=$2 ORDER BY host,username LIMIT $3",
    )
    .bind(me.uid)
    .bind(&me.username)
    .bind(MAX_FOLLOWS)
    .fetch_all(&state.db)
    .await?
    .into_iter()
    .map(|(host, username)| RemoteProfileAddress { host, username })
    .collect();
    Ok(Json(RemoteFollowing { accounts }))
}

#[cfg(test)]
mod tests;
