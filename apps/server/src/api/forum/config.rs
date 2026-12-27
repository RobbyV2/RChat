use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use rchat_wire::yes;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use crate::api::access::{Proof, ResolvedChannel, resolve_channel};
use crate::api::{ApiError, Authed, MaybeAuthed};
use crate::db::{ChannelKind, Db, now};
use crate::state::AppState;

use super::tags::{ForumTag, tags_for};

const GUIDELINES_MAX: usize = 4000;
const SLOW_MAX: i64 = 21_600;
const ARCHIVE_MAX: i64 = 2_592_000;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
#[schema(description = "The presentation layout used by a hosted forum.")]
#[serde(rename_all = "lowercase")]
pub enum ForumLayout {
    #[default]
    List,
    Gallery,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
#[schema(description = "The default ordering used when listing hosted forum posts.")]
#[serde(rename_all = "lowercase")]
pub enum ForumSort {
    #[default]
    Activity,
    New,
    Replies,
    Top,
    Hot,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, ToSchema)]
#[schema(description = "The voting mode available on a hosted forum post.")]
#[serde(rename_all = "lowercase")]
pub enum ForumVotes {
    #[default]
    Off,
    Up,
    Updown,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[schema(description = "A post type that may be selected when creating a hosted forum post.")]
pub struct ForumType {
    /// Stable identifier for the post type.
    #[serde(rename = "type")]
    pub kind: String,
    /// Optional template applied to new posts of this type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, ToSchema)]
#[schema(description = "The membership level allowed to create posts in a hosted forum.")]
#[serde(rename_all = "lowercase")]
pub enum ForumPosting {
    #[default]
    Members,
    Moderators,
    Roles,
}

#[derive(Clone, Debug, Deserialize, Serialize, ToSchema)]
#[schema(description = "Complete hosted forum configuration returned by the API.")]
pub struct ForumConfig {
    /// Optimistic-concurrency version of this configuration.
    pub version: i64,
    #[serde(default)]
    /// Markdown or plain-text guidelines shown to forum members.
    pub guidelines: String,
    #[serde(default)]
    /// How posts are laid out in the forum.
    pub layout: ForumLayout,
    #[serde(default)]
    /// Default ordering for posts in the forum.
    pub sort: ForumSort,
    #[serde(default)]
    /// Tags available for posts in this forum.
    pub tags: Vec<ForumTag>,
    #[serde(default)]
    /// Whether every new post must select a tag.
    pub require_tag: bool,
    #[serde(default)]
    /// Voting mode for posts in this forum.
    pub votes: ForumVotes,
    #[serde(default)]
    /// Optional default reaction emoji for posts.
    pub default_reaction: Option<String>,
    #[serde(default = "default_types")]
    /// Post types enabled in this forum.
    pub types: Vec<ForumType>,
    #[serde(default = "default_type")]
    /// Post type selected when a client omits one.
    pub default_type: String,
    #[serde(default)]
    /// Who may create posts in this forum.
    pub posting: ForumPosting,
    #[serde(default)]
    /// Role ids allowed to create posts when posting is role-restricted.
    pub post_roles: Vec<i64>,
    #[serde(default)]
    /// Minimum delay between replies, in seconds.
    pub reply_slowmode: i64,
    #[serde(default = "default_archive")]
    /// Inactivity period before a post is archived, in seconds.
    pub archive_after: i64,
    #[serde(default)]
    /// Delay before a solved post is closed, in seconds.
    pub close_solved_after: i64,
    #[serde(default)]
    /// Whether file downloads are hidden from forum readers.
    pub hide_downloads: bool,
    #[serde(default = "yes")]
    /// Whether new posts automatically follow their authors.
    pub auto_follow: bool,
}

fn default_types() -> Vec<ForumType> {
    vec![ForumType {
        kind: "discussion".into(),
        template: None,
    }]
}
fn default_type() -> String {
    "discussion".into()
}
fn default_archive() -> i64 {
    259_200
}

impl Default for ForumConfig {
    fn default() -> Self {
        Self {
            version: 0,
            guidelines: String::new(),
            layout: ForumLayout::List,
            sort: ForumSort::Activity,
            tags: Vec::new(),
            require_tag: false,
            votes: ForumVotes::Off,
            default_reaction: None,
            types: default_types(),
            default_type: default_type(),
            posting: ForumPosting::Members,
            post_roles: Vec::new(),
            reply_slowmode: 0,
            archive_after: default_archive(),
            close_solved_after: 0,
            hide_downloads: false,
            auto_follow: true,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, ToSchema)]
#[schema(description = "Partial hosted forum configuration used for an optimistic update.")]
pub struct ForumConfigPatch {
    /// Version the update is based on.
    pub version: i64,
    /// Replacement forum guidelines, when supplied.
    pub guidelines: Option<String>,
    /// Replacement layout, when supplied.
    pub layout: Option<ForumLayout>,
    /// Replacement post ordering, when supplied.
    pub sort: Option<ForumSort>,
    /// Replacement requirement for post tags, when supplied.
    pub require_tag: Option<bool>,
    /// Replacement voting mode, when supplied.
    pub votes: Option<ForumVotes>,
    /// Replacement default reaction, when supplied.
    #[serde(default, deserialize_with = "crate::api::auth::present")]
    pub default_reaction: Option<Option<String>>,
    /// Replacement enabled post types, when supplied.
    pub types: Option<Vec<ForumType>>,
    /// Replacement default post type, when supplied.
    pub default_type: Option<String>,
    /// Replacement posting policy, when supplied.
    pub posting: Option<ForumPosting>,
    /// Replacement posting role ids, when supplied.
    pub post_roles: Option<Vec<i64>>,
    /// Replacement reply delay in seconds, when supplied.
    pub reply_slowmode: Option<i64>,
    /// Replacement archive delay in seconds, when supplied.
    pub archive_after: Option<i64>,
    /// Replacement solved-post close delay in seconds, when supplied.
    pub close_solved_after: Option<i64>,
    /// Replacement file-download visibility, when supplied.
    pub hide_downloads: Option<bool>,
    /// Replacement automatic-follow setting, when supplied.
    pub auto_follow: Option<bool>,
}

fn validate(c: &ForumConfig) -> Result<(), ApiError> {
    if c.guidelines.chars().count() > GUIDELINES_MAX {
        return Err(ApiError::invalid("Guidelines are too long", "guidelines"));
    }
    if !(0..=SLOW_MAX).contains(&c.reply_slowmode) {
        return Err(ApiError::invalid(
            "Reply slow mode is out of range",
            "reply_slowmode",
        ));
    }
    if !matches!(
        c.archive_after,
        0 | 3600 | 86400 | 259200 | 604800 | 2592000
    ) || (c.close_solved_after != 0 && !(3600..=ARCHIVE_MAX).contains(&c.close_solved_after))
    {
        return Err(ApiError::invalid(
            "Forum timer is out of range",
            "archive_after",
        ));
    }
    if c.default_reaction
        .as_deref()
        .is_some_and(|e| crate::api::reactions::canonical_emoji(e).is_none())
    {
        return Err(ApiError::invalid("Choose one emoji", "default_reaction"));
    }
    if c.types.is_empty() || c.types.len() > 6 {
        return Err(ApiError::invalid(
            "Choose between 1 and 6 post types",
            "types",
        ));
    }
    let mut types = std::collections::HashSet::new();
    for kind in &c.types {
        if !matches!(
            kind.kind.as_str(),
            "discussion" | "question" | "announcement" | "poll" | "media" | "link"
        ) || !types.insert(&kind.kind)
            || kind
                .template
                .as_deref()
                .is_some_and(|t| t.chars().count() > 2000)
        {
            return Err(ApiError::invalid("Invalid post type or template", "types"));
        }
    }
    if !c.types.iter().any(|t| t.kind == c.default_type) {
        return Err(ApiError::invalid(
            "The default type must be enabled",
            "default_type",
        ));
    }
    if matches!(c.posting, ForumPosting::Roles) && c.post_roles.is_empty() {
        return Err(ApiError::invalid(
            "Choose at least one posting role",
            "post_roles",
        ));
    }
    if c.post_roles.len() > 50 {
        return Err(ApiError::invalid("Too many posting roles", "post_roles"));
    }
    Ok(())
}

pub(crate) async fn forum_channel(
    db: &Db,
    id: i64,
    user: &crate::db::User,
) -> Result<ResolvedChannel, ApiError> {
    readable_channel(db, id, Some(user), &Proof::none()).await
}

pub(super) async fn readable_channel(
    db: &Db,
    id: i64,
    viewer: Option<&crate::db::User>,
    proof: &Proof<'_>,
) -> Result<ResolvedChannel, ApiError> {
    crate::api::require_guest_ok(db, viewer).await?;
    let channel = resolve_channel(db, id, viewer, proof).await?;
    if channel.kind() != ChannelKind::Forum {
        return Err(crate::api::access::not_found());
    }
    Ok(channel)
}

/// Whether `user` has forum moderation powers in `channel`.  The same channel
/// moderator list is used by the client model and by hosted writes.  The
/// ordinary Manage channels and Manage messages grants remain moderators too.
pub(crate) async fn is_moderator(
    db: &Db,
    channel: &ResolvedChannel,
    user: &crate::db::User,
) -> Result<bool, ApiError> {
    if crate::api::allowed(channel.manage(db).await)?.is_some()
        || channel.moderates_messages(db).await?
    {
        return Ok(true);
    }
    let server = channel.server().name();
    if !channel.server().is_member()
        || crate::api::allowed(channel.timeout_gate(db).await)?.is_none()
    {
        return Ok(false);
    }
    let owner: Option<String> = sqlx::query_scalar("SELECT creator FROM servers WHERE name = $1")
        .bind(server)
        .fetch_one(db)
        .await?;
    if owner.as_deref() == Some(user.username.as_str()) {
        return Ok(true);
    }
    let listed_user = sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM channel_moderators cm JOIN users u ON u.username = $2 WHERE cm.channel_id = $1 AND cm.subject = 'u:' || $2 AND cm.account_since = u.created_at LIMIT 1",
    )
    .bind(channel.id())
    .bind(&user.username)
    .fetch_optional(db)
    .await?
    .is_some();
    if listed_user {
        return Ok(true);
    }
    Ok(sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM channel_moderators cm JOIN user_roles ur ON ur.server = $2 AND ur.username = $3 AND cm.subject = 'r:' || ur.role_id WHERE cm.channel_id = $1 LIMIT 1",
    )
    .bind(channel.id())
    .bind(server)
    .bind(&user.username)
    .fetch_optional(db)
    .await?
    .is_some())
}

// Use the same role decision for the list's composer and both message send paths.
pub(super) async fn can_open(
    db: &Db,
    channel: &ResolvedChannel,
    user: &crate::db::User,
    config: &ForumConfig,
    moderator: bool,
) -> Result<bool, ApiError> {
    if moderator || matches!(config.posting, ForumPosting::Members) {
        return Ok(true);
    }
    if !matches!(config.posting, ForumPosting::Roles) || config.post_roles.is_empty() {
        return Ok(false);
    }
    let roles = sqlx::query_scalar::<_, i64>(
        "SELECT role_id FROM user_roles WHERE server = $1 AND username = $2",
    )
    .bind(channel.server().name())
    .bind(&user.username)
    .fetch_all(db)
    .await?;
    Ok(roles.iter().any(|id| config.post_roles.contains(id)))
}

/// Enforce the forum's posting mode for a new opening post.  The ordinary
/// message endpoint calls this too, so older clients cannot bypass a forum's
/// moderator or role restriction.
pub(crate) async fn opening_gate(
    db: &Db,
    channel: &ResolvedChannel,
    user: &crate::db::User,
    post_type: &str,
    tags: &[i64],
) -> Result<ForumConfig, ApiError> {
    if channel.kind() != ChannelKind::Forum {
        return Err(crate::api::access::not_found());
    }
    let config = load(db, channel.id()).await?;
    let moderator = is_moderator(db, channel, user).await?;
    if !can_open(db, channel, user, &config, moderator).await? {
        return Err(if matches!(config.posting, ForumPosting::Moderators) {
            ApiError::perm("Only moderators can post here", "moderator")
        } else {
            ApiError::perm("Only some roles can post here", "post_roles")
        });
    }
    if post_type == "announcement" && !moderator {
        return Err(ApiError::perm(
            "Only moderators can post announcements",
            "moderator",
        ));
    }
    if !config.types.iter().any(|t| t.kind == post_type) {
        return Err(ApiError::invalid(
            "This post type is off in this forum",
            "type",
        ));
    }
    if tags.len() > 5 {
        return Err(ApiError::invalid("Too many tags", "tags"));
    }
    if config.require_tag && tags.is_empty() {
        return Err(ApiError::invalid("Pick at least one tag", "tags"));
    }
    let mut unique = std::collections::HashSet::new();
    for tag in tags {
        if !unique.insert(*tag) {
            return Err(ApiError::invalid("Pick each tag once", "tags"));
        }
        let row = sqlx::query("SELECT moderated FROM forum_tags WHERE id = $1 AND channel_id = $2")
            .bind(*tag)
            .bind(channel.id())
            .fetch_optional(db)
            .await?;
        let Some(row) = row else {
            return Err(ApiError::invalid("Unknown tag", "tags"));
        };
        if row.try_get::<i64, _>(0)? != 0 && !moderator {
            return Err(ApiError::perm("Only moderators can use this tag", "tags"));
        }
    }
    Ok(config)
}

/// Apply the state gate to a reply sent through the ordinary thread endpoint.
/// Forum replies remain normal `messages` rows, so this check belongs beside
/// the shared thread resolver rather than in a second message model.
pub(crate) async fn reply_gate(
    db: &Db,
    channel: &ResolvedChannel,
    user: &crate::db::User,
    root_id: i64,
) -> Result<(), ApiError> {
    if channel.kind() != ChannelKind::Forum {
        return Ok(());
    }
    let row = sqlx::query(
        "SELECT closed_at, locked_at, slowmode_seconds FROM forum_posts WHERE message_id = $1 AND channel_id = $2",
    )
    .bind(root_id)
    .bind(channel.id())
    .fetch_optional(db)
    .await?
    .ok_or_else(crate::api::access::not_found)?;
    if (row.try_get::<Option<i64>, _>(0)?.is_some() || row.try_get::<Option<i64>, _>(1)?.is_some())
        && !is_moderator(db, channel, user).await?
    {
        if row.try_get::<Option<i64>, _>(1)?.is_some() {
            return Err(ApiError::perm("This post is locked", "locked"));
        }
        return Err(ApiError::perm("This post is closed", "closed"));
    }
    let seconds: i64 = row.try_get(2)?;
    if seconds > 0
        && !channel
            .member_rights(db)
            .await?
            .holds(crate::api::access::perms::held::BYPASS_SLOWMODE)
    {
        let last = sqlx::query_scalar::<_,i64>(
            "SELECT created_at FROM messages WHERE thread_root_id=$1 AND channel_id=$2 AND author=$3 ORDER BY id DESC LIMIT 1"
        ).bind(root_id).bind(channel.key()).bind(&user.username).fetch_optional(db).await?;
        if let Some(wait) = last.map(|at| at + seconds - now()).filter(|n| *n > 0) {
            return Err(ApiError::slowmode(wait.unsigned_abs()));
        }
    }
    Ok(())
}

pub(super) async fn stored(conn: &mut AnyConnection, id: i64) -> Result<ForumConfig, ApiError> {
    let raw =
        sqlx::query_scalar::<_, String>("SELECT config FROM forum_settings WHERE channel_id = $1")
            .bind(id)
            .fetch_optional(conn)
            .await?;
    match raw {
        Some(text) => {
            serde_json::from_str(&text).map_err(|_| ApiError::internal("Invalid forum settings"))
        }
        None => Ok(ForumConfig::default()),
    }
}

pub(crate) async fn load(db: &Db, id: i64) -> Result<ForumConfig, ApiError> {
    let mut conn = db.acquire().await?;
    let mut config = stored(&mut conn, id).await?;
    drop(conn);
    config.tags = tags_for(db, id).await?;
    Ok(config)
}

fn without_tags(c: &ForumConfig) -> Result<String, ApiError> {
    let mut value =
        serde_json::to_value(c).map_err(|_| ApiError::internal("Invalid forum settings"))?;
    value.as_object_mut().map(|object| object.remove("tags"));
    serde_json::to_string(&value).map_err(|_| ApiError::internal("Invalid forum settings"))
}

#[utoipa::path(
    get,
    path = "/api/v1/channels/{id}/forum",
    operation_id = "forum_get",
    summary = "Get forum configuration",
    description = "Return the hosted forum configuration for a channel visible to the signed-in user.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id")),
    responses((status = 200, description = "The current forum configuration", body = ForumConfig), (status = 404, description = "Forum not found")),
    security((), ("bearer" = []))
)]
pub async fn get(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    Path(id): Path<i64>,
    headers: HeaderMap,
) -> Result<Json<ForumConfig>, ApiError> {
    readable_channel(
        &state.db,
        id,
        user.as_ref(),
        &Proof::headers(&headers, &state.limits),
    )
    .await?;
    Ok(Json(load(&state.db, id).await?))
}

#[utoipa::path(
    patch,
    path = "/api/v1/channels/{id}/forum",
    operation_id = "forum_patch",
    summary = "Update forum configuration",
    description = "Replace the mutable hosted forum settings when the supplied version is current.",
    tag = "Forums",
    params(("id" = i64, Path, description = "Forum channel id")),
    request_body = ForumConfigPatch,
    responses((status = 200, description = "The updated forum configuration", body = ForumConfig), (status = 409, description = "Stale forum settings")),
    security(("bearer" = []))
)]
pub async fn patch(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<ForumConfigPatch>,
) -> Result<Json<ForumConfig>, ApiError> {
    let channel = forum_channel(&state.db, id, &user).await?;
    channel.manage(&state.db).await?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    crate::db::lock_server(&mut tx, channel.server().name()).await?;
    let mut current = stored(&mut tx, id).await?;
    let previous_mode = current.votes;
    if current.version != req.version {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Forum settings changed. Reload and try again",
        ));
    }
    macro_rules! set {
        ($field:ident) => {
            if let Some(value) = req.$field {
                current.$field = value;
            }
        };
    }
    set!(guidelines);
    set!(layout);
    set!(sort);
    set!(require_tag);
    set!(votes);
    set!(default_reaction);
    set!(types);
    set!(default_type);
    set!(posting);
    set!(post_roles);
    set!(reply_slowmode);
    set!(archive_after);
    set!(close_solved_after);
    set!(hide_downloads);
    set!(auto_follow);
    if matches!(current.votes, ForumVotes::Off)
        && matches!(current.sort, ForumSort::Hot | ForumSort::Top)
    {
        current.sort = ForumSort::Activity;
    }
    validate(&current)?;
    if !current.post_roles.is_empty() {
        let roles = sqlx::query_scalar::<_, i64>("SELECT id FROM roles WHERE server=$1")
            .bind(channel.server().key())
            .fetch_all(&mut *tx)
            .await?;
        if !current.post_roles.iter().all(|r| roles.contains(r)) {
            return Err(ApiError::invalid(
                "Choose roles from this server",
                "post_roles",
            ));
        }
    }
    if matches!(previous_mode, ForumVotes::Updown) && !matches!(current.votes, ForumVotes::Updown)
        || !matches!(previous_mode, ForumVotes::Updown)
            && matches!(current.votes, ForumVotes::Updown)
    {
        super::interactions::mode_changed(&mut tx, id, current.votes).await?;
    }
    current.version += 1;
    let json = without_tags(&current)?;
    sqlx::query("INSERT INTO forum_settings(channel_id, config, updated_at) VALUES($1, $2, $3) ON CONFLICT(channel_id) DO UPDATE SET config = excluded.config, updated_at = excluded.updated_at")
        .bind(id)
        .bind(json)
        .bind(now())
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(load(&state.db, id).await?))
}
