//! Hosted profile posts. A follow selects authors for the feed. It confers no
//! access to a profile or to any of its posts.

pub(crate) mod channels;
mod enrichment;
pub(crate) mod media;
pub(crate) mod mutes;
pub(crate) mod notices;
pub(crate) mod polls;
mod publications;
pub(crate) mod reactions;
pub(crate) mod remote;
pub(crate) mod replies;
pub(crate) mod tags;
use super::social_policy;
use enrichment::enrich;
pub(crate) use publications::{candidates, publication};
use publications::{public_item, visible_summary};
mod store;
mod syndication;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, patch, post, put};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::access::{Caller, Proof, SeenUser, not_found, resolve_user};
use super::disappearing::history;
use super::instance::Peer;
use super::lookup::{self, LookupClass};
use super::{ApiError, ApiErrorBody, Authed, MaybeAuthed, OkResp, UserRef, ok, require_guest_ok};
use crate::db::{self, User};
use crate::state::AppState;

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .merge(reactions::routes())
        .route("/me/posts/muted", history(get(mutes::list)))
        .route(
            "/me/posts/muted/{username}",
            put(mutes::set).delete(mutes::unset),
        )
        .merge(notices::routes())
        .merge(polls::routes())
        .merge(remote::routes())
        .route(
            "/profile-posts/{id}/context",
            history(get(replies::context)),
        )
        .route("/profile-posts/search", history(get(tags::search)))
        .route("/profile-posts/tags", history(get(tags::tags)))
        .route(
            "/me/following/tags/{tag}",
            put(tags::follow_tag).delete(tags::unfollow_tag),
        )
        .route("/users/{username}/posts", history(get(list)))
        .route("/users/{username}/posts/{id}", history(get(get_post)))
        .route(
            "/users/{username}/posts/{id}/media",
            history(get(media::get_media)),
        )
        .route("/users/{username}/posts.rss", history(get(rss)))
        .route("/channels/{id}/messages.rss", history(get(channels::rss)))
        .route(
            "/rooms/{publication}/channels/{channel}/messages.rss",
            history(get(channels::room_rss)),
        )
        .route("/me/posts", post(create))
        .route("/me/posts/{id}", patch(edit).delete(delete_post))
        .route("/users/{username}/follow", put(follow).delete(unfollow))
        .route("/me/following", history(get(followed_accounts)))
        .route("/me/following/posts", history(get(following)))
}

/// Who can read an update, always subject to current profile access and blocks.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProfilePostAudience {
    /// Signed-in readers who can see the author's profile.
    #[default]
    Profile,
    /// The author alone.
    Private,
    /// Also signed-out profile readers. Eligible for public RSS.
    Public,
}

/// Visible interactions and the signed-in reader's own selections.
#[derive(Clone, Debug, Default, Serialize, ToSchema)]
pub struct ProfilePostStats {
    /// Replies visible to the current reader.
    pub(crate) replies: i64,
    /// Number of favourites.
    pub(crate) favourites: i64,
    /// Number of boosts.
    pub(crate) boosts: i64,
    /// The current reader favourited this post.
    pub(crate) favourited: bool,
    /// The current reader boosted this post.
    pub(crate) boosted: bool,
    /// The current reader privately saved this post.
    pub(crate) bookmarked: bool,
}

/// One hosted profile update with the author's current byline.
#[derive(Serialize, ToSchema)]
pub struct ProfilePost {
    /// Stable post id on this instance. Editing preserves it.
    pub(crate) id: i64,
    /// Account that published the post.
    pub(crate) author: UserRef,
    /// Plain text, up to 500 characters. Links are not fetched or expanded.
    pub(crate) body: String,
    /// Readers the author selected.
    pub(crate) audience: ProfilePostAudience,
    /// Publication time in Unix seconds.
    pub(crate) created_at: i64,
    /// Last edit time in Unix seconds, or null before the first edit.
    pub(crate) edited_at: Option<i64>,
    /// A still image, present only while the attachment is available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) image: Option<media::ProfilePostImage>,
    /// An audio or video attachment, identified by a revocable revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) media: Option<media::ProfilePostMedia>,
    /// Poll details visible to this reader, if voting is available.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) poll: Option<polls::ProfilePoll>,
    /// Current interaction counts and selections.
    #[schema(required = false)]
    pub(crate) stats: ProfilePostStats,
    /// Hashtags in the post body, without a leading hash.
    #[schema(required = false)]
    pub(crate) tags: Vec<String>,
    /// Names mentioned in the post body, without the at sign.
    #[schema(required = false)]
    pub(crate) mentions: Vec<String>,
    /// Visible parent post, if this is a reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reply_to: Option<i64>,
    /// First visible post in the conversation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) thread_root: Option<i64>,
    /// The parent was removed or is unavailable to this reader.
    #[schema(required = false)]
    pub(crate) parent_unavailable: bool,
    /// A visible account whose boost selected this post.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) boosted_by: Option<UserRef>,
    /// Unix time of the boost, in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) boosted_at: Option<i64>,
    /// Warning to display before revealing this post.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) content_warning: Option<String>,
    /// Require explicit confirmation before displaying content.
    #[schema(required = false)]
    pub(crate) sensitive: bool,
    /// The author chose ActivityPub publication for this post.
    #[schema(required = false)]
    pub(crate) activitypub: bool,
    /// The author chose native RChat publication for this post.
    #[schema(required = false)]
    pub(crate) remote: bool,
    /// The author opted this post into recommendations.
    #[schema(required = false)]
    pub(crate) recommend: bool,
    /// Why the signed-in reader was shown a suggestion.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) recommendation: Option<String>,
}

/// A short update on the signed-in account's profile.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct NewProfilePost {
    /// Optional immutable choices for a new poll.
    poll: Option<polls::ProfilePollInput>,
    /// Visible parent post when publishing a reply.
    reply_to: Option<i64>,
    /// Plain text, 1 to 500 characters after trimming whitespace.
    #[schema(min_length = 1, max_length = 500)]
    body: String,
    /// Defaults to `profile`. Only `public` opts in to signed-out reading and RSS.
    #[serde(default)]
    audience: ProfilePostAudience,
    /// Own unused JPEG, PNG or WebP upload id from POST /media. At most 5 MiB.
    /// A static preview is available until 24 hours after the original upload.
    image_upload: Option<String>,
    /// Own unused video or audio upload, mutually exclusive with image_upload.
    media_upload: Option<String>,
    /// Description of the attached media.
    media_alt: Option<String>,
    /// Captions for the video or audio in WebVTT format.
    media_captions: Option<String>,
    /// Optional uploaded still for a video.
    poster_upload: Option<String>,
    /// Warning before revealing this post, up to 200 characters.
    content_warning: Option<String>,
    /// Require an explicit reveal for the post and its media.
    sensitive: Option<bool>,
    /// Allow recommendations of this publication.
    recommend: Option<bool>,
    /// Allow publication to opted-in ActivityPub followers.
    activitypub: Option<bool>,
    /// Allow publication to remote RChat readers.
    remote: Option<bool>,
}

/// Changes to a post. Supply at least one field. Omitted fields stay as they are.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct EditProfilePost {
    /// Replacement plain text, 1 to 500 characters after trimming whitespace.
    #[schema(min_length = 1, max_length = 500)]
    body: Option<String>,
    /// Replacement audience. Changing it also changes access through existing links.
    audience: Option<ProfilePostAudience>,
    /// Own unused upload id for a new image, replacing any previous image.
    image_upload: Option<String>,
    /// Own unused video or audio upload, mutually exclusive with image_upload.
    media_upload: Option<String>,
    /// Description of the attached media.
    media_alt: Option<String>,
    /// Captions for the video or audio in WebVTT format.
    media_captions: Option<String>,
    /// Optional uploaded still for a video.
    poster_upload: Option<String>,
    /// Warning before revealing this post, up to 200 characters.
    content_warning: Option<String>,
    /// Require an explicit reveal for the post and its media.
    sensitive: Option<bool>,
    /// Allow recommendations of this publication.
    recommend: Option<bool>,
    /// Allow publication to opted-in ActivityPub followers.
    activitypub: Option<bool>,
    /// Allow publication to remote RChat readers.
    remote: Option<bool>,
    /// Remove the current image. Cannot be combined with an upload.
    #[serde(default)]
    remove_image: bool,
}

/// The posts visible on an account's profile.
#[derive(Serialize, ToSchema)]
pub struct ProfilePosts {
    /// Newest first, including the author's private posts only for their own account.
    posts: Vec<ProfilePost>,
    /// Whether the signed-in caller follows this account. False for guests.
    following: bool,
    /// Pass as `before` for the next page. Null on the last page.
    next_before: Option<i64>,
}

/// Updates from the accounts the signed-in caller follows.
#[derive(Serialize, ToSchema)]
pub struct FollowingPosts {
    /// Visible posts in reverse publication order. Edits do not move them.
    pub(crate) posts: Vec<ProfilePost>,
    /// Pass as `before` for the next page. Null on the last page.
    pub(crate) next_before: Option<i64>,
}

/// Accounts the signed-in reader follows and can still see.
#[derive(Serialize, ToSchema)]
pub struct FollowedAccounts {
    /// Visible accounts in username order, including authors without posts.
    accounts: Vec<UserRef>,
    /// Opaque continuation to pass as `before`. Null on the last page.
    next_before: Option<String>,
}

/// Page of the caller's own followed accounts.
#[derive(Default, Deserialize, IntoParams)]
pub struct FollowedAccountsQuery {
    /// Continuation returned as `next_before` on the previous page.
    before: Option<String>,
    /// Accounts to return, clamped to 1 through 50. Defaults to 20.
    limit: Option<i64>,
    /// Optional server to use as profile context.
    server: Option<String>,
}

/// Optional context establishing a relationship with an account.
#[derive(Default, Deserialize, IntoParams)]
pub struct ProfilePostContext {
    /// A server to use as profile context, as on the account card.
    server: Option<String>,
}

/// Page of profile updates to read.
#[derive(Default, Deserialize, IntoParams)]
pub struct ProfilePostQuery {
    /// Return posts older than this post id, exclusive.
    before: Option<i64>,
    /// Number of posts to return, clamped to 1 through 50. Defaults to 20.
    limit: Option<i64>,
    /// A server to use as profile context, as on the account card.
    server: Option<String>,
}

impl ProfilePostQuery {
    fn size(&self) -> usize {
        self.limit.unwrap_or(20).clamp(1, 50) as usize
    }
}

fn caller<'a>(
    user: Option<&'a User>,
    proof: &'a Proof<'a>,
    headers: &'a HeaderMap,
    server: Option<&'a str>,
) -> Caller<'a> {
    Caller {
        user,
        proof,
        server,
        badge: headers
            .get("x-subject-binding")
            .and_then(|v| v.to_str().ok()),
    }
}

/// Keep the audience check tied to the identity that passed the profile gate.
struct ProfileAccess {
    author: SeenUser,
    viewer_uid: Option<i64>,
    author_policy: social_policy::SocialPolicy,
    reader_policy: social_policy::SocialPolicy,
}

/// RSS must work for an uncredentialed visitor. Keep the actual reader for
/// lookup budgets and blocks even when checking that visitor's access.
async fn profile(
    state: &AppState,
    reader: Option<&User>,
    username: &str,
    context: Option<(&HeaderMap, Option<&str>)>,
) -> Result<ProfileAccess, ApiError> {
    require_guest_ok(&state.db, context.and(reader)).await?;
    let held = lookup::unmissed(state, reader)?;
    lookup::take_for(state, LookupClass::Profile, reader).await?;
    lookup::counted(held, check_profile(state, reader, username, context).await)
}

/// Also used after a potentially slow image read, without double-charging the lookup.
async fn check_profile(
    state: &AppState,
    reader: Option<&User>,
    username: &str,
    context: Option<(&HeaderMap, Option<&str>)>,
) -> Result<ProfileAccess, ApiError> {
    let viewer = context.and(reader);
    let empty = HeaderMap::new();
    let (headers, server) = context.unwrap_or((&empty, None));
    let proof = Proof::headers(headers, &state.limits);
    let account = resolve_user(state, &caller(viewer, &proof, headers, server), username).await?;
    let author = account.user();
    let mine = social_policy::load(state, reader).await?;
    let theirs = social_policy::author(state, &author.username).await?;
    if !mine.profile_posts
        || !theirs.profile_posts
        || (viewer.is_none() && !(theirs.guest_posts && theirs.public_posts))
    {
        return Err(not_found());
    }
    if let Some(me) = reader
        && ((me.username == author.username && me.uid != author.uid)
            || db::friends::either_blocked(
                &mut *state.db.acquire().await?,
                &me.username,
                &author.username,
            )
            .await?)
    {
        return Err(not_found());
    }
    Ok(ProfileAccess {
        author: account,
        viewer_uid: viewer.map(|user| user.uid),
        author_policy: theirs,
        reader_policy: mine,
    })
}

/// Read profile posts
///
/// The same profile lookup as the account card, with blocks checked in both directions.
/// A visible membership alone does not show posts. Guests see only public updates.
#[utoipa::path(get, path = "/api/v1/users/{username}/posts", tag = "Users",
    operation_id = "profile_posts_list",
    params(("username" = String, Path, description = "Account name, case-insensitive"), ProfilePostQuery,
        ("X-Guest-Grant" = Option<String>, Header, description = "Guest grants as on the account card"),
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Visible updates", body = ProfilePosts),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Unknown or unavailable profile", body = ApiErrorBody),
        (status = 429, description = "Too many requests or profile lookups", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(query): Query<ProfilePostQuery>,
) -> Result<Json<ProfilePosts>, ApiError> {
    let access = profile(
        &state,
        viewer.as_ref(),
        &username,
        Some((&headers, query.server.as_deref())),
    )
    .await?;
    let following = match access.viewer_uid {
        Some(uid) => store::follows(&state.db, uid, access.author.user().uid).await?,
        None => false,
    };
    let FollowingPosts {
        mut posts,
        next_before,
    } = store::page(&state.db, &access, &query, None).await?;
    enrich(&state, viewer.as_ref(), &mut posts).await?;
    Ok(Json(ProfilePosts {
        posts,
        following,
        next_before,
    }))
}

/// Open a profile post
///
/// Checks the author's profile, the current audience and both accounts' blocks again.
/// The id must belong to this author. A deleted or unreadable post answers 404.
#[utoipa::path(get, path = "/api/v1/users/{username}/posts/{id}", tag = "Users",
    operation_id = "profile_posts_get_post",
    params(("username" = String, Path, description = "Author's account name"),
        ("id" = i64, Path, description = "Post id"), ProfilePostContext,
        ("X-Guest-Grant" = Option<String>, Header, description = "Guest grants as on the account card"),
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Current post", body = ProfilePost),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Unknown or unavailable post", body = ApiErrorBody),
        (status = 429, description = "Too many requests or profile lookups", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn get_post(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    headers: HeaderMap,
    Path((username, id)): Path<(String, i64)>,
    Query(context): Query<ProfilePostContext>,
) -> Result<Json<ProfilePost>, ApiError> {
    let access = profile(
        &state,
        viewer.as_ref(),
        &username,
        Some((&headers, context.server.as_deref())),
    )
    .await?;
    let mut page = store::page(&state.db, &access, &ProfilePostQuery::default(), Some(id)).await?;
    enrich(&state, viewer.as_ref(), &mut page.posts).await?;
    Ok(Json(page.posts.pop().ok_or_else(not_found)?))
}

/// Publish a profile post
///
/// Publishes under the signed-in account. Requires permission to change its profile.
/// The default audience excludes guests and RSS.
#[utoipa::path(post, path = "/api/v1/me/posts", tag = "Users", operation_id = "profile_posts_create",
    request_body = NewProfilePost,
    responses((status = 200, description = "Published post", body = ProfilePost),
        (status = 400, description = "Invalid post text", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Profile edits disabled", body = ApiErrorBody),
        (status = 422, description = "Invalid request body", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn create(
    State(state): State<AppState>,
    Authed(me): Authed,
    Json(post): Json<NewProfilePost>,
) -> Result<Json<ProfilePost>, ApiError> {
    let mut made = store::create(&state, &me, post).await?;
    enrich(&state, Some(&me), std::slice::from_mut(&mut made)).await?;
    Ok(Json(made))
}

/// Edit a profile post
///
/// Only the publishing account can change its text or audience. The original id,
/// share link and publication date stay the same.
#[utoipa::path(patch, path = "/api/v1/me/posts/{id}", tag = "Users", operation_id = "profile_posts_edit",
    params(("id" = i64, Path, description = "Own post id")), request_body = EditProfilePost,
    responses((status = 200, description = "Updated post", body = ProfilePost),
        (status = 400, description = "Empty change or invalid post text", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Profile edits disabled", body = ApiErrorBody),
        (status = 404, description = "No such post by this account", body = ApiErrorBody),
        (status = 422, description = "Invalid request body", content_type = "text/plain", body = String),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn edit(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(id): Path<i64>,
    Json(changes): Json<EditProfilePost>,
) -> Result<Json<ProfilePost>, ApiError> {
    let mut post = store::edit(&state, &me, id, changes).await?;
    enrich(&state, Some(&me), std::slice::from_mut(&mut post)).await?;
    Ok(Json(post))
}

/// Delete a profile post
///
/// Removes the signed-in account's post from its profile, feeds, RSS and direct links.
#[utoipa::path(delete, path = "/api/v1/me/posts/{id}", tag = "Users", operation_id = "profile_posts_delete_post",
    params(("id" = i64, Path, description = "Own post id")),
    responses((status = 200, description = "Deleted", body = OkResp),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 403, description = "Profile edits disabled", body = ApiErrorBody),
        (status = 404, description = "No such post by this account", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn delete_post(
    State(state): State<AppState>,
    Authed(me): Authed,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    store::delete(&state.db, &me, id).await?;
    Ok(ok())
}

/// Follow a profile
///
/// Adds the author to this account's Following feed. Following the same account
/// again has no effect. A follow never expands profile or post access.
#[utoipa::path(put, path = "/api/v1/users/{username}/follow", tag = "Users",
    operation_id = "profile_posts_follow",
    params(("username" = String, Path, description = "Account to follow"), ProfilePostContext,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Following", body = OkResp),
        (status = 400, description = "Cannot follow yourself", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 404, description = "Unknown or unavailable profile", body = ApiErrorBody),
        (status = 429, description = "Too many requests or profile lookups", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn follow(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(context): Query<ProfilePostContext>,
) -> Result<Json<OkResp>, ApiError> {
    let access = profile(
        &state,
        Some(&me),
        &username,
        Some((&headers, context.server.as_deref())),
    )
    .await?;
    store::follow(&state.db, &me, access.author.user()).await?;
    Ok(ok())
}

/// Unfollow a profile
///
/// Removes only this account's follow. The profile must still be visible,
/// and repeating the operation succeeds.
#[utoipa::path(delete, path = "/api/v1/users/{username}/follow", tag = "Users",
    operation_id = "profile_posts_unfollow",
    params(("username" = String, Path, description = "Account to unfollow"), ProfilePostContext,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "No longer following", body = OkResp),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 404, description = "Unknown or unavailable profile", body = ApiErrorBody),
        (status = 429, description = "Too many requests or profile lookups", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn unfollow(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Path(username): Path<String>,
    Query(context): Query<ProfilePostContext>,
) -> Result<Json<OkResp>, ApiError> {
    let access = profile(
        &state,
        Some(&me),
        &username,
        Some((&headers, context.server.as_deref())),
    )
    .await?;
    store::unfollow(&state.db, me.uid, access.author.user().uid).await?;
    Ok(ok())
}

/// List the accounts you follow
///
/// Returns the current account's subscriptions, including authors without posts.
/// Profile visibility and both directions of a block are checked on each page,
/// before producing a cursor. Use DELETE /users/{username}/follow to stop following.
#[utoipa::path(get, path = "/api/v1/me/following", tag = "Users",
    operation_id = "profile_posts_followed_accounts",
    params(FollowedAccountsQuery,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Visible accounts followed by the caller", body = FollowedAccounts),
        (status = 400, description = "Invalid continuation", body = ApiErrorBody),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 429, description = "Too many requests or account lookups", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn followed_accounts(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Query(query): Query<FollowedAccountsQuery>,
) -> Result<Json<FollowedAccounts>, ApiError> {
    lookup::take_for(&state, LookupClass::List, Some(&me)).await?;
    let proof = Proof::headers(&headers, &state.limits);
    let reader = caller(Some(&me), &proof, &headers, query.server.as_deref());
    Ok(Json(
        store::followed_accounts(&state, &reader, &query).await?,
    ))
}

/// Read the Following feed
///
/// Checks the current profile access, audience and blocks of followed accounts on
/// each page. Private posts never appear in this feed.
#[utoipa::path(get, path = "/api/v1/me/following/posts", tag = "Users",
    operation_id = "profile_posts_following",
    params(ProfilePostQuery,
        ("X-Subject-Binding" = Option<String>, Header, description = "P2P badge binding as on the account card")),
    responses((status = 200, description = "Updates from followed accounts", body = FollowingPosts),
        (status = 401, description = "Sign-in required", body = ApiErrorBody),
        (status = 429, description = "Too many requests", body = ApiErrorBody)),
    security(("bearer" = [])))]
pub(crate) async fn following(
    State(state): State<AppState>,
    Authed(me): Authed,
    headers: HeaderMap,
    Query(query): Query<ProfilePostQuery>,
) -> Result<Json<FollowingPosts>, ApiError> {
    let proof = Proof::headers(&headers, &state.limits);
    let reader = caller(Some(&me), &proof, &headers, query.server.as_deref());
    let policy = social_policy::load(&state, Some(&me)).await?;
    if !policy.profile_posts || !policy.social_feed || !policy.post_follows {
        return Err(not_found());
    }
    let mut page = store::following(&state, &reader, &query).await?;
    enrich(&state, Some(&me), &mut page.posts).await?;
    Ok(Json(page))
}

/// Subscribe to public profile posts
///
/// The latest 20 public updates visible to a signed-out visitor without a grant,
/// server context or badge. Signed-in readers' blocks still apply. Every request
/// checks access again, including requests with conditional headers.
#[utoipa::path(get, path = "/api/v1/users/{username}/posts.rss", tag = "Users",
    operation_id = "profile_posts_rss",
    params(("username" = String, Path, description = "Author's account name")),
    responses((status = 200, description = "RSS 2.0 feed", content_type = "application/rss+xml", body = String),
        (status = 401, description = "Guest access disabled", body = ApiErrorBody),
        (status = 404, description = "Unknown or nonpublic profile", body = ApiErrorBody),
        (status = 429, description = "Too many requests or profile lookups", body = ApiErrorBody)),
    security((), ("bearer" = [])))]
pub(crate) async fn rss(
    State(state): State<AppState>,
    MaybeAuthed(viewer): MaybeAuthed,
    Peer(peer): Peer,
    headers: HeaderMap,
    Path(username): Path<String>,
) -> Result<Response, ApiError> {
    let access = profile(&state, viewer.as_ref(), &username, None).await?;
    let author = social_policy::author(&state, &access.author.user().username).await?;
    if !author.post_rss || !social_policy::load(&state, viewer.as_ref()).await?.post_rss {
        return Err(not_found());
    }
    let mut page = store::page(&state.db, &access, &ProfilePostQuery::default(), None).await?;
    page.posts
        .retain(|p| !p.sensitive && p.content_warning.is_none());
    let origin = state.instance.origin(peer, &headers);
    Ok(syndication::profile(
        &origin,
        &state.instance.id,
        &access.author.user().username,
        &page.posts,
    ))
}

#[cfg(test)]
mod tests;
