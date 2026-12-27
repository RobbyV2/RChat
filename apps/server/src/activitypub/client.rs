//! Account-only controls. Remote actor and post URLs are identifiers, never
//! instructions to fetch an arbitrary URL. Only discovery makes a network
//! request, and only the delivery worker sends activities.
use super::*;
use api::lookup::{self, LookupClass};
use axum::http::{HeaderValue, header};
use sqlx::{Any, Transaction};

mod actions;
mod read;
#[cfg(test)]
mod tests;

pub(super) fn routes() -> Router<AppState> {
    async fn private(mut response: Response) -> Response {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
        response
    }
    Router::new()
        .route("/activitypub/discover", post(activitypub_discover))
        .route("/activitypub/accounts", get(activitypub_accounts))
        .route("/activitypub/feed", get(activitypub_feed))
        .route("/activitypub/follow", post(activitypub_follow))
        .route("/activitypub/reaction", post(activitypub_reaction))
        .route("/activitypub/reply", post(activitypub_reply))
        .route("/activitypub/interactions", get(activitypub_interactions))
        .route("/activitypub/remove_reply", post(activitypub_remove_reply))
        .route("/activitypub/moderate", post(activitypub_moderate))
        .route("/activitypub/report", post(activitypub_report))
        .layer(axum::extract::DefaultBodyLimit::max(16 * 1024))
        .layer(axum::middleware::map_response(private))
}

/// A remote ActivityPub actor and the requesting account's local relationship.
#[derive(Serialize, ToSchema)]
pub struct ApAccount {
    /// Canonical actor URI. Use this value for follow and moderation requests.
    id: String,
    /// Remote account name without the leading `@` or host.
    username: String,
    /// Remote host, including a non-default port when present.
    host: String,
    /// Plain-text display name, falling back to the account name.
    name: String,
    /// Status of the caller's outgoing follow.
    following: ApFollowing,
    /// Whether the caller currently hides this actor's posts and boosts.
    muted: bool,
    /// Whether the caller blocks this actor locally.
    blocked: bool,
}

/// Outgoing follow state. Only an accepted follow can supply feed entries.
#[derive(Serialize, ToSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ApFollowing {
    /// No outgoing follow.
    None,
    /// Requested and awaiting the remote actor's response.
    Pending,
    /// The remote actor has accepted this follow.
    Accepted,
}

/// One visible public post or boost delivered to this account.
#[derive(Serialize, ToSchema)]
pub struct ApPost {
    /// Original post URI to use for reactions, replies and reports.
    id: String,
    /// URI of the delivery activity. Distinguishes separate boosts of one post.
    activity: String,
    /// HTTPS permalink on the author's site.
    url: String,
    /// Actor who wrote the original post.
    author: ApAccount,
    /// Actor whose boost appeared in this feed. Omitted for direct posts.
    #[serde(skip_serializing_if = "Option::is_none")]
    announced_by: Option<ApAccount>,
    /// Plain text, never remote HTML.
    body: String,
    /// Original publication time in Unix seconds.
    published_at: i64,
    /// Parent object URI for a reply. This conveys no access to the parent.
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    /// Whether the caller currently likes this post.
    liked: bool,
    /// Whether the caller currently boosts this post.
    announced: bool,
}

/// A record the caller can use to withdraw an interaction after losing feed access.
#[derive(Serialize, ToSchema)]
pub struct ApInteraction {
    /// For a reply, the caller's Note URI to pass to remove_reply. Otherwise the activity URI.
    id: String,
    /// Original remote post URI. Use with kind to undo a like or boost.
    post: String,
    /// URI of the remote actor who wrote the post.
    actor: String,
    /// Interaction selected by the caller.
    kind: ApInteractionKind,
    /// Time the caller made the interaction in Unix seconds.
    created_at: i64,
}

/// An outgoing like, public boost or public reply.
#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApInteractionKind {
    /// Like sent to the original author.
    Like,
    /// Public boost of the original post.
    Announce,
    /// Public reply to the original post.
    Reply,
}

/// A page of this account's followed, muted or blocked actors.
#[derive(Serialize, ToSchema)]
pub struct ApAccounts {
    /// Remote actors in ascending actor URI order.
    accounts: Vec<ApAccount>,
    /// Pass as cursor for the following page. Omitted at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// A page of the caller's ActivityPub feed.
#[derive(Serialize, ToSchema)]
pub struct ApFeed {
    /// Eligible posts and boosts, most recently received first.
    posts: Vec<ApPost>,
    /// Pass as cursor for the following page, even if filtering left this page empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// The caller's active outgoing interactions, including queued requests.
#[derive(Serialize, ToSchema)]
pub struct ApInteractions {
    /// Interactions in descending creation order.
    interactions: Vec<ApInteraction>,
    /// Pass as cursor for the following page. Omitted at the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    next: Option<String>,
}

/// Pagination for one authenticated ActivityPub list.
#[derive(Deserialize, IntoParams, Default)]
#[into_params(parameter_in=Query)]
pub struct ApPage {
    /// Continuation from the previous page of this list.
    cursor: Option<String>,
    /// Default 20, maximum 50.
    limit: Option<u8>,
}

/// Look up one remote actor by their public handle using WebFinger.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApDiscover {
    /// An exact user@host handle, optionally preceded by @.
    handle: String,
}

/// Request a follow or cancel a pending or accepted follow.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApFollow {
    /// Remote actor URI from a discovery result or account.
    actor: String,
    /// True to request a follow. False to cancel the current follow.
    follow: bool,
}

/// A like is addressed to the author. An announcement is a public boost.
#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApReactionKind {
    /// Like the original post.
    Like,
    /// Announce the original post publicly.
    Announce,
}

/// Set or withdraw one kind of reaction to a remote post.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApReaction {
    /// Original post URI from the feed or the caller's interactions.
    post: String,
    /// Kind of reaction to change.
    kind: ApReactionKind,
    /// True to send the reaction. False to undo it.
    active: bool,
}

/// A reply sent publicly to the author of an eligible remote post.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApReply {
    /// Original post URI from the caller's feed.
    post: String,
    /// Public reply text, 1 to 500 characters.
    body: String,
    /// Must be true to confirm public delivery of this reply.
    publish: bool,
}

/// Withdraw a public reply written by the current account.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApRemoveReply {
    /// Note URI from the caller's reply interaction.
    id: String,
}

/// A local safety setting. Neither action notifies the remote actor.
#[derive(Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum ApModerationKind {
    /// Hide this actor's posts and boosts while keeping the follow.
    Mute,
    /// End both follows, hide posts and cancel queued delivery to this actor.
    Block,
}

/// Change one account-local mute or block.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApModerate {
    /// Remote actor URI to moderate.
    actor: String,
    /// Local safety setting to change.
    kind: ApModerationKind,
    /// True to enable. Disabling a block does not restore any follow.
    active: bool,
}

/// A report to the caller's local moderation team. Never forwarded to a peer.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ApReport {
    /// Remote actor URI. For a boosted post, send the original author's URI.
    actor: String,
    /// URI of a visible post by this actor. Omit to report only the actor.
    post: Option<String>,
    /// For this instance's moderators only, 1 to 500 characters.
    note: String,
}

#[derive(Clone, Copy)]
enum Need {
    Manage,
    Receive,
    Feed,
    Follow,
    Like,
    Announce,
    Reply,
}

fn regular(me: &User) -> Result<(), ApiError> {
    if me.principal.grant().is_some()
        || me.uid <= 0
        || me.temp.is_some()
        || me.suspended_at.is_some()
    {
        return Err(not_found());
    }
    Ok(())
}

/// `Manage` is intentionally independent of opt-in. Unfollowing, withdrawing a
/// public interaction and managing local blocks must survive revocation.
async fn check_in(conn: &mut AnyConnection, me: &User, need: Need) -> Result<(), ApiError> {
    regular(me)?;
    let live = sqlx::query(
        "SELECT 1 FROM users WHERE uid=$1 AND username=$2
        AND suspended_at IS NULL AND password_hash<>'!purging'",
    )
    .bind(me.uid)
    .bind(&me.username)
    .fetch_optional(&mut *conn)
    .await?;
    if live.is_none() {
        return Err(not_found());
    }
    if matches!(need, Need::Manage) {
        return Ok(());
    }
    let policy = social_policy::author_in(conn, &me.username).await?;
    let receive = policy.profile_posts && policy.activitypub && policy.activitypub_receive;
    let publish = policy.activitypub_publish && policy.public_posts && policy.guest_posts;
    let allowed = receive
        && match need {
            Need::Manage | Need::Receive => true,
            Need::Feed => policy.social_feed && policy.post_follows,
            Need::Follow => publish && policy.post_follows,
            Need::Like | Need::Announce | Need::Reply => {
                publish
                    && policy.social_feed
                    && policy.post_follows
                    && match need {
                        Need::Like => policy.post_favorites,
                        Need::Announce => policy.post_boosts,
                        _ => policy.post_replies,
                    }
            }
        };
    if allowed { Ok(()) } else { Err(not_found()) }
}

async fn check(state: &AppState, me: &User, need: Need) -> Result<(), ApiError> {
    regular(me)?;
    check_in(&mut *state.db.acquire().await?, me, need).await?;
    if !matches!(need, Need::Manage) && !policy::enabled(state).await? {
        return Err(not_found());
    }
    if matches!(
        need,
        Need::Follow | Need::Like | Need::Announce | Need::Reply
    ) && !policy::actor_allowed(state, &me.username).await?
    {
        return Err(not_found());
    }
    Ok(())
}

/// Lock the live account before comparing state and enqueueing. All network
/// work, including WebFinger, is done outside this transaction.
async fn writer(
    state: &AppState,
    me: &User,
    need: Need,
) -> Result<Transaction<'static, Any>, ApiError> {
    regular(me)?;
    let mut tx = db::begin_write(&state.db).await?;
    let live = sqlx::query(
        "UPDATE users SET username=username WHERE uid=$1 AND username=$2
        AND suspended_at IS NULL AND password_hash<>'!purging'",
    )
    .bind(me.uid)
    .bind(&me.username)
    .execute(&mut *tx)
    .await?;
    if live.rows_affected() != 1 {
        return Err(not_found());
    }
    check_in(&mut tx, me, need).await?;
    Ok(tx)
}

/// Discover a remote public actor by exact handle.
#[utoipa::path(post,path="/api/v1/activitypub/discover",tag="ActivityPub",
    summary = "Discover a remote actor",
    description = "Resolve an exact remote handle and return the verified actor plus your local relationship.",
    request_body=ApDiscover,
    responses((status=200,description="Verified public actor and your relationship",body=ApAccount),
        (status=400,description="Invalid handle",body=ApiErrorBody),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Actor unavailable",body=ApiErrorBody),
        (status=429,description="Too many lookups",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_discover(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApDiscover>,
) -> Result<Json<ApAccount>, ApiError> {
    check(&state, &me, Need::Receive).await?;
    lookup::take_for(&state, LookupClass::Search, Some(&me)).await?;
    let current = social_policy::load(&state, Some(&me)).await?;
    let found = if current.activitypub_publish
        && current.public_posts
        && current.guest_posts
        && policy::actor_allowed(&state, &me.username).await?
    {
        transport::discover_as(&state, &input.handle, &me.username, me.uid).await?
    } else {
        transport::discover(&state, &input.handle).await?
    };
    read::host(&state, &found.host, true).await?;
    check(&state, &me, Need::Receive).await?;
    let account = read::account(&mut *state.db.acquire().await?, me.uid, &found.id).await?;
    if account.host != found.host || account.username != found.username {
        return Err(not_found());
    }
    Ok(Json(account))
}

/// List this account's follows, muted actors and blocked actors.
#[utoipa::path(get,path="/api/v1/activitypub/accounts",tag="ActivityPub",
    summary = "List ActivityPub accounts",
    description = "List this account's followed, muted and blocked remote actors.",
    params(ApPage),
    responses((status=200,description="Your account settings",body=ApAccounts),
        (status=401,description="Sign-in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_accounts(
    State(state): State<AppState>,
    Authed(me): Authed,
    Query(page): Query<ApPage>,
) -> Result<Json<ApAccounts>, ApiError> {
    check(&state, &me, Need::Manage).await?;
    read::accounts(&state, &me, page).await.map(Json)
}

/// Read public posts received for the current account, newest first.
#[utoipa::path(get,path="/api/v1/activitypub/feed",tag="ActivityPub",
    summary = "Read the ActivityPub feed",
    description = "Read public posts delivered to this account, newest first.",
    params(ApPage),
    responses((status=200,description="Visible posts",body=ApFeed),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Feed unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_feed(
    State(state): State<AppState>,
    Authed(me): Authed,
    Query(page): Query<ApPage>,
) -> Result<Json<ApFeed>, ApiError> {
    check(&state, &me, Need::Feed).await?;
    read::feed(&state, &me, page).await.map(Json)
}

/// Request a follow or stop following an actor. Repeating a change has no effect.
#[utoipa::path(post,path="/api/v1/activitypub/follow",tag="ActivityPub",
    summary = "Follow or unfollow an actor",
    description = "Request a follow or stop following a remote actor. Repeating a change is harmless.",
    request_body=ApFollow,
    responses((status=200,description="Current relationship",body=ApAccount),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Actor unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_follow(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApFollow>,
) -> Result<Json<ApAccount>, ApiError> {
    actions::follow(&state, &me, input).await.map(Json)
}

/// Like or publicly announce a post. Set active to false to undo.
#[utoipa::path(post,path="/api/v1/activitypub/reaction",tag="ActivityPub",
    summary = "React to a remote post",
    description = "Like or publicly announce a remote post, or undo that interaction.",
    request_body=ApReaction,
    responses((status=200,description="Interaction updated",body=OkResp),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Post unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_reaction(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApReaction>,
) -> Result<Json<OkResp>, ApiError> {
    actions::reaction(&state, &me, input).await?;
    Ok(api::ok())
}

/// Publish a public reply to an eligible post.
#[utoipa::path(post,path="/api/v1/activitypub/reply",tag="ActivityPub",
    summary = "Reply to a remote post",
    description = "Publish a public reply to an eligible remote post.",
    request_body=ApReply,
    responses((status=200,description="Public reply queued",body=OkResp),
        (status=400,description="Invalid text or publication not confirmed",body=ApiErrorBody),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Post unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_reply(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApReply>,
) -> Result<Json<OkResp>, ApiError> {
    actions::reply(&state, &me, input).await?;
    Ok(api::ok())
}

/// List the caller's current outbound interactions, including withdrawal handles.
#[utoipa::path(get,path="/api/v1/activitypub/interactions",tag="ActivityPub",
    summary = "List ActivityPub interactions",
    description = "List this account's outbound likes, boosts and replies, including withdrawal handles.",
    params(ApPage),
    responses((status=200,description="Your own interactions",body=ApInteractions),
        (status=401,description="Sign-in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_interactions(
    State(state): State<AppState>,
    Authed(me): Authed,
    Query(page): Query<ApPage>,
) -> Result<Json<ApInteractions>, ApiError> {
    check(&state, &me, Need::Manage).await?;
    read::interactions(&state, &me, page).await.map(Json)
}

/// Withdraw your own public reply, even if the original post has gone.
#[utoipa::path(post,path="/api/v1/activitypub/remove_reply",tag="ActivityPub",
    summary = "Withdraw a remote reply",
    description = "Withdraw your own public reply, even after the original post is gone.",
    request_body=ApRemoveReply,
    responses((status=200,description="Reply withdrawn",body=OkResp),
        (status=401,description="Sign-in required",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_remove_reply(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApRemoveReply>,
) -> Result<Json<OkResp>, ApiError> {
    actions::remove_reply(&state, &me, &input.id).await?;
    Ok(api::ok())
}

/// Change a local mute or block. Blocking severs both follow directions.
#[utoipa::path(post,path="/api/v1/activitypub/moderate",tag="ActivityPub",
    summary = "Mute or block an actor",
    description = "Change a local mute or block. Blocking severs both follow directions.",
    request_body=ApModerate,
    responses((status=200,description="Current relationship",body=ApAccount),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Actor unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_moderate(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApModerate>,
) -> Result<Json<ApAccount>, ApiError> {
    actions::moderate(&state, &me, input).await.map(Json)
}

/// Report a remote actor or post to this instance's moderators only.
#[utoipa::path(post,path="/api/v1/activitypub/report",tag="ActivityPub",
    summary = "Report ActivityPub content",
    description = "Report a remote actor or post to this instance's moderators.",
    request_body=ApReport,
    responses((status=200,description="Report filed",body=OkResp),
        (status=400,description="Invalid note",body=ApiErrorBody),
        (status=401,description="Sign-in required",body=ApiErrorBody),
        (status=404,description="Target unavailable",body=ApiErrorBody),
        (status=429,description="Report limit reached",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn activitypub_report(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(input): Json<ApReport>,
) -> Result<Json<OkResp>, ApiError> {
    regular(&me)?;
    let note = actions::text(&input.note, "note")?;
    api::reports::activitypub_report(&state, &me, &input.actor, input.post.as_deref(), note)
        .await?;
    Ok(api::ok())
}

/// Used at local report submission time. Never resolve a target supplied by
/// the reporter over the network or expose posts from another user's feed.
pub(crate) async fn reportable(
    state: &AppState,
    user: &User,
    remote: &str,
    post: Option<&str>,
) -> Result<(), ApiError> {
    check(
        state,
        user,
        if post.is_some() {
            Need::Feed
        } else {
            Need::Receive
        },
    )
    .await?;
    if let Some(id) = post {
        let visible = read::target(state, user, id).await?;
        if visible.author.id != remote {
            return Err(not_found());
        }
    } else {
        let account = read::account(&mut *state.db.acquire().await?, user.uid, remote).await?;
        if account.blocked {
            return Err(not_found());
        }
        read::host(state, &account.host, true).await?;
    }
    Ok(())
}
