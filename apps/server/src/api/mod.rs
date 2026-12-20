pub mod access;
pub mod account_deletion;
pub mod admin;
pub mod admin_cli;
pub mod admin_users;
pub mod alt_text;
pub mod announcements;
pub(crate) mod applications;
pub mod audit;
pub mod auth;
pub(crate) mod auto_posts;
pub(crate) mod automations;
pub mod avatars;
pub mod bans;
pub mod blocks;
pub mod brand;
pub mod bridge;
pub mod budget;
pub mod bulk_delete;
pub mod categories;
pub mod commands;
pub mod config_shares;
pub mod controls;
pub mod device_move;
pub(crate) mod disappearing;
pub mod dms;
pub mod e2ee;
pub mod embeds;
pub mod encryption;
pub mod error;
pub mod features;
pub(crate) mod follows;
pub mod form_heads;
pub(crate) mod forward_auth;
pub mod friends;
pub mod gifs;
pub(crate) mod grants;
pub mod guest_chat;
pub mod guest_switch;
pub mod guest_voice;
pub mod health;
pub mod inbox;
pub mod instance;
pub mod instance_audit;
pub(crate) mod invites_pause;
pub mod join_modes;
pub mod link_previews;
pub mod lookup;
pub mod media;
pub mod media_cookie;
pub mod member_search;
pub mod messages;
pub(crate) mod metrics;
pub mod names;
pub(crate) mod network;
pub mod network_caps;
pub mod notices;
pub mod oauth;
pub mod oidc;
pub(crate) mod onboarding;
pub mod openapi;
pub mod p2p_backup;
pub mod p2p_identity;
pub mod p2p_listings;
pub mod passwords;
pub(crate) mod pending;
pub mod pings;
pub mod pins;
pub mod place_features;
pub mod place_locations;
pub mod policy;
pub mod polls;
pub mod presence;
pub mod presses;
pub mod preview_images;
pub mod profiles;
pub mod push;
pub mod rare;
pub mod reactions;
pub mod reauth;
pub mod recovery;
pub mod reminders;
pub mod reports;
pub mod rich_embeds;
pub mod room_guests;
pub mod rooms;
pub mod scheduled;
pub mod scim;
pub mod seal;
pub mod sealed;
pub mod search_limits;
pub mod separators;
pub mod server_about;
pub mod server_preview;
pub mod servers;
pub mod sessions;
pub mod staff_audit;
pub mod system_messages;
pub mod temp_passwords;
pub mod text;
pub mod threads;
pub mod tickets;
pub mod timeouts;
pub(crate) mod tokens;
pub mod trust;
pub mod two_factor;
pub mod upload_expiry;
pub mod users;
pub(crate) mod visitors;
pub mod webhooks;
pub mod widgets;

use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;
use tokio::time::Instant;

use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
pub(crate) use rchat_profanity::{
    is_profane, is_profane_file_name, is_profane_file_name_strict, is_profane_strict,
};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::any::AnyRow;
use utoipa::ToSchema;

use crate::api::access::subjects::{Level, ProfileChoices};
use crate::api::controls::Control;
pub use crate::api::error::{
    ApiError, ApiErrorBody, Problem, Reason, ReasonKind, SERVER_BUSY, SERVER_ERROR,
};
use crate::api::features::{Feature, Registration};
use crate::api::policy::{Builtin, DmCreation, PowWho, ServerCreation, ServerJoining, TempChange};
pub use crate::api::separators::{CategoryStyle, SeparatorStyle};
use crate::config::Roles;
use crate::db::{
    AvatarKind, ChannelKind, Db, MediaKind, ReplyPreference, User, get_user, pool_key,
};
use crate::limits::http;
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

/// Generic success response.
#[derive(Serialize, ToSchema)]
pub struct OkResp {
    /// Always `true`.
    #[schema(example = true)]
    ok: bool,
}

pub(crate) fn ok() -> axum::Json<OkResp> {
    axum::Json(OkResp { ok: true })
}

/// A gate result with denials as `None`, so callers can answer them their own way. Server
/// errors stay errors.
pub(crate) fn allowed<T>(res: Result<T, ApiError>) -> Result<Option<T>, ApiError> {
    match res {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.failed() => Err(e),
        Err(_) => Ok(None),
    }
}

/// A user as shown next to messages and in lists. A deleted account still appears, as its
/// username on a grey color avatar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct UserRef {
    /// Lowercase username, the user's unique key.
    #[schema(example = "alice")]
    pub username: String,
    /// The name shown for the user: the username as registered until they change it.
    #[schema(example = "Alice")]
    pub display_name: String,
    /// How the avatar is drawn.
    pub avatar_kind: AvatarKind,
    /// Avatar color as lowercase `#rrggbb` when `avatar_kind` is `color`. For identicons it is
    /// the chosen background color, or `null` for the default background.
    #[schema(example = "#4caf50")]
    pub avatar_color: Option<String>,
    /// The id of the user's uploaded profile picture, served at
    /// `GET /api/v1/avatars/{id}/{size}`; `null` without one. The avatar of `avatar_kind` is
    /// what shows until the picture has loaded, and when it is not shown.
    #[serde(default)]
    #[schema(example = "0123456789abcdef0123456789abcdef")]
    pub avatar_image: Option<String>,
    /// How the user asks to be answered: `mention` to be pinged by replies to their messages,
    /// `no_mention` to be answered without a ping. Absent without a preference. A reply still
    /// pings or not as its sender chose (`mention_reply`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = ReplyPreference, required = false)]
    pub reply_preference: Option<ReplyPreference>,
}

impl UserRef {
    pub fn from_user(user: &User) -> UserRef {
        UserRef {
            username: user.username.clone(),
            display_name: user.display_name.clone(),
            avatar_kind: user.avatar_kind,
            avatar_color: user.avatar_color.clone(),
            avatar_image: user.avatar_image.clone(),
            reply_preference: user.reply_preference,
        }
    }
}

pub fn missing_user(username: &str) -> UserRef {
    if let Some(tag) = username.strip_prefix("@guest:").and_then(|s| s.get(..4)) {
        return UserRef {
            username: username.into(),
            display_name: format!("Guest {tag}"),
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            avatar_image: None,
            reply_preference: None,
        };
    }
    UserRef {
        username: username.to_string(),
        display_name: username.to_string(),
        avatar_kind: AvatarKind::Color,
        avatar_color: Some("#9e9e9e".to_string()),
        avatar_image: None,
        reply_preference: None,
    }
}

pub async fn user_ref(db: &Db, username: &str) -> UserRef {
    match get_user(db, username).await {
        Ok(Some(user)) => UserRef::from_user(&user),
        _ => missing_user(username),
    }
}

pub(crate) fn placeholders(first: usize, count: usize) -> String {
    (first..first + count)
        .map(|n| format!("${n}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn row_user_ref(r: &sqlx::any::AnyRow) -> sqlx::Result<UserRef> {
    Ok(UserRef {
        username: r.try_get(0)?,
        display_name: r.try_get(1)?,
        avatar_kind: AvatarKind::parse(&r.try_get::<String, _>(2)?)?,
        avatar_color: r.try_get(3)?,
        avatar_image: r.try_get(4)?,
        reply_preference: ReplyPreference::of_row(r)?,
    })
}

pub async fn user_refs(db: &Db, names: &[String]) -> HashMap<String, UserRef> {
    let mut keys: Vec<String> = names.iter().map(|n| n.to_lowercase()).collect();
    keys.sort();
    keys.dedup();
    let mut found: HashMap<String, UserRef> = HashMap::with_capacity(keys.len());
    let hooks: Vec<i64> = keys.iter().filter_map(|k| webhooks::hook_of(k)).collect();
    if !hooks.is_empty() {
        found.extend(webhooks::current_refs(db, &hooks).await);
        keys.retain(|k| webhooks::hook_of(k).is_none());
    }
    let autos: Vec<i64> = keys
        .iter()
        .filter_map(|k| crate::automations::automation_of(k))
        .collect();
    if !autos.is_empty() {
        found.extend(crate::automations::current_refs(db, &autos).await);
        keys.retain(|k| crate::automations::automation_of(k).is_none());
    }
    for chunk in keys.chunks(500) {
        let sql = format!(
            "SELECT username, display_name, avatar_kind, avatar_color, avatar_image, reply_preference FROM users WHERE username IN ({})",
            placeholders(1, chunk.len())
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
        for key in chunk {
            query = query.bind(key);
        }
        if let Ok(rows) = query.fetch_all(db).await {
            for user in rows.iter().filter_map(|r| row_user_ref(r).ok()) {
                found.insert(user.username.clone(), user);
            }
        }
    }
    names
        .iter()
        .map(|name| {
            let user = match found.get(&name.to_lowercase()) {
                Some(user) => user.clone(),
                None => missing_user(name),
            };
            (name.clone(), user)
        })
        .collect()
}

pub(crate) fn user_from(refs: &HashMap<String, UserRef>, username: &str) -> UserRef {
    match refs.get(username) {
        Some(user) => user.clone(),
        None => missing_user(username),
    }
}

pub const LIST_PAGE: i64 = 50;
pub const LIST_MAX: i64 = 100;

pub(crate) fn unique_capped<I: IntoIterator<Item = String>>(items: I) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items.into_iter().filter(|s| !s.is_empty()) {
        if out.len() == LIST_MAX as usize {
            break;
        }
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

pub(crate) fn split_list(raw: &str) -> Vec<String> {
    unique_capped(raw.split(',').map(|s| s.trim().to_string()))
}

pub const NEXT_CURSOR: &str = "x-next-cursor";

pub const CORS_REQUEST_HEADERS: [&str; 19] = [
    "x-rchat-client",
    "content-type",
    "authorization",
    "accept",
    "upgrade",
    "connection",
    "sec-websocket-key",
    "sec-websocket-version",
    "sec-websocket-protocol",
    "x-guest-grant",
    "x-guest-session",
    "x-invite-password",
    "x-subject-binding",
    "x-trust-token",
    "x-trust-client",
    "if-none-match",
    audit::REASON_HEADER,
    BACKGROUND,
    staff_audit::REASON_HEADER,
];

pub const CORS_RESPONSE_HEADERS: [&str; 8] = [
    NEXT_CURSOR,
    "retry-after",
    "x-trust-required",
    "x-trust-remaining",
    "x-trust-renew",
    "date",
    "etag",
    "x-backup-version",
];

pub(crate) fn encode_cursor(parts: &[&str]) -> String {
    hex::encode(parts.join("\u{1f}"))
}

pub(crate) fn decode_cursor(raw: &str, count: usize) -> Result<Vec<String>, ApiError> {
    let invalid = || ApiError::invalid("Invalid cursor", "cursor");
    let bytes = hex::decode(raw.trim()).map_err(|_| invalid())?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    let parts: Vec<String> = text.split('\u{1f}').map(str::to_string).collect();
    match parts.len() == count {
        true => Ok(parts),
        false => Err(invalid()),
    }
}

pub(crate) fn cursor_int(part: &str) -> Result<i64, ApiError> {
    part.parse()
        .map_err(|_| ApiError::invalid("Invalid cursor", "cursor"))
}

pub struct Paged<T>(pub Vec<T>, pub Option<String>);

impl<T: Serialize> IntoResponse for Paged<T> {
    fn into_response(self) -> Response {
        let Paged(items, next) = self;
        let mut res = axum::Json(items).into_response();
        if let Some(cursor) = next
            && let Ok(value) = header::HeaderValue::from_str(&cursor)
        {
            res.headers_mut().insert(NEXT_CURSOR, value);
        }
        res
    }
}

pub(crate) const OFFSET_MAX: i64 = 1_000_000;

pub(crate) fn page_bounds(offset: Option<i64>, limit: Option<i64>) -> (i64, i64) {
    (
        offset.unwrap_or(0).clamp(0, OFFSET_MAX),
        limit.unwrap_or(LIST_PAGE).clamp(1, LIST_MAX),
    )
}

/// A server the signed-in user is a member of.
#[derive(Clone, Serialize, ToSchema)]
pub struct ServerSummary {
    /// The description for the member's card, when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = String, required = false)]
    pub description: Option<String>,
    /// The server's preview for this member, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = server_preview::MemberPreview, required = false)]
    pub preview: Option<server_preview::MemberPreview>,
    /// Lowercase server name, the server's unique key used in URLs.
    #[schema(example = "rustaceans")]
    pub name: String,
    /// The name in its original casing.
    #[schema(example = "Rustaceans")]
    pub display_name: String,
    /// Username of the creator; `null` for the built-in `rchat` server, for a server a site
    /// admin made for someone, and once the creator's account is deleted.
    pub creator: Option<String>,
    /// Whether the signed-in user is an admin of this server.
    pub is_admin: bool,
    /// Background of the server-name header above the channel list as `#rrggbb`; `null`
    /// uses the theme color.
    pub banner_color: Option<String>,
    /// Color of the server name in that header as `#rrggbb`; `null` uses the theme color.
    pub name_color: Option<String>,
    /// How the server's icon is drawn (see `ServerSummaryLite`).
    pub icon_kind: server_about::IconKind,
    /// The id of the server's uploaded picture, served at `GET /api/v1/avatars/{id}/{size}`;
    /// `null` without one. The icon of `icon_kind` shows until it has loaded and where pictures
    /// are not shown. Set with `PUT /api/v1/servers/{name}/icon`.
    #[serde(default)]
    pub icon_image: Option<String>,
    /// When your timeout in this server ends (unix seconds), while you are timed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out_until: Option<i64>,
    /// Seconds left of that timeout when the response was made (count down from this, so a
    /// device clock that is off does not matter).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out_remaining: Option<i64>,
    /// What members may set in their server profile: `all`, `no_names` or `off`.
    pub profiles_mode: profiles::ProfilesMode,
    /// The server shows every connected member online, whatever their own status setting: its
    /// `appear_offline` feature is off. Absent otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shows_everyone: bool,
}

/// Public facts about a server, without membership details.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct ServerSummaryLite {
    /// Lowercase server name, the server's unique key used in URLs.
    #[schema(example = "rustaceans")]
    pub name: String,
    /// The name in its original casing.
    #[schema(example = "Rustaceans")]
    pub display_name: String,
    /// Username of the creator; `null` for the built-in `rchat` server, for a server a site
    /// admin made for someone, and once the creator's account is deleted.
    pub creator: Option<String>,
    /// Whether joining (or viewing as a non-member) needs the server password.
    pub has_password: bool,
    /// Background of the server-name header above the channel list as `#rrggbb`; `null`
    /// uses the theme color.
    #[serde(default)]
    pub banner_color: Option<String>,
    /// Color of the server name in that header as `#rrggbb`; `null` uses the theme color.
    #[serde(default)]
    pub name_color: Option<String>,
    /// "Anyone can read this server": `true` lets people who aren't members read it by its
    /// name, `false` never does, `null` follows the instance (readable while the server has no
    /// password and `server_joining` is `everyone`). Nobody reads it while the instance's
    /// `public_reading` is off.
    #[serde(default)]
    pub public_read: Option<bool>,
    /// "Guests can use voice": `false` keeps people without an account out of the server's
    /// voice channels. Accounts are not affected.
    #[serde(default)]
    pub guest_voice: bool,
    /// Server opt-in for guest text messages.
    #[serde(default)]
    pub guest_chat: bool,
    /// "Members can be seen by people outside this server": `true` (the default) lets people
    /// who can open the server without being a member see its member list and its members'
    /// profiles and find them by name through it; `false` shows them only to members (and the
    /// member list to instance staff), and people outside the server get none of its `join`
    /// and `leave` messages. A member whose own choice is `everyone` still shows their profile
    /// and is found by name, but not as a member of this server.
    #[serde(default = "yes")]
    pub members_visible: bool,
    /// "Allow members to view the member list" off: only members with Manage server, Manage
    /// roles or Kick and ban (and instance staff) see who is in the server, their presence and
    /// mention suggestions. While `false`, View members (34359738368) decides, per channel.
    #[serde(default)]
    pub hide_members: bool,
    /// How people join: `name` (anyone who knows its name), `invite` (with an invite link, or
    /// a password the managers made), `password` (its name and its password) or `closed`
    /// (nobody new). `has_password` is `true` for every mode but `name`.
    #[serde(default)]
    pub join_mode: join_modes::JoinMode,
    /// Whether server search lists it for people who aren't members, while anyone can read it
    /// by its name. Only servers people join by name (`name` and `password`) are ever listed.
    #[serde(default = "yes")]
    pub listed: bool,
    /// What members may set in their server profile: `all`, `no_names` or `off`.
    #[serde(default)]
    pub profiles_mode: profiles::ProfilesMode,
    /// What the server is about: plain text, at most 300 characters; `null` without one.
    #[serde(default)]
    pub description: Option<String>,
    /// How its icon is drawn: `letter` (the first letter of its name, the default) or
    /// `identicon` (a pattern made from its key), on its `banner_color` when it has one.
    #[serde(default)]
    pub icon_kind: server_about::IconKind,
    /// The id of the server's uploaded picture, served at `GET /api/v1/avatars/{id}/{size}`;
    /// `null` without one. The icon of `icon_kind` shows until it has loaded and where pictures
    /// are not shown. Set with `PUT /api/v1/servers/{name}/icon`.
    #[serde(default)]
    pub icon_image: Option<String>,
    /// The server's explicit feature choices: features its managers turned on or off here
    /// (`PATCH /api/v1/servers/{name}/features`), with `server_profiles` and the guest opt-ins
    /// read from their own settings. A feature not listed follows its default. Older servers
    /// send none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<access::switches::FeatureChoice>,
    /// Whether new messages of the server are stored encrypted with a key this site keeps
    /// (this is not end-to-end encryption), and whether the site requires it. Set with
    /// `PATCH /api/v1/servers/{name}`. Older servers send nothing, which reads as off.
    pub seal: seal::SealView,
    /// Invites are paused: nobody new joins by themselves, by any way in, until `until`.
    /// Absent while they aren't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = JoinPause, required = false)]
    pub joins_paused: Option<JoinPause>,
    /// Moderators need two-factor authentication in this hosted server.
    #[serde(default)]
    pub mod_totp: bool,
}

/// A pause of a server's invites.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct JoinPause {
    /// When it ends, Unix seconds; `null` until a manager resumes invites.
    #[schema(required)]
    pub until: Option<i64>,
}

impl JoinPause {
    fn active(at: Option<i64>, until: Option<i64>, t: i64) -> Option<Self> {
        rchat_place::invites::paused(at, until, t).then_some(Self { until })
    }

    fn refusal(&self) -> ApiError {
        ApiError::locked_by(
            "This server isn't accepting new members right now",
            "paused",
            self.until,
        )
    }
}

/// A channel in a server.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Channel {
    /// Channel id, unique across the instance.
    pub id: i64,
    /// Channel name, unique within the server, at most 100 characters.
    #[schema(example = "general")]
    pub name: String,
    /// Text or voice.
    pub kind: ChannelKind,
    /// Minimum seconds between two messages from the same member, 0 (off) to 21600; members
    /// with Bypass slow mode in the channel (Manage channels passes it) are exempt.
    pub slowmode_seconds: i64,
    /// Seconds until new messages in this channel disappear. The shortest active
    /// channel or sender role timer wins. Omitted when off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, required = false)]
    pub disappear_seconds: Option<i64>,
    /// People allowed in this voice channel. Zero leaves the site room limit in effect.
    #[serde(default)]
    pub user_limit: i64,
    /// Whether members, guests and chat widgets may post new messages in this channel.
    #[serde(default = "yes")]
    pub member_posts: bool,
    /// Whether people can publish this text channel's messages to its followers.
    #[serde(default)]
    pub announcement: bool,
    /// Whether new top-level member and webhook posts publish automatically.
    #[serde(default)]
    pub auto_publish: bool,
    /// Local maximum of followed channels. An omitted maximum inherits the site limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, minimum = 0)]
    pub follows_max: Option<i64>,
    /// Subscription counts visible to managers of the destination channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = follows::FollowCounts, required = false)]
    pub follows: Option<follows::FollowCounts>,
    /// Current subscriptions of this announcement channel, visible to its channel managers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, required = false)]
    pub followers: Option<i64>,
    /// Only the roles and members a rule allows View channels, and people who manage channels,
    /// can see it.
    #[serde(default)]
    pub restrict_view: bool,
    /// Only the roles and members a rule allows to send, and people who manage channels, can
    /// send in it.
    #[serde(default)]
    pub restrict_send: bool,
    /// Shared sensitive-content label. Defaults to false.
    #[serde(default)]
    pub sensitive: bool,
    /// New messages in this channel may contain text only.
    #[serde(default)]
    pub text_only: bool,
    /// Features this channel explicitly turned on or off. Missing choices follow server and site settings.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<crate::api::access::switches::FeatureChoice>,
    /// The permission bits the caller holds in this channel (the bits of `ChannelPerm.allow`).
    /// Only in `ServerDetail.channels`; events leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_perms: Option<i64>,
    /// Channel topic: plain text, links are shown as links. At most 1024 characters, no
    /// control characters other than newlines; `null` when the channel has none.
    #[serde(default)]
    pub topic: Option<String>,
    /// Id of the category the channel is listed under; `null` lists it above all categories.
    #[serde(default)]
    pub category_id: Option<i64>,
    /// Sort key within its category (or among channels without one): ascending, then by `id`.
    /// Counted over the channels the caller can see, so it has no gaps.
    #[serde(default)]
    pub position: i64,
    /// The channel's permission rules copy its category's: changes to the category's rules
    /// reach it too (see `PUT /api/v1/categories/{id}/perms`). Editing one of its own rules, or
    /// moving it to another category, ends that.
    #[serde(default)]
    pub perm_sync: bool,
}

/// A channel category: a named, collapsible group of text and voice channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Category {
    /// Category id, unique across the instance.
    pub id: i64,
    /// Category name, at most 100 characters.
    #[schema(example = "Games")]
    pub name: String,
    /// Sort key: categories are listed by ascending `position`, then by `id`. Counted over the
    /// categories the caller gets.
    pub position: i64,
    /// How its header is drawn.
    #[serde(default)]
    pub style: CategoryStyle,
}

/// A category in a channel layout, with its channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct LayoutCategory {
    /// Category id.
    pub id: i64,
    /// Category name.
    pub name: String,
    /// How its header is drawn.
    #[serde(default)]
    pub style: CategoryStyle,
    /// Ids of the category's channels, top first.
    pub channels: Vec<i64>,
}

/// A decorative separator in a channel list: a line with an optional label between channels.
/// It is not a channel: it has no messages, voice or permissions of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Separator {
    /// Separator id, unique across the instance.
    pub id: i64,
    /// Text on the line, exactly as written: at most 100 characters, empty for a bare line.
    #[schema(example = "updates")]
    pub label: String,
    /// How the line is drawn.
    #[serde(default)]
    #[schema(required = true)]
    pub style: SeparatorStyle,
    /// Id of the category it is listed in; `null` lists it among the channels without one.
    #[serde(default)]
    pub category_id: Option<i64>,
    /// How many channels of its list are above it, counting the channels the caller can see.
    /// Separators with the same `after` keep the order they have in their list.
    #[serde(default)]
    #[schema(required = true)]
    pub after: i64,
}

/// The order of a server's channel list: channels without a category first, then each
/// category with its channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct ChannelLayout {
    /// Layout version. For people who manage channels, every change through the layout,
    /// category or separator endpoints, and creating or deleting a channel, raises it; send it
    /// back when reordering. Everyone else gets a value that changes only when the part of the
    /// layout they can see changes.
    pub version: i64,
    /// Ids of channels without a category, top first.
    pub uncategorized: Vec<i64>,
    /// Categories, top first.
    pub categories: Vec<LayoutCategory>,
    /// Separators in list order: those without a category first, then those of each category
    /// in category order. Separators of categories left out are left out too.
    #[serde(default)]
    pub separators: Vec<Separator>,
}

/// A server role.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Role {
    /// This role grants permissions only to members with two-factor authentication.
    #[serde(default)]
    pub requires_totp: bool,
    /// Role id, unique across the instance.
    pub id: i64,
    /// Role name, at most 100 characters.
    #[schema(example = "Moderator")]
    pub name: String,
    /// Name color as `#rrggbb`.
    #[schema(example = "#e91e63")]
    pub color: String,
    /// Permission bits of the role: 1 Manage channels, 2 Manage messages (delete messages of
    /// others and close their polls), 4 Kick, 8 Delete server, 16 Manage admins,
    /// 32 Mention everyone and roles (`@everyone`, `@here` and every role), 64 View audit log,
    /// 128 Timeout members, 256 Manage webhooks, 512 Manage reports (see and act on reports in the
    /// server), 1024 Move members (can join a full voice channel), 4096 Manage server settings,
    /// 8192 Manage invites, 16384 Manage roles, 32768 Assign roles, 65536 Reset server profiles
    /// (clear and lock the server profile of another member), 536870912 Pin messages,
    /// 1073741824 Bypass slow mode, 8589934592 Ban members.
    /// A role can also hold the bits everyone can hold (see
    /// `PATCH /api/v1/servers/{name}/everyone`).
    #[schema(example = 6)]
    pub perms: i64,
    /// Anyone who can send in a channel may mention the role with `@name`. Otherwise only members
    /// with the Mention everyone permission can.
    pub mentionable: bool,
    /// Place in the server's role order: a higher position ranks higher, and between two roles
    /// at one position the one with the lower id. A member ranks by the highest role they hold.
    pub position: i64,
    /// Place in the order roles show in (the display order): a role shows at its display
    /// position, or at its `position` when this is `null`, and roles at one place show in role
    /// order. A member's name takes the color of the first role they hold in display order that
    /// has `color_names`, and the icon of the first one with an icon.
    pub display_position: Option<i64>,
    /// Members whose first role in display order with `hoist` is this one show in a group of
    /// their own in the member list. Only the first 10 such roles in display order form groups.
    pub hoist: bool,
    /// One emoji shown after the names of its members (for example U+1F6E1 U+FE0F, shield), or
    /// `null`.
    pub icon: Option<String>,
    /// The role colors the names of its members.
    pub color_names: bool,
    /// Seconds until new messages by members of this role disappear. The shortest active
    /// channel or sender role timer wins. Omitted when off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, required = false)]
    pub disappear_seconds: Option<i64>,
}

/// Roles the caller can't edit, delete or assign because of who holds them or of the channel
/// permission rules that name them. Every list is empty unless the caller has Manage roles or
/// Assign roles.
#[derive(Clone, Default, Serialize, ToSchema)]
pub struct RoleLimits {
    /// Roles you can't edit, delete, give or take away because they do not rank below your
    /// highest role. While the role order is unconfirmed (`ServerDetail.roles_order_confirmed`),
    /// also the roles held by another member whose server permissions are not a strict subset
    /// of yours: you can't edit or delete those.
    pub held_above: Vec<i64>,
    /// Roles whose channel permission rules allow something you don't hold in that channel. You
    /// can't assign them. With Manage channels only the moderation permissions of a channel
    /// (Manage messages, Mention everyone, Pin messages) can be missing.
    pub channel_grants: Vec<i64>,
    /// Roles with a channel permission rule that denies something the channel gives everyone who
    /// views it. Deleting one or taking it away from anyone, yourself included, would widen
    /// access, so it needs Manage channels. Always empty when you have Manage channels.
    pub channel_denies: Vec<i64>,
}

/// How a rule for one member combines with the rules of their roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PermMode {
    /// The member's rule is applied after their roles' rules and wins over them.
    Override,
    /// The member's rule joins their roles' rules: an allow on any of them wins over a deny.
    Merge,
}

/// One permission rule on a channel. A member starts from what everyone holds in the server and
/// their roles add. The `everyone` rule applies first, then the channel's `restrict_view` and
/// `restrict_send` take View channels and the sending permissions away, then the rules of the
/// member's roles (an allow on any role wins over a deny on another), then the member's own rule.
/// Members with Manage channels keep every permission everyone can hold, and admins keep their
/// moderation permissions. Without View channels a member holds nothing in the channel. A role
/// rule that denies something only holds while the member keeps the role: leaving the server
/// drops every role, so a member can lose a deny by leaving and rejoining.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct ChannelPerm {
    /// Who the rule applies to: `everyone`, `u:<username>` for a user or `r:<role id>` for a
    /// role.
    #[schema(example = "r:12")]
    pub subject: String,
    /// The subject can see the channel. Without it the other flags grant nothing.
    pub can_view: bool,
    /// The subject can send messages in the channel.
    pub can_send: bool,
    /// The subject can read messages sent before now.
    pub can_read_history: bool,
    /// Permission bits the rule allows: 2 Manage messages, 32 Mention everyone, 1024 Move members,
    /// 131072 View channels, 262144 Send messages, 524288 Read history, 1048576 Add reactions, 2097152 Attach
    /// files, 4194304 Embed links, 8388608 Create polls, 16777216 Start threads, 33554432 Connect,
    /// 67108864 Speak, 134217728 Video, 536870912 Pin messages and 1073741824 Bypass slow mode.
    /// A rule stored with the three flags alone reports the bits they stand for: `can_send`
    /// covers Send messages, Add reactions, Attach files, Embed links, Create polls and Start
    /// threads.
    pub allow: i64,
    /// Permission bits the rule denies.
    pub deny: i64,
    /// How a `u:` rule combines with the member's roles. A `u:` rule stored with the three
    /// flags alone is `merge`.
    pub mode: PermMode,
}

/// A server member: the user's `UserRef` fields plus their standing in the server.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Member {
    /// The user, flattened into this object.
    #[serde(flatten)]
    pub user: UserRef,
    /// Whether the member is a server admin.
    pub is_admin: bool,
    /// Whether the member created the server.
    pub is_creator: bool,
    /// Whether the member is online right now: signed in with at least one open connection,
    /// whatever server or page they have open. Members who chose to appear offline are always
    /// `false`.
    pub online: bool,
    /// Admin permission bits (see `Role.perms`). For an admin, 0 means every permission and
    /// any other value is the granted subset; always 0 for non-admins, whose permissions come
    /// from their roles.
    pub perms: i64,
    /// Ids of the server roles assigned to the member.
    pub role_ids: Vec<i64>,
    /// The extra password the member joined with. Only in `GET /api/v1/servers/{name}/members`
    /// and `GET /api/v1/servers/{name}/members/search` for callers with the Manage invites
    /// permission, and only for members who joined with an extra password that is still
    /// listed; absent otherwise. It disappears once the password
    /// row is purged, 30 days after the password was revoked, expired or used up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_via: Option<JoinedVia>,
    /// Who made the invite link the member joined with (their username). Only for callers with
    /// the Manage invites permission, in the same lists as `joined_via`; it stays after the
    /// link is purged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by: Option<String>,
    /// The member's running timeout. Only in `GET /api/v1/servers/{name}/members` and `GET
    /// /api/v1/servers/{name}/members/search` for callers with the Timeout members permission;
    /// absent otherwise and when none is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<timeouts::MemberTimeout>,
    /// The name and avatar the member set for this server; absent when they use the account's,
    /// and while server profiles are off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<profiles::MemberLook>,
}

/// The extra server password a member joined with.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct JoinedVia {
    /// Id of the password.
    pub id: i64,
    /// Its label; `null` when it has none.
    pub label: Option<String>,
}

/// A server with its channels and roles.
#[derive(Clone, Serialize, ToSchema)]
pub struct ServerDetail {
    /// Permissions withheld from this viewer pending two-factor setup. Never shown for others.
    #[serde(default)]
    pub moderation_masked: i64,
    /// The server's preview for this member, if configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = server_preview::MemberPreview, required = false)]
    pub preview: Option<server_preview::MemberPreview>,
    /// Invites are paused until `until`; absent while they aren't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = JoinPause, required = false)]
    pub joins_paused: Option<JoinPause>,
    /// Moderators need two-factor authentication in this hosted server.
    #[serde(default)]
    pub mod_totp: bool,
    /// Lowercase server name, the server's unique key used in URLs.
    #[schema(example = "rustaceans")]
    pub name: String,
    /// The name in its original casing.
    #[schema(example = "Rustaceans")]
    pub display_name: String,
    /// Username of the creator; `null` for the built-in `rchat` server, for a server a site
    /// admin made for someone, and once the creator's account is deleted.
    pub creator: Option<String>,
    /// Whether joining (or viewing as a non-member) needs the server password.
    pub has_password: bool,
    /// Background of the server-name header above the channel list as `#rrggbb`; `null`
    /// uses the theme color.
    pub banner_color: Option<String>,
    /// Color of the server name in that header as `#rrggbb`; `null` uses the theme color.
    pub name_color: Option<String>,
    /// "Anyone can read this server": `true` lets people who aren't members read it by its
    /// name, `false` never does, `null` follows the instance (readable while the server has no
    /// password and `server_joining` is `everyone`). Nobody reads it while the instance's
    /// `public_reading` is off. Set with `PATCH /api/v1/servers/{name}`.
    pub public_read: Option<bool>,
    /// "Guests can use voice": `false` keeps people without an account out of the server's
    /// voice channels. New servers start with guest voice off. Set with
    /// `PATCH /api/v1/servers/{name}`.
    pub guest_voice: bool,
    /// Server opt-in for guest text messages.
    #[serde(default)]
    pub guest_chat: bool,
    /// "Members can be seen by people outside this server" (see `ServerSummaryLite`). Set with
    /// `PATCH /api/v1/servers/{name}`.
    pub members_visible: bool,
    /// Whether the server keeps its member list to its moderators (see `ServerSummaryLite`).
    /// Set with `PATCH /api/v1/servers/{name}`.
    pub hide_members: bool,
    /// How people join (see `ServerSummaryLite`). Set with `PATCH /api/v1/servers/{name}`.
    pub join_mode: join_modes::JoinMode,
    /// Whether server search lists it (see `ServerSummaryLite`). Set with
    /// `PATCH /api/v1/servers/{name}`.
    pub listed: bool,
    /// What the server is about (see `ServerSummaryLite`). Set with
    /// `PATCH /api/v1/servers/{name}`.
    pub description: Option<String>,
    /// How its icon is drawn (see `ServerSummaryLite`). Set with `PATCH /api/v1/servers/{name}`.
    pub icon_kind: server_about::IconKind,
    /// The id of the server's uploaded picture, served at `GET /api/v1/avatars/{id}/{size}`;
    /// `null` without one. The icon of `icon_kind` shows until it has loaded and where pictures
    /// are not shown. Set with `PUT /api/v1/servers/{name}/icon`.
    #[serde(default)]
    pub icon_image: Option<String>,
    /// The server's explicit feature choices (see `ServerSummaryLite`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<access::switches::FeatureChoice>,
    /// Whether new messages are stored encrypted (see `ServerSummaryLite`). Set with
    pub seal: seal::SealView,
    /// Channels the caller can see, in list order (see `category_id` and `position`). Channels
    /// where the caller lacks View channels are left out.
    pub channels: Vec<Channel>,
    /// Channel categories, ordered by `position`. Categories without a channel the caller can
    /// see are left out, unless the caller manages channels.
    pub categories: Vec<Category>,
    /// Decorative separators of the channel list, in list order (see `Separator.after`).
    /// Separators of categories left out are left out too.
    pub separators: Vec<Separator>,
    /// Version of the channel layout, for `PUT /api/v1/servers/{name}/layout` (see
    /// `ChannelLayout.version`).
    pub layout_version: i64,
    /// Ids of listed text channels where the caller, a member, can read but not send messages
    /// or add reactions (their own reactions can still be removed). Empty for non-members, who
    /// cannot send anywhere.
    pub read_only: Vec<i64>,
    /// Roles held by this caller, including when the member list is hidden.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub my_role_ids: Vec<i64>,
    /// Every role of the server, the highest in the role order first.
    pub roles: Vec<Role>,
    /// Version of the role order, for `PUT /api/v1/servers/{name}/roles/order` and
    /// `POST /api/v1/servers/{name}/roles/order/confirm`.
    pub roles_version: i64,
    /// Whether the role order decides who may moderate whom: you can kick, ban, time out or
    /// change the roles of a member only when you rank above them, and manage a role only when
    /// it ranks below your highest role. While `false`, moderating a member instead needs their
    /// server permissions to be a strict subset of yours, and editing or deleting a role also
    /// needs its permissions within yours and every other holder to be someone you could
    /// moderate. Anyone with Manage roles turns it on with
    /// `POST /api/v1/servers/{name}/roles/order/confirm`.
    pub roles_order_confirmed: bool,
    /// The permission bits every member holds (the bits of
    /// `PATCH /api/v1/servers/{name}/everyone`). Roles add to them.
    pub everyone_perms: i64,
    /// The permission bits the caller holds in the server: the bits of `Role.perms` and of
    /// `everyone_perms`. 0 for someone who is not a member.
    pub my_perms: i64,
    /// Roles the caller can't change even though the permission rules on `perms` allow it.
    pub role_limits: RoleLimits,
    /// Number of members.
    pub member_count: i64,
    /// When the server was made, unix seconds. Older servers send none.
    #[schema(required = false)]
    pub created_at: i64,
    /// Number of members of this server who are online right now (anywhere on the site).
    pub online_count: i64,
    /// What members may set in their server profile: `all`, `no_names` or `off`. Set with
    /// `PATCH /api/v1/servers/{name}`.
    pub profiles_mode: profiles::ProfilesMode,
    /// The caller's profile in this server; absent for non-members and while the
    /// `server_profiles` switch is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_profile: Option<profiles::ServerProfile>,
    /// How long files uploaded here stay (`PUT /api/v1/servers/{name}/upload_expiry`).
    pub upload_expiry: upload_expiry::UploadExpiry,
    /// Seconds a new file stays after upload, after the instance cap; `null` when files are kept
    /// until removed. While `limits.upload_kept_limited` of `GET /api/v1/instance` is true, a
    /// longer time only holds for a file that fits the kept space; else the file stays for
    /// `limits.media_retention_secs`.
    pub upload_ttl: Option<i64>,
    /// For a member who isn't let in yet: where they stand and what is left. Absent once they
    /// are in.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(value_type = onboarding::members::MemberGate, required = false)]
    pub gate: Option<onboarding::members::MemberGate>,
}

/// A direct-message conversation of the signed-in user.
#[derive(Clone, Serialize, ToSchema)]
pub struct DmSummary {
    /// Conversation id, used in `/api/v1/dms/{id}/messages`.
    pub id: i64,
    /// The other participant; the signed-in user for the conversation with yourself.
    pub other: UserRef,
    /// Whether this is the conversation with yourself.
    pub is_self: bool,
    /// You closed it, so it is hidden from your DM list. Only `GET /api/v1/dms?ids=` returns
    /// closed DMs; a new message in it or opening it again reopens it.
    pub closed: bool,
    /// Id of the newest message or call log; `null` without messages.
    pub last_message_id: Option<i64>,
    /// When the newest message or call log was sent, Unix seconds; `null` without messages.
    pub last_message_at: Option<i64>,
    /// Whether the other person is an accepted friend; `false` for the conversation with
    /// yourself.
    pub friend: bool,
    /// Whether new messages of the DM are stored encrypted with a key this site keeps (this is
    /// not end-to-end encryption), and whether the site requires it. Set with
    /// `PUT /api/v1/dms/{id}/seal`.
    pub seal: seal::SealView,
}

/// A file attached to a message, stored on the server or shared peer to peer.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct MediaRef {
    /// 32 hex characters. For `server` media, download it from `/api/v1/media/{id}`; for `p2p`
    /// it is the id the hoster's browser shares the file under.
    #[schema(example = "9f86d081884c7d659a2feaa0c55ad015")]
    pub id: String,
    /// Original file name.
    #[schema(example = "photo.png")]
    pub filename: String,
    /// Where the bytes live.
    pub kind: MediaKind,
    /// Username of the user sharing a `p2p` file; `null` for `server` media.
    pub hoster: Option<String>,
    /// Unix seconds when the file goes away (`null`: kept until removed). For `server` media
    /// this follows the server's upload expiry (24 hours after upload by default; DMs always
    /// use the default). For `p2p` media it is the sender's chosen expiry. Both are
    /// capped by the carrying message's own deadline.
    pub expires_at: Option<i64>,
    /// Size in bytes; `null` when a `server` file is no longer stored.
    pub size: Option<i64>,
    /// MIME type, known for `p2p` media; `null` for `server` media. Declared by the sender and
    /// not verified: clients decide how to show a file from its bytes.
    pub mime: Option<String>,
    /// SHA-256 of a `p2p` file (64 lowercase hex characters), computed by the sender when
    /// attaching it, so recipients can check what the hoster serves. `null` for `server` media
    /// and for files sent by clients that predate it (unverified).
    #[serde(default)]
    pub sha256: Option<String>,
    /// The attachment is gone: it expired, or its author or a moderator removed it.
    pub removed: bool,
    /// The attachment was removed on purpose rather than expiring.
    pub removed_by_author: bool,
    /// Clients blur the attachment until it is clicked.
    pub spoiler: bool,
    /// A description of the image for people who can't see it, at most 1000 characters.
    /// Absent without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// What shows while an image loads: its size and ThumbHash. Left out for other files,
    /// files of older uploads and P2P files (whose message carries its own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<FilePlaceholder>,
}

/// The size and the ThumbHash of an image, for the placeholder shown while it loads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct FilePlaceholder {
    /// Pixels across.
    pub width: u32,
    /// Pixels down.
    pub height: u32,
    /// The ThumbHash, base64url without padding, at most 64 characters.
    pub thumbhash: String,
}

impl MediaRef {
    pub fn server(
        id: String,
        filename: String,
        size: i64,
        spoiler: bool,
        expires_at: Option<i64>,
    ) -> MediaRef {
        MediaRef {
            id,
            filename,
            kind: MediaKind::Server,
            hoster: None,
            expires_at,
            size: Some(size),
            mime: None,
            sha256: None,
            removed: false,
            removed_by_author: false,
            spoiler,
            alt: None,
            placeholder: None,
        }
    }
}

/// A link preview built from a page's OpenGraph, Twitter card or `<title>` metadata. Up to 3
/// per message, fetched after the message is sent when link previews are on.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Embed {
    /// Position of the link among the message's previewed links, from 0.
    pub ord: i64,
    /// The linked URL.
    #[schema(example = "https://example.com/post")]
    pub url: String,
    /// Site name, at most 200 characters, or `null` if the page has none.
    pub site_name: Option<String>,
    /// Page title, at most 300 characters, or `null`.
    pub title: Option<String>,
    /// Page description, at most 600 characters, or `null`.
    pub description: Option<String>,
    /// Path on this instance that serves the preview image
    /// (`/api/messages/{id}/embeds/{ord}/image?v=...`), or `null` when there is none or it was
    /// removed. The instance fetches the image itself; the page's image host is never named.
    pub image_url: Option<String>,
    /// Dimensions and ThumbHash of the cached preview image, when one is available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<FilePlaceholder>,
    /// The preview image was removed; the text part stays.
    pub banner_removed: bool,
    /// The page's accent color as `#rrggbb` (lowercase), from its `theme-color` meta tag (the
    /// first one without a `media` condition, else the first with one) or its
    /// `msapplication-TileColor`; `null` when it has none. Clients pick a color of their own
    /// for a known site, and keep the bar readable on their theme.
    #[serde(default)]
    #[schema(example = "#ff0000")]
    pub color: Option<String>,
    /// Set when the link leads straight to a picture: `image`, or `gif` for a GIF. Its file is
    /// `image_url` through the preview proxy, and clients show it in place of a card (a message
    /// that is only the link shows only the picture). `null` for a page.
    #[serde(default)]
    pub media_kind: Option<PreviewKind>,
    /// A proxied video to play inline. Older readers can still show the original link.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<PreviewVideo>,
}

/// A preview video fetched by the instance, behind the message's normal read permission.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct PreviewVideo {
    /// The message's local preview-media path.
    pub url: String,
    /// A muted loop from a GIF provider. Other videos have ordinary playback controls.
    pub looping: bool,
}

impl PreviewVideo {
    pub(super) fn looping(stored: Option<&str>) -> Option<bool> {
        match stored? {
            "video" => Some(false),
            "gif_video" => Some(true),
            _ => None,
        }
    }

    pub(super) fn take(stored: Option<&str>, source: &mut Option<String>) -> Option<Self> {
        let looping = Self::looping(stored)?;
        Some(Self {
            url: source.take()?,
            looping,
        })
    }
}

/// What a link preview shows when its link leads straight to a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum PreviewKind {
    Image,
    Gif,
}

impl PreviewKind {
    pub fn as_str(self) -> &'static str {
        match self {
            PreviewKind::Image => "image",
            PreviewKind::Gif => "gif",
        }
    }

    pub fn parse(stored: Option<&str>) -> Option<PreviewKind> {
        match stored? {
            "image" => Some(PreviewKind::Image),
            "gif" => Some(PreviewKind::Gif),
            _ => None,
        }
    }
}

/// What happened to a direct-message call.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct CallLog {
    /// Username of the caller.
    pub from: String,
    /// Unix seconds when the call was answered; `null` if it was not (yet).
    pub answered_at: Option<i64>,
    /// Unix seconds when the call ended; `null` while it is still ringing or in progress.
    pub ended_at: Option<i64>,
    /// `completed`, `declined` or `missed` once ended; `null` before that.
    #[schema(example = "completed")]
    pub outcome: Option<String>,
    /// `true` for a direct (P2P) call, `false` through the server; `null` for calls logged
    /// before this was recorded.
    #[serde(default)]
    pub p2p: Option<bool>,
    /// `true` when the call started with video; `null` for calls logged before this was
    /// recorded.
    #[serde(default)]
    pub video: Option<bool>,
}

/// The message a reply quotes, as shown above the reply.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct ReplyRef {
    /// Id of the quoted message.
    pub id: i64,
    /// Who wrote it; `null` when `deleted`.
    pub author: Option<UserRef>,
    /// First line of its text as plain text (formatting removed), at most 200 characters; empty
    /// when it has only an attachment or is `deleted`. Spoilers are wrapped in `||` (always
    /// closed, also when cut off), and a literal pipe or backslash has a backslash before it, so
    /// `||` only ever marks a spoiler.
    #[schema(example = "See you at 8")]
    pub content: String,
    /// It has an attachment.
    pub has_media: bool,
    /// The quoted message was deleted or cannot be shown to you (sent before you joined and you
    /// cannot read the channel's history). Only `id` and `mention` are set then.
    pub deleted: bool,
    /// The reply pinged the quoted message's author (`mention_reply`).
    pub mention: bool,
    /// Only `id` and `mention` are set: WebSocket events never carry the quoted message.
    /// Clients fill it from a loaded copy of the original or by reading the reply through the
    /// message list (`around` = the reply's id).
    #[serde(default)]
    pub partial: bool,
    /// The quoted message is itself a forward (shown with a small "Forwarded" marker).
    #[serde(default)]
    pub forwarded: bool,
    /// For a quoted forward, its original as `Message.forward` describes it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forward: Option<ForwardRef>,
}

/// A message in a channel, a direct-message conversation or a thread.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct Message {
    /// Message id, unique across the instance and increasing over time.
    pub id: i64,
    /// The channel it was sent in; `null` for direct messages.
    pub channel_id: Option<i64>,
    /// The direct-message conversation it was sent in; `null` for channel messages.
    pub dm_id: Option<i64>,
    /// For a thread reply, the id of the message the thread hangs off; `null` otherwise.
    pub thread_root_id: Option<i64>,
    /// Who sent it.
    pub author: UserRef,
    /// Text, at most `limits.message_chars` characters (by default 4000,
    /// `MESSAGE_MAX_CHARS`); may be empty when there is an attachment, and is empty
    /// for call logs.
    pub content: String,
    /// Unix seconds when it was sent.
    pub created_at: i64,
    /// Number of thread replies to this message.
    pub reply_count: i64,
    /// The attachment, or `null`.
    pub media: Option<MediaRef>,
    /// Link previews; empty until they are fetched, then delivered by the `embeds_resolved`
    /// WebSocket event and included in later reads.
    pub embeds: Vec<Embed>,
    /// Suppress generated link cards for this message.
    #[serde(default)]
    pub no_previews: bool,
    /// The author or a moderator hid the generated link previews. The author can show them again.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub embeds_hidden: bool,
    /// `user` for a normal message, `poll` for a poll (`poll`; `content` is the question),
    /// `call` for a direct-message call log, `pin` when someone pinned a message
    /// (`pin_message_id`; empty `content`), or `join` / `leave` when the author joined or left
    /// the server (empty `content`; leaving includes kicks and bans).
    #[schema(example = "user")]
    pub kind: String,
    /// Call details when `kind` is `call`; `null` otherwise.
    pub call: Option<CallLog>,
    /// Emoji reactions in the order they were first added, with `me` for the caller. Filled in
    /// message lists; empty in WebSocket events (clients apply `reaction_added` and
    /// `reaction_removed`).
    #[serde(default)]
    pub reactions: Vec<reactions::Reaction>,
    /// For an inline reply, the message it quotes; `null` otherwise and in search results.
    #[serde(default)]
    pub reply_to: Option<ReplyRef>,
    /// Unix seconds of the last edit; `null` if the message was never edited.
    #[serde(default)]
    pub edited_at: Option<i64>,
    /// For a forwarded message, where its content came from; `null` otherwise. The content,
    /// attachment and link previews above are a copy made when it was forwarded.
    #[serde(default)]
    pub forward: Option<ForwardRef>,
    /// When this message was published to the channel's followers, in Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = i64, required = false)]
    pub published_at: Option<i64>,
    /// The announcement could not be published automatically due to the delivery limits.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub publish_missed: bool,
    /// The source of a message delivered from a followed channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = follows::MessageFollow, required = false)]
    pub follow: Option<follows::MessageFollow>,
    /// Unix seconds when the message was pinned; `null` if it is not pinned.
    #[serde(default)]
    pub pinned_at: Option<i64>,
    /// For a `pin` message (someone pinned a message), the id of the pinned message; `null`
    /// once that message is deleted, when it was sent before you could read the channel's
    /// history, and for other kinds.
    #[serde(default)]
    pub pin_message_id: Option<i64>,
    /// `@everyone`, `@here` and role mentions that pinged when the message was sent (the author
    /// had the Mention everyone permission, or the role allows anyone to mention it). Only
    /// top-level channel messages have them; edits never change them. Empty otherwise.
    #[serde(default)]
    pub group_mentions: Vec<pings::GroupMention>,
    /// For a `poll` message, the poll as you see it (counts only when you may see them; your
    /// own vote only in message lists and `GET /api/v1/polls/{id}`). For a forwarded poll, a frozen
    /// `snapshot` that takes no votes. `null` otherwise.
    #[serde(default)]
    pub poll: Option<polls::Poll>,
    /// For a message posted through an incoming webhook, the webhook and its rich embeds;
    /// `null` otherwise. `author` then carries the name and avatar the webhook posted with (its
    /// `username` is `@webhook:<id>`, which no account can have). Clients show a WEBHOOK badge.
    #[serde(default)]
    pub webhook: Option<webhooks::MessageWebhook>,
    /// Rich embeds (cards, see `RichEmbed`) the author attached, in order; empty when there are
    /// none. A webhook message carries the same in `webhook.embeds`.
    #[serde(default)]
    pub rich_embeds: Vec<rich_embeds::RichEmbed>,
    /// The stored message can't be opened: its encryption key is missing or the stored record
    /// is damaged. `content` is empty then. Left out otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// For an end-to-end encrypted message, what apps that open it need. `content` then holds
    /// a line for apps that can't, and `media` is `null`: the encrypted file is `e2ee.media`.
    /// Left out for other messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(value_type = crate::e2ee::content::MessageE2ee, required = false)]
    pub e2ee: Option<crate::e2ee::content::MessageE2ee>,
    /// The encrypted edits, reactions and votes of an encrypted message: the newest edit and
    /// up to 200 others, oldest first. Left out when there are none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[schema(required = false)]
    pub annotations: Vec<crate::e2ee::content::Annotation>,
    /// There are more `annotations` than listed. Left out otherwise.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schema(required = false)]
    pub annotations_more: bool,
    /// Unix seconds when the post stops being readable. The shortest channel or
    /// sender role timer at acceptance wins. Replies end no later than the thread
    /// root. Edits never extend a deadline. Omitted for messages without a deadline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    pub expires_at: Option<i64>,
    /// The buttons and menus of an automation's message, row by row, each as the automation
    /// defines it (`type` `button` or `select`, with its `cid`); left out when it has none. A
    /// press is `POST /api/v1/messages/{id}/components/{cid}`; `link` and `jump` buttons are
    /// followed by the app.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "read_components"
    )]
    #[schema(required = false, value_type = Vec<Vec<Object>>)]
    pub components: Vec<Vec<rchat_automation::model::Component>>,
}

/// The components of a message from another copy, leaving out those this build can't read.
fn read_components<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<rchat_automation::model::Components, D::Error> {
    let rows = Vec::<Vec<serde_json::Value>>::deserialize(d)?;
    Ok(rows
        .into_iter()
        .map(|row| {
            row.into_iter()
                .filter_map(|c| serde_json::from_value(c).ok())
                .collect::<Vec<_>>()
        })
        .filter(|row| !row.is_empty())
        .collect())
}

/// The original of a forwarded message. The copy never changes when the original is edited or
/// deleted.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct ForwardRef {
    /// Who wrote the original; `null` once that account is deleted or banned (shown as a
    /// deleted user). The copy itself stays.
    pub author: Option<UserRef>,
    /// Unix seconds when the original was sent.
    pub created_at: i64,
    /// Id of the forwarded message. `GET /api/v1/messages/{id}/location` tells where it is, if you
    /// can read it.
    pub source_id: i64,
    /// Where it came from, as a label: `Direct message`, `#channel - Server` when forwarded
    /// inside the same server, or the server's display name when that server had no password
    /// or when its sender chose to show it. `null` otherwise (a password-protected server's name
    /// never leaves it unless its sender chose to show it). Kept for older clients; use
    /// `origin_dm`, `origin_channel`, `origin_server` and `origin_server_channel`. Fixed at
    /// forward time: later renames or password changes do not update it.
    #[schema(example = "#general - Rustaceans")]
    pub origin: Option<String>,
    /// Whether it came from a direct message.
    #[serde(default)]
    pub origin_dm: bool,
    /// Name of the channel it came from, without `#`, when forwarded inside the same server
    /// and everyone there may see that channel; `null` otherwise.
    #[serde(default)]
    #[schema(example = "general")]
    pub origin_channel: Option<String>,
    /// Stable ID when the origin channel is public within the destination server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_channel_id: Option<i64>,
    /// The channel named by `origin_channel_id` carries the shared sensitive-content label.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub origin_sensitive: bool,
    /// Display name of the server it came from, when forwarded inside the same server, when
    /// that server had no password or when its sender chose to show it; `null` otherwise.
    #[serde(default)]
    #[schema(example = "Rustaceans")]
    pub origin_server: Option<String>,
    /// Name of the channel in `origin_server` it came from, for a copy from another server whose
    /// sender chose to show where it is from, when everyone in that server may see the channel;
    /// `null` otherwise. Copies inside one server use `origin_channel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_server_channel: Option<String>,
    /// File name of an attachment of the original that was not forwarded: a peer-to-peer
    /// attachment, or a file that already travels in 50 messages.
    #[schema(example = "notes.pdf")]
    pub dropped: Option<String>,
}

impl ForwardRef {
    /// Builds the reference from the stored `fwd_origin`.
    pub(crate) fn new(
        author: Option<UserRef>,
        created_at: i64,
        source_id: i64,
        stored_origin: Option<&str>,
        dropped: Option<String>,
    ) -> Self {
        let origin = stored_origin.map(Origin::parse);
        let label = origin.as_ref().map(Origin::label);
        let origin_channel_id = match &origin {
            Some(Origin::Channel { id, .. }) => *id,
            _ => None,
        };
        let (origin_dm, origin_channel, origin_server, origin_server_channel) = match origin {
            Some(Origin::Dm) => (true, None, None, None),
            Some(Origin::Server { server, channel }) => (false, None, Some(server), channel),
            Some(Origin::Channel {
                channel, server, ..
            }) => (false, Some(channel), Some(server), None),
            None => (false, None, None, None),
        };
        ForwardRef {
            author,
            created_at,
            source_id,
            origin: label,
            origin_dm,
            origin_channel_id,
            origin_sensitive: false,
            origin_channel,
            origin_server,
            origin_server_channel,
            dropped,
        }
    }
}

/// Where a forwarded message came from, stored as JSON in `messages.fwd_origin`. Rows forwarded
/// by older versions hold the display label instead.
#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Origin {
    Dm,
    Server {
        server: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
    },
    Channel {
        channel: String,
        server: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<i64>,
    },
}

impl Origin {
    pub(crate) fn stored(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    fn label(&self) -> String {
        match self {
            Origin::Dm => "Direct message".to_string(),
            Origin::Server { server, channel: _ } => server.clone(),
            Origin::Channel {
                channel, server, ..
            } => format!("#{channel} - {server}"),
        }
    }

    /// Reads the stored value, which is a bare display label in rows forwarded by older versions.
    fn parse(stored: &str) -> Origin {
        if let Ok(origin) = serde_json::from_str::<Origin>(stored) {
            return origin;
        }
        match stored {
            "Direct message" => Origin::Dm,
            _ => match stored
                .strip_prefix('#')
                .and_then(|s| s.split_once(" \u{b7} "))
            {
                Some((channel, server)) => Origin::Channel {
                    id: None,
                    channel: channel.to_string(),
                    server: server.to_string(),
                },
                None => Origin::Server {
                    server: stored.to_string(),
                    channel: None,
                },
            },
        }
    }
}

/// A text field the profanity filter can check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfanityTarget {
    Messages,
    Usernames,
    ServerNames,
    ChannelNames,
    RoleNames,
    FileNames,
    Bios,
    ChannelTopics,
    CategoryNames,
}

impl ProfanityTarget {
    /// The request value this target screens.
    pub fn field(self) -> &'static str {
        match self {
            ProfanityTarget::Messages => "content",
            ProfanityTarget::Usernames => "username",
            ProfanityTarget::ServerNames
            | ProfanityTarget::ChannelNames
            | ProfanityTarget::RoleNames
            | ProfanityTarget::CategoryNames => "name",
            ProfanityTarget::FileNames => "filename",
            ProfanityTarget::Bios => "bio",
            ProfanityTarget::ChannelTopics => "topic",
        }
    }

    pub const ALL: [ProfanityTarget; 9] = [
        ProfanityTarget::Messages,
        ProfanityTarget::Usernames,
        ProfanityTarget::ServerNames,
        ProfanityTarget::ChannelNames,
        ProfanityTarget::RoleNames,
        ProfanityTarget::FileNames,
        ProfanityTarget::Bios,
        ProfanityTarget::ChannelTopics,
        ProfanityTarget::CategoryNames,
    ];

    pub fn switch(self) -> ProfanitySwitch {
        match self {
            ProfanityTarget::Messages => ProfanitySwitch::Messages,
            ProfanityTarget::Usernames => ProfanitySwitch::Usernames,
            ProfanityTarget::ServerNames => ProfanitySwitch::ServerNames,
            ProfanityTarget::ChannelNames => ProfanitySwitch::ChannelNames,
            ProfanityTarget::RoleNames => ProfanitySwitch::RoleNames,
            ProfanityTarget::FileNames => ProfanitySwitch::FileNames,
            ProfanityTarget::Bios => ProfanitySwitch::Bios,
            ProfanityTarget::ChannelTopics => ProfanitySwitch::ChannelTopics,
            ProfanityTarget::CategoryNames => ProfanitySwitch::CategoryNames,
        }
    }
}

/// A stored profanity setting: one per target, plus `Links`, which only modifies `Messages`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfanitySwitch {
    Messages,
    Links,
    Usernames,
    ServerNames,
    ChannelNames,
    RoleNames,
    FileNames,
    Bios,
    ChannelTopics,
    CategoryNames,
}

impl ProfanitySwitch {
    pub const ALL: [ProfanitySwitch; 10] = [
        ProfanitySwitch::Messages,
        ProfanitySwitch::Links,
        ProfanitySwitch::Usernames,
        ProfanitySwitch::ServerNames,
        ProfanitySwitch::ChannelNames,
        ProfanitySwitch::RoleNames,
        ProfanitySwitch::FileNames,
        ProfanitySwitch::Bios,
        ProfanitySwitch::ChannelTopics,
        ProfanitySwitch::CategoryNames,
    ];

    pub fn name(self) -> &'static str {
        match self {
            ProfanitySwitch::Messages => "messages",
            ProfanitySwitch::Links => "links",
            ProfanitySwitch::Usernames => "usernames",
            ProfanitySwitch::ServerNames => "server_names",
            ProfanitySwitch::ChannelNames => "channel_names",
            ProfanitySwitch::RoleNames => "role_names",
            ProfanitySwitch::FileNames => "file_names",
            ProfanitySwitch::Bios => "bios",
            ProfanitySwitch::ChannelTopics => "channel_topics",
            ProfanitySwitch::CategoryNames => "category_names",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            ProfanitySwitch::Messages => "profanity_messages",
            ProfanitySwitch::Links => "profanity_links",
            ProfanitySwitch::Usernames => "profanity_usernames",
            ProfanitySwitch::ServerNames => "profanity_server_names",
            ProfanitySwitch::ChannelNames => "profanity_channel_names",
            ProfanitySwitch::RoleNames => "profanity_role_names",
            ProfanitySwitch::FileNames => "profanity_file_names",
            ProfanitySwitch::Bios => "profanity_bios",
            ProfanitySwitch::ChannelTopics => "profanity_channel_topics",
            ProfanitySwitch::CategoryNames => "profanity_category_names",
        }
    }

    pub fn parse(name: &str) -> Option<ProfanitySwitch> {
        ProfanitySwitch::ALL
            .into_iter()
            .find(|t| t.name().eq_ignore_ascii_case(name))
    }
}

/// The `settings` row of `Settings::profanity_strict_file_names`.
pub(crate) const STRICT_FILE_NAMES: &str = rchat_settings::items::PROFANITY_STRICT_FILE_NAMES.key();

pub(crate) const DEPRECATED_DISPLAY_NAMES: &str = "display_names";

static DISPLAY_NAMES_WARNED: std::sync::Once = std::sync::Once::new();

pub(crate) fn warn_display_names() {
    DISPLAY_NAMES_WARNED.call_once(|| {
        tracing::warn!(
            "profanity target \"display_names\" is deprecated and ignored: display names are covered by usernames and server_names"
        );
    });
}

/// Where the profanity filter applies when `profanity_filter` is on. `links` covers the
/// domain part of URLs inside messages: off skips `scheme://host` and still reads the
/// path and the prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ProfanityTargets {
    /// Message text in server channels and threads (not direct messages).
    pub messages: bool,
    /// The domain part of URLs inside messages.
    pub links: bool,
    /// Usernames at registration.
    pub usernames: bool,
    /// Server names.
    pub server_names: bool,
    /// Channel names.
    pub channel_names: bool,
    /// Role names.
    pub role_names: bool,
    /// File names of attachments in server channels and threads.
    pub file_names: bool,
    /// Profile descriptions.
    #[serde(default = "target_default")]
    pub bios: bool,
    /// Channel topics.
    #[serde(default = "target_default")]
    pub channel_topics: bool,
    /// Channel category names.
    #[serde(default = "target_default")]
    pub category_names: bool,
}

fn target_default() -> bool {
    true
}

impl Default for ProfanityTargets {
    fn default() -> ProfanityTargets {
        ProfanityTargets::ALL
    }
}

impl ProfanityTargets {
    pub const ALL: ProfanityTargets = ProfanityTargets {
        messages: true,
        links: true,
        usernames: true,
        server_names: true,
        channel_names: true,
        role_names: true,
        file_names: true,
        bios: true,
        channel_topics: true,
        category_names: true,
    };

    pub fn from_fn(mut on: impl FnMut(ProfanitySwitch) -> bool) -> ProfanityTargets {
        ProfanityTargets {
            messages: on(ProfanitySwitch::Messages),
            links: on(ProfanitySwitch::Links),
            usernames: on(ProfanitySwitch::Usernames),
            server_names: on(ProfanitySwitch::ServerNames),
            channel_names: on(ProfanitySwitch::ChannelNames),
            role_names: on(ProfanitySwitch::RoleNames),
            file_names: on(ProfanitySwitch::FileNames),
            bios: on(ProfanitySwitch::Bios),
            channel_topics: on(ProfanitySwitch::ChannelTopics),
            category_names: on(ProfanitySwitch::CategoryNames),
        }
    }

    pub fn get(&self, switch: ProfanitySwitch) -> bool {
        let ProfanityTargets {
            messages,
            links,
            usernames,
            server_names,
            channel_names,
            role_names,
            file_names,
            bios,
            channel_topics,
            category_names,
        } = *self;
        match switch {
            ProfanitySwitch::Messages => messages,
            ProfanitySwitch::Links => links,
            ProfanitySwitch::Usernames => usernames,
            ProfanitySwitch::ServerNames => server_names,
            ProfanitySwitch::ChannelNames => channel_names,
            ProfanitySwitch::RoleNames => role_names,
            ProfanitySwitch::FileNames => file_names,
            ProfanitySwitch::Bios => bios,
            ProfanitySwitch::ChannelTopics => channel_topics,
            ProfanitySwitch::CategoryNames => category_names,
        }
    }
}

/// Instance-wide feature switches. Changes reach clients through the `settings_changed`
/// WebSocket event. A switched-off feature's endpoints answer 404, except that uploads, P2P
/// attachments, outgoing webhooks and new scheduled messages answer 403, guests get 401 while
/// guest access is off, and `client_other_instances` gates no endpoint. What `server_creation`, `server_joining` (under
/// `nobody`), `server_search`, `dm_creation` and `friend_requests` refuse carries `reason` with
/// kind `off_site` and the setting's key as `control`; an account that `server_creation: some`
/// leaves out gets `off_account`.
#[derive(Clone, Copy, Serialize, Deserialize, ToSchema)]
pub struct Settings {
    /// Master switch of the profanity filter. Off by default (`PROFANITY_FILTER`).
    /// When on, content matching a target in `profanity_targets` is rejected with 400
    /// `Content blocked by profanity filter`.
    pub profanity_filter: bool,
    /// Which texts the filter checks while `profanity_filter` is on.
    #[serde(default)]
    pub profanity_targets: ProfanityTargets,
    /// While the filter checks `file_names`: file names, and file names in the paths of links in
    /// any checked text, are also read whole, like message text. Off by default
    /// (`PROFANITY_STRICT_FILE_NAMES`): a known extension is read apart from the name before it.
    #[serde(default)]
    pub profanity_strict_file_names: bool,
    /// Link previews: the server fetches page metadata for links in messages.
    pub asset_previews: bool,
    /// File uploads through `POST /api/v1/media`.
    pub asset_uploads: bool,
    /// Peer-to-peer attachments: files hosted by the sender's browser, without a size limit.
    /// With this and `asset_uploads` off the instance is text only: messages carrying any
    /// attachment are rejected and existing ones are no longer offered.
    #[serde(default = "yes")]
    pub p2p_attachments: bool,
    /// Guest access: reading servers without an account.
    pub guests_enabled: bool,
    /// Outgoing webhooks: servers may have the instance POST signed event payloads to URLs
    /// their managers choose. Off by default (`OUTGOING_WEBHOOKS`); while off, nothing
    /// is queued or sent and outgoing webhooks cannot be created.
    #[serde(default)]
    pub outgoing_webhooks: bool,
    /// Whether signed-in people may opt into background notifications on their own devices.
    #[serde(default = "yes")]
    pub push: bool,
    /// Whether the site permits a registered device to receive signed, content-free wake requests from accepted peers.
    #[serde(default = "yes")]
    pub push_peer_wakes: bool,
    /// Reports to a server's moderators.
    #[serde(default = "yes")]
    pub server_reports: bool,
    /// Reports to the instance.
    #[serde(default = "yes")]
    pub instance_reports: bool,
    /// Embeddable widgets.
    #[serde(default = "yes")]
    pub widgets: bool,
    /// Sending from widgets, and Quick join.
    #[serde(default = "yes")]
    pub widget_chat: bool,
    /// Server managers may choose a custom code for their server link.
    #[serde(default = "yes")]
    pub vanity_links: bool,
    /// Site permission for servers to opt in to guest chat.
    #[serde(default)]
    pub guest_chat_enabled: bool,
    /// Site permission for servers to opt in to guest voice.
    #[serde(default)]
    pub guest_voice_enabled: bool,
    /// Read-only widget links.
    #[serde(default = "yes")]
    pub widget_read_links: bool,
    /// Widgets for P2P servers through the instance's bridge. Off by default.
    #[serde(default)]
    pub widget_bridge: bool,
    /// End-to-end encryption. Off by default.
    #[serde(default)]
    pub e2ee: bool,
    /// The compliance archive in new encrypted spaces. Off by default.
    #[serde(default)]
    pub e2ee_compliance: bool,
    /// Setting and resetting backup phrases.
    #[serde(default = "yes")]
    pub backup_phrase: bool,
    /// Setting up authenticator codes.
    #[serde(default = "yes")]
    pub two_factor: bool,
    /// Connecting applications to this account.
    #[serde(default = "yes")]
    pub oauth_provider: bool,
    /// Approved applications can ask for permission to manage this site.
    #[serde(default)]
    pub application_admin_scope: bool,
    /// Allow local accounts to adopt client metadata from HTTPS addresses.
    #[serde(default)]
    pub application_metadata_documents: bool,
    /// Who may register applications. The list of allowed people stays private.
    #[serde(default)]
    pub application_registration: ServerCreation,
    /// Who can approve sign-in to RChat from another device.
    #[serde(default)]
    pub device_sign_in: policy::DeviceSignIn,
    /// Creating and using personal tokens.
    #[serde(default = "yes")]
    pub personal_tokens: bool,
    /// Allow personal tokens without an expiry.
    #[serde(default = "yes")]
    pub personal_tokens_never_expire: bool,
    /// Uploads of P2P backups (`PUT /api/v1/me/p2p_backup/{ik}`). Off: uploads answer 404; stored
    /// backups can still be read and deleted.
    #[serde(default = "yes")]
    pub p2p_backup: bool,
    /// P2P servers in server search (`PUT /api/v1/p2p/listings/{room}`). Off by default.
    #[serde(default)]
    pub p2p_listings: bool,
    /// Changing display names.
    #[serde(default = "yes")]
    pub display_names: bool,
    /// The tour for new accounts.
    #[serde(default = "yes")]
    pub onboarding: bool,
    /// Password sign-in. Off: no new passwords (see `registration`); existing passwords still
    /// sign in.
    #[serde(default = "yes")]
    pub password_login: bool,
    /// Calls through the instance's media server when it runs (`sfu` in `GET /api/v1/instance`).
    /// Off by default.
    #[serde(default)]
    pub sfu: bool,
    /// Peer-to-peer servers and conversations in the app this instance serves. Off: the app
    /// hides them, and `POST /api/v1/identity/p2p_binding` and P2P backup uploads answer 404.
    /// Data on devices and stored backups are kept.
    #[serde(default = "yes")]
    pub p2p: bool,
    /// Adding other instances in the web app this instance serves. Only that app reads it:
    /// the desktop and mobile apps and other web apps ignore it, and it gates no endpoint.
    #[serde(default = "yes")]
    pub client_other_instances: bool,
    /// Server profiles: a name, avatar, banner color and description a member sets for one
    /// server. While off, the `/api/v1/servers/{name}/profile` endpoints answer 404 and no
    /// response carries a server profile; stored profiles are kept.
    #[serde(default = "yes")]
    pub server_profiles: bool,
    /// The documentation site at `/docs`. While off, every `/docs` page answers 404 with a
    /// page that says so.
    #[serde(default = "yes")]
    pub docs: bool,
    /// Scheduled messages: people may have this site send a message for them at a time they
    /// pick (`POST /api/v1/me/scheduled`). Off: no new ones (403 with reason `off_site`); those
    /// already scheduled still send, and can be edited, sent now or deleted.
    #[serde(default = "yes")]
    pub scheduled_messages: bool,
    /// Whether the docs this instance serves, and the docs the apps carry, may run requests as
    /// the accounts the app holds on this instance. Only the docs read it; it gates no endpoint.
    #[serde(default = "yes")]
    pub interactive_docs: bool,
    /// Member lists: who is in a server, their presence and mention suggestions. While off,
    /// nobody but instance staff gets a server's member list; existing servers and members stay.
    #[serde(default = "yes")]
    pub member_lists: bool,
    /// Whether accounts may upload a profile picture (`PUT /api/v1/me/avatar`) and pictures
    /// are served. Off: uploads answer 403 with reason `off_site`, `GET /api/v1/avatars/...`
    /// answers 404, and clients draw the built-in avatars. A picture can still be removed.
    #[serde(default = "yes")]
    pub profile_pictures: bool,
    /// Whether an animated upload keeps its animation (under `profile_pictures`). Off: an
    /// upload keeps only its first frame, `GET /api/v1/avatars/{id}/{size}/animated` answers
    /// 404, and clients draw the stills.
    #[serde(default = "yes")]
    pub animated_profile_pictures: bool,
    /// The GIF picker: searches (`GET /api/v1/gifs/search`) and their files go through this
    /// server. Off by default; it also needs `GIF_API_KEY` (without it searches answer 404 with
    /// reason `off_site`).
    #[serde(default)]
    pub gifs: bool,
    /// Whether members and webhooks may post custom embed cards. Existing cards stay readable.
    #[serde(default = "yes")]
    pub custom_embeds: bool,
    /// Whether people may start threads or post thread replies. Existing threads stay readable.
    #[serde(default = "yes")]
    pub threads: bool,
    /// Whether threads are writable in direct messages while threads are enabled on the site.
    #[serde(default = "yes")]
    pub dm_threads: bool,
    /// Quote another message when replying.
    #[serde(default = "yes")]
    pub replies: bool,
    /// Copy messages to another channel or direct message.
    #[serde(default = "yes")]
    pub forwarding: bool,
    /// Whether people can publish announcement messages and follow channels between servers.
    #[serde(default = "yes")]
    pub following: bool,
    /// Whether servers can ask people who join to agree to rules, answer questions or wait.
    #[serde(default = "yes")]
    pub server_onboarding: bool,
    /// Whether servers' automations run.
    #[serde(default = "yes")]
    pub automations: bool,
    /// Whether people can set reminders this site holds for them.
    #[serde(default = "yes")]
    pub reminders: bool,
    /// Whether the app plays its fun effects: seasonal rain, confetti and easter eggs.
    #[serde(default = "yes")]
    pub fun_effects: bool,
    /// Whether people can move to another device through this site. Off: `POST
    /// /api/v1/move/slots` and the move relay answer 404.
    #[serde(default = "yes")]
    pub device_move: bool,
    /// Whether the API asks for a proof-of-work trust token.
    #[serde(default = "yes")]
    pub pow: bool,
    /// Who needs a trust token for the API while `pow` is on: `both` (accounts and people
    /// without one), `guests`, `accounts` or `none`.
    #[serde(default)]
    pub pow_who: PowWho,
    /// Whether sign-in, sign-up and recovery need a sign-in trust token while `pow` is on.
    #[serde(default = "yes")]
    pub pow_signin: bool,
    /// Whether browsers solve the puzzle before the site's pages load.
    #[serde(default)]
    pub pow_pages: bool,
    /// Add emoji reactions to messages.
    #[serde(default = "yes")]
    pub reactions: bool,
    /// Pin messages to a channel or direct message.
    #[serde(default = "yes")]
    pub pins: bool,
    /// Create polls and vote in them.
    #[serde(default = "yes")]
    pub polls: bool,
    /// Notify a channel with @everyone or @here.
    #[serde(default = "yes")]
    pub mention_everyone: bool,
    /// Edit the text of a sent message.
    #[serde(default = "yes")]
    pub edits: bool,
    /// Show who is typing.
    #[serde(default = "yes")]
    pub typing: bool,
    /// Share a camera in calls and voice channels.
    #[serde(default = "yes")]
    pub video: bool,
    /// Share a screen and its audio in calls and voice channels.
    #[serde(default = "yes")]
    pub screen_share: bool,
    /// Find messages by their text, author, channel or date.
    #[serde(default = "yes")]
    pub message_search: bool,
    /// Who may create an account with a password: `open`, `sso` (only through single
    /// sign-on) or `closed`. `POST /api/v1/auth/register` answers 404 unless it is `open` and
    /// `password_login` is on.
    #[serde(default)]
    pub registration: Registration,
    /// Longest upload expiry a server may choose, in days: 1 to 365, or 0 for no cap (servers
    /// may then also keep files until they are removed). Longer choices are shortened to it.
    /// 0 by default (`UPLOAD_EXPIRY_MAX_DAYS`).
    #[serde(default)]
    pub upload_expiry_max_days: i64,
    /// Most live follows into each channel. Zero sets no site-wide limit.
    #[serde(default = "default_follows_per_channel")]
    pub follows_per_channel: i64,
    /// Most messages a channel with followers can publish each minute. Zero sets no limit.
    #[serde(default = "default_follow_publishes_per_minute")]
    pub follow_publishes_per_minute: i64,
    /// How many sources one server can follow. Zero sets no limit.
    #[serde(default = "default_follows_per_server")]
    pub follows_per_server: i64,
    /// How many channels may follow one announcement channel. Zero sets no limit.
    #[serde(default = "default_followers_per_channel")]
    pub followers_per_channel: i64,
    /// How many copies and edits arrive in one channel each minute. Zero sets no limit.
    #[serde(default = "default_follow_deliveries_per_minute")]
    pub follow_deliveries_per_minute: i64,
    /// How many announcement deliveries may wait across this site. Zero sets no limit.
    #[serde(default = "default_follow_queue_max")]
    pub follow_queue_max: i64,
    /// Who may create servers: `everyone`, `nobody` or `some` (listed accounts and role
    /// holders; the list is not public). `POST /api/v1/servers` answers 404 to everyone else.
    /// Existing servers are not affected.
    #[serde(default)]
    pub server_creation: ServerCreation,
    /// How people get into servers by themselves: `everyone`, `invites` (only with a server
    /// password or a ticket: without one, every name gets the answers of a password-protected
    /// server) or `nobody` (joining and guest access requests answer 404). Members stay.
    /// Reading follows it: under `invites` and `nobody` a server without a password is closed
    /// to everyone who is not a member, like a password-protected one, and server search
    /// leaves it out. Under `nobody` a request without a password is not asked for one: it
    /// gets the 404 of a wrong password.
    #[serde(default)]
    pub server_joining: ServerJoining,
    /// Server search. Off: `GET /api/v1/server_search` answers 404.
    #[serde(default = "yes")]
    pub server_search: bool,
    /// Who may start a direct conversation: `everyone`, `friends` (only with a friend) or
    /// `nobody`. `POST /api/v1/dms` answers 404 for a conversation it would have to create;
    /// conversations that exist, and the self DM, keep working.
    #[serde(default)]
    pub dm_creation: DmCreation,
    /// New friend requests. Off: `POST /api/v1/friends/requests` answers 404, except that it
    /// still accepts a request the other user sent. Pending requests can be accepted or
    /// denied, and friends stay.
    #[serde(default = "yes")]
    pub friend_requests: bool,
    /// Whether servers can be read by people who aren't members: a server is readable by its
    /// name when its own `public_read` is `true`, or `null` while the server has no password
    /// and `server_joining` is `everyone`. Off: no server is, whatever its option says, and
    /// `PATCH /api/v1/servers/{name}` refuses `public_read: true` with reason `off_site`.
    #[serde(default = "yes")]
    pub public_reading: bool,
    /// Whether the instance still has its built-in server `rchat`: `kept`, or `removed` once
    /// the instance deleted it. While it is kept, its key and URL stay `rchat`, it takes no
    /// password, and only its display name changes on a rename.
    #[serde(default)]
    pub builtin_server: Builtin,
    /// Voice channels and DM calls that run through the instance. Off: joining a voice channel
    /// and starting or accepting a call are refused with a WebSocket `error` frame whose
    /// `reason` is `off_site` with control `calls`, and running calls end. Voice channels stay.
    /// P2P calls follow `p2p` instead.
    #[serde(default = "yes")]
    pub calls: bool,
    /// Incoming webhooks. Off: creating one, resetting its token and every request to a
    /// webhook URL (`/api/v1/webhooks/{id}/{token}`) answer 404 `Not found` with reason
    /// `off_site` and control `incoming_webhooks`. Existing webhooks stay, are still listed,
    /// and work again when it is back on.
    #[serde(default = "yes")]
    pub incoming_webhooks: bool,
    /// Who may see an account's profile (its description, banner color and creation time):
    /// `everyone`, `public_servers` (everyone, for an account in a server anyone can read;
    /// others as `shared`) or `shared` (people who share a server, a direct conversation the
    /// account wrote in or a friendship with it). `shared` by default (`PROFILE_VISIBILITY`).
    /// Never `friends`, which only an account chooses for itself (`profile` in
    /// `GET /api/v1/me/privacy`).
    #[serde(default = "everyone")]
    pub profile_visibility: Level,
    /// What an account's own `profile` choice does: `any` (it applies, wider or narrower than
    /// `profile_visibility`), `narrower` (only a narrower one applies; a wider one acts as no
    /// choice) or `site` (every account follows `profile_visibility`; choices are kept). `any` by
    /// default (`PROFILE_CHOICES`).
    #[serde(default = "narrower")]
    pub profile_choices: ProfileChoices,
    /// What an account that signed in with a temporary password must do: `required` (its
    /// sessions can only change the password, read the account and sign out; everything else
    /// answers 403 `Change your password first`) or `encouraged` (it works as usual until the
    /// temporary password expires, then as under `required`). `required` by default
    /// (`TEMP_PASSWORD_CHANGE`).
    #[serde(default)]
    pub password_change: TempChange,
    /// Addresses saved for account sessions. Full addresses, a network prefix, or none.
    #[serde(default)]
    pub session_addresses: sessions::AddressPolicy,
    /// How many hours a new temporary password signs in for: 1 to 720, or 0 for no expiry. 72
    /// by default (`TEMP_PASSWORD_HOURS`). A temporary password keeps the expiry it was issued
    /// with.
    #[serde(default = "three_days")]
    pub temp_password_hours: i64,
    /// Days a device can skip the authenticator code after a sign-in that remembered it: 0 to
    /// 90, 0 for never. 30 by default (`TWO_FACTOR_REMEMBER_DAYS`).
    #[serde(default = "thirty")]
    pub two_factor_remember_days: i64,
    /// Who must use authenticator codes (`PROTECTION_TOTP`): `off`, `admins` (the people who run this site) or
    /// `everyone`. Off by default.
    #[serde(default)]
    pub protection_totp: policy::ProtectionScope,
    /// Hours an account has to set up authenticator codes once they are required, 0 to 720. 72
    /// by default.
    #[serde(default = "three_days")]
    pub protection_totp_grace_hours: i64,
    /// Who must save a backup phrase (`PROTECTION_BACKUP_PHRASE`): `off`, `admins` or
    /// `everyone`. Off by default.
    #[serde(default)]
    pub protection_backup_phrase: policy::ProtectionScope,
    /// Hours an account has to save a backup phrase once one is required, 0 to 720. 72 by
    /// default.
    #[serde(default = "three_days")]
    pub protection_backup_phrase_grace_hours: i64,
}

/// The control of `Settings::two_factor_remember_days`.
pub const REMEMBER_DAYS: &str = rchat_settings::items::TWO_FACTOR_REMEMBER_DAYS.key();

fn thirty() -> i64 {
    30
}

/// The public settings as `GET /api/v1/settings` and the `settings_changed` WebSocket event
/// send them: every switch of `Settings`, plus the lists that are public.
#[derive(Clone, Serialize, Deserialize, ToSchema)]
pub struct PublicSettings {
    #[serde(flatten)]
    pub settings: Settings,
    /// Keys of the servers a guest starts in: the instance's default servers that people who
    /// aren't members can read right now, in the instance's order. A default server that only
    /// members read is never listed. Older servers send no list.
    #[serde(default)]
    pub guest_servers: Vec<String>,
    /// The site requires encrypted storage: every server and DM stores new messages encrypted,
    /// and the app encrypts what it stores of P2P rooms and DMs on this device. Older servers
    /// send nothing, which reads as off.
    #[serde(default)]
    pub encryption_required: bool,
    /// Whether encrypted storage can be turned on here: `ready`; `first_need` (no key yet, the
    /// first switch makes one); `keys` (`This site needs an encryption key first`); or
    /// `updating` (`Not available while this site updates`).
    #[serde(default)]
    pub encryption_ready: String,
    /// The public key of the compliance service, with its suite id, base64url without padding,
    /// which it registers when it starts; null while none runs. `e2ee_compliance` can only be
    /// turned on while it is set. Older servers send nothing.
    #[serde(default)]
    #[schema(required = false)]
    pub e2ee_compliance_key: Option<String>,
}

impl std::ops::Deref for PublicSettings {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

impl PublicSettings {
    /// The settings and public lists as last read, at most 5 seconds old.
    pub async fn cached(db: &Db) -> PublicSettings {
        let settings = Settings::cached(db).await;
        PublicSettings {
            settings,
            guest_servers: policy::Policy::cached(db).await.guest_servers.clone(),
            encryption_required: seal::site_floor(db).await > 0,
            encryption_ready: seal::public_readiness(db).await,
            e2ee_compliance_key: crate::e2ee::read_compliance_key(db).await,
        }
    }

    /// Reads the settings and the lists again.
    pub async fn load(db: &Db) -> PublicSettings {
        let settings = Settings::load(db).await;
        PublicSettings {
            settings,
            guest_servers: policy::Policy::load(db).await.guest_servers.clone(),
            encryption_required: seal::site_floor(db).await > 0,
            encryption_ready: seal::public_readiness(db).await,
            e2ee_compliance_key: crate::e2ee::read_compliance_key(db).await,
        }
    }
}

pub(crate) fn default_follows_per_server() -> i64 {
    rchat_settings::items::FOLLOWS_PER_SERVER.default()
}

pub(crate) fn default_followers_per_channel() -> i64 {
    rchat_settings::items::FOLLOWERS_PER_CHANNEL.default()
}

pub(crate) fn default_follow_deliveries_per_minute() -> i64 {
    rchat_settings::items::FOLLOW_DELIVERIES_PER_MINUTE.default()
}

pub(crate) fn default_follow_queue_max() -> i64 {
    rchat_settings::items::FOLLOW_QUEUE_MAX.default()
}

fn default_follow_publishes_per_minute() -> i64 {
    rchat_settings::items::FOLLOW_PUBLISHES_PER_MINUTE.default()
}

pub(crate) fn default_follows_per_channel() -> i64 {
    rchat_settings::items::FOLLOWS_PER_CHANNEL.default()
}

pub(crate) fn yes() -> bool {
    true
}

/// What an instance from before `profile_visibility` does.
fn everyone() -> Level {
    Level::Everyone
}

/// What an instance from before `profile_choices` does.
fn narrower() -> ProfileChoices {
    ProfileChoices::Narrower
}

/// How long a temporary password of an instance from before `temp_password_hours` lasts.
fn three_days() -> i64 {
    72
}

pub(crate) const SETTINGS_TTL: Duration = Duration::from_secs(5);

static SETTINGS_CACHE: LazyLock<Mutex<HashMap<String, (Instant, Settings)>>> =
    LazyLock::new(Default::default);

impl Settings {
    pub const DENY: Settings = Settings {
        profanity_filter: true,
        profanity_targets: ProfanityTargets::ALL,
        profanity_strict_file_names: true,
        asset_previews: false,
        asset_uploads: false,
        p2p_attachments: false,
        guests_enabled: false,
        outgoing_webhooks: false,
        push: false,
        push_peer_wakes: false,
        server_reports: false,
        instance_reports: false,
        widgets: false,
        widget_chat: false,
        vanity_links: false,
        guest_chat_enabled: false,
        guest_voice_enabled: false,
        widget_read_links: false,
        widget_bridge: false,
        e2ee: false,
        e2ee_compliance: false,
        backup_phrase: false,
        two_factor: false,
        oauth_provider: false,
        application_admin_scope: false,
        application_metadata_documents: false,
        application_registration: ServerCreation::Nobody,
        device_sign_in: policy::DeviceSignIn::Off,
        personal_tokens: false,
        personal_tokens_never_expire: false,
        p2p_backup: false,
        p2p_listings: false,
        display_names: false,
        onboarding: false,
        password_login: false,
        sfu: false,
        p2p: false,
        client_other_instances: false,
        server_profiles: false,
        docs: false,
        scheduled_messages: false,
        interactive_docs: false,
        member_lists: false,
        profile_pictures: false,
        animated_profile_pictures: false,
        gifs: false,
        custom_embeds: false,
        threads: false,
        dm_threads: false,
        replies: false,
        forwarding: false,
        following: false,
        server_onboarding: false,
        automations: false,
        reminders: false,
        fun_effects: false,
        device_move: false,
        pow: false,
        pow_who: PowWho::Both,
        pow_signin: true,
        pow_pages: false,
        reactions: false,
        pins: false,
        polls: false,
        mention_everyone: false,
        edits: false,
        typing: false,
        video: false,
        screen_share: false,
        message_search: false,
        registration: Registration::Closed,
        upload_expiry_max_days: 1,
        follows_per_channel: rchat_settings::items::FOLLOWS_PER_CHANNEL.default(),
        follow_publishes_per_minute: rchat_settings::items::FOLLOW_PUBLISHES_PER_MINUTE.default(),
        follows_per_server: rchat_settings::items::FOLLOWS_PER_SERVER.default(),
        followers_per_channel: rchat_settings::items::FOLLOWERS_PER_CHANNEL.default(),
        follow_deliveries_per_minute: rchat_settings::items::FOLLOW_DELIVERIES_PER_MINUTE.default(),
        follow_queue_max: rchat_settings::items::FOLLOW_QUEUE_MAX.default(),
        server_creation: ServerCreation::Nobody,
        server_joining: ServerJoining::Nobody,
        server_search: false,
        dm_creation: DmCreation::Nobody,
        friend_requests: false,
        public_reading: false,
        builtin_server: Builtin::Kept,
        calls: false,
        incoming_webhooks: false,
        profile_visibility: Level::Shared,
        profile_choices: ProfileChoices::Narrower,
        password_change: TempChange::Required,
        session_addresses: sessions::AddressPolicy::Off,
        temp_password_hours: 1,
        two_factor_remember_days: 0,
        protection_totp: policy::ProtectionScope::Off,
        protection_totp_grace_hours: 0,
        protection_backup_phrase: policy::ProtectionScope::Off,
        protection_backup_phrase_grace_hours: 0,
    };

    pub async fn load(db: &Db) -> Settings {
        let rows = match crate::db::instance::controls(db).await {
            Ok(rows) => rows,
            Err(e) => {
                tracing::warn!("settings could not be read, using the last known values: {e}");
                return SETTINGS_CACHE
                    .lock()
                    .ok()
                    .and_then(|cache| cache.get(&pool_key(db)).map(|(_, settings)| *settings))
                    .unwrap_or(Settings::DENY);
            }
        };
        if rows.iter().any(|r| {
            r.try_get::<String, _>(0)
                .is_ok_and(|k| k == "profanity_display_names")
        }) {
            warn_display_names();
        }
        let value = |key: &str| {
            rows.iter()
                .find(|r| r.try_get::<String, _>(0).is_ok_and(|k| k == key))
                .and_then(|r| r.try_get::<String, _>(1).ok())
        };
        let stored = |key: &str| {
            value(key).unwrap_or_else(|| {
                Control::find(key).map_or(String::new(), |c| c.default.to_string())
            })
        };
        let on = |key: &str| stored(key) == "1";
        let feature = |f: Feature| on(f.key());
        let settings = Settings {
            profanity_filter: on("profanity_filter"),
            profanity_targets: ProfanityTargets::from_fn(|t| {
                value(t.key()).is_none_or(|v| v == "1")
            }),
            profanity_strict_file_names: on(STRICT_FILE_NAMES),
            asset_previews: on("asset_previews"),
            asset_uploads: on("asset_uploads"),
            p2p_attachments: on("p2p_attachments"),
            guests_enabled: on("guests_enabled"),
            outgoing_webhooks: on("outgoing_webhooks"),
            push: feature(Feature::Push),
            push_peer_wakes: on("push_peer_wakes"),
            server_reports: feature(Feature::ServerReports),
            instance_reports: feature(Feature::InstanceReports),
            widgets: feature(Feature::Widgets),
            widget_chat: feature(Feature::WidgetChat),
            vanity_links: feature(Feature::VanityLinks),
            guest_chat_enabled: feature(Feature::GuestChat),
            guest_voice_enabled: feature(Feature::GuestVoice),
            widget_read_links: feature(Feature::WidgetReadLinks),
            widget_bridge: feature(Feature::WidgetBridge),
            e2ee: feature(Feature::E2ee),
            e2ee_compliance: feature(Feature::E2eeCompliance),
            backup_phrase: feature(Feature::BackupPhrase),
            two_factor: feature(Feature::TwoFactor),
            oauth_provider: feature(Feature::OAuthProvider),
            application_admin_scope: feature(Feature::ApplicationAdminScope),
            application_metadata_documents: feature(Feature::ApplicationMetadataDocuments),
            device_sign_in: policy::DeviceSignIn::from_text(&stored(policy::DeviceSignIn::KEY))
                .unwrap_or_default(),
            application_registration: ServerCreation::from_text(&stored(
                policy::APPLICATION_REGISTRATION,
            ))
            .unwrap_or(ServerCreation::Nobody),
            personal_tokens: feature(Feature::PersonalTokens),
            personal_tokens_never_expire: feature(Feature::PersonalTokensNeverExpire),
            p2p_backup: feature(Feature::P2pBackup),
            p2p_listings: feature(Feature::P2pListings),
            display_names: feature(Feature::DisplayNames),
            onboarding: feature(Feature::Onboarding),
            password_login: feature(Feature::PasswordLogin),
            sfu: feature(Feature::Sfu),
            p2p: feature(Feature::P2p),
            client_other_instances: feature(Feature::ClientOtherInstances),
            server_profiles: feature(Feature::ServerProfiles),
            docs: feature(Feature::Docs),
            scheduled_messages: feature(Feature::ScheduledMessages),
            interactive_docs: feature(Feature::InteractiveDocs),
            member_lists: feature(Feature::MemberLists),
            profile_pictures: feature(Feature::ProfilePictures),
            animated_profile_pictures: feature(Feature::AnimatedProfilePictures),
            gifs: feature(Feature::Gifs),
            custom_embeds: feature(Feature::CustomEmbeds),
            threads: feature(Feature::Threads),
            dm_threads: feature(Feature::DmThreads),
            replies: feature(Feature::Replies),
            forwarding: feature(Feature::Forwarding),
            following: feature(Feature::Following),
            server_onboarding: feature(Feature::ServerOnboarding),
            automations: feature(Feature::Automations),
            reminders: feature(Feature::Reminders),
            fun_effects: feature(Feature::FunEffects),
            device_move: feature(Feature::DeviceMove),
            pow: feature(Feature::Pow),
            pow_who: PowWho::from_text(&stored(PowWho::KEY)).unwrap_or_default(),
            pow_signin: on(trust::settings::SIGNIN),
            pow_pages: feature(Feature::PowPages),
            reactions: feature(Feature::Reactions),
            pins: feature(Feature::Pins),
            polls: feature(Feature::Polls),
            mention_everyone: feature(Feature::MentionEveryone),
            edits: feature(Feature::Edits),
            typing: feature(Feature::Typing),
            video: feature(Feature::Video),
            screen_share: feature(Feature::ScreenShare),
            message_search: feature(Feature::MessageSearch),
            registration: value(Registration::KEY)
                .map_or(Some(Registration::Open), |v| Registration::parse(&v))
                .unwrap_or(Registration::Closed),
            follow_publishes_per_minute: controls::number(
                "follow_publishes_per_minute",
                value("follow_publishes_per_minute").as_deref(),
            )
            .unwrap_or_else(default_follow_publishes_per_minute),
            follows_per_server: controls::number(
                "follows_per_server",
                value("follows_per_server").as_deref(),
            )
            .unwrap_or_else(default_follows_per_server),
            followers_per_channel: controls::number(
                "followers_per_channel",
                value("followers_per_channel").as_deref(),
            )
            .unwrap_or_else(default_followers_per_channel),
            follow_deliveries_per_minute: controls::number(
                "follow_deliveries_per_minute",
                value("follow_deliveries_per_minute").as_deref(),
            )
            .unwrap_or_else(default_follow_deliveries_per_minute),
            follow_queue_max: controls::number(
                "follow_queue_max",
                value("follow_queue_max").as_deref(),
            )
            .unwrap_or_else(default_follow_queue_max),
            follows_per_channel: controls::number(
                "follows_per_channel",
                value("follows_per_channel").as_deref(),
            )
            .unwrap_or_else(default_follows_per_channel),
            upload_expiry_max_days: controls::number(
                upload_expiry::CAP_KEY,
                value(upload_expiry::CAP_KEY).as_deref(),
            )
            .unwrap_or(1),
            server_creation: ServerCreation::from_text(&stored(ServerCreation::KEY))
                .unwrap_or(ServerCreation::Nobody),
            server_joining: ServerJoining::from_text(&stored(ServerJoining::KEY))
                .unwrap_or(ServerJoining::Nobody),
            server_search: on(policy::SERVER_SEARCH),
            dm_creation: DmCreation::from_text(&stored(DmCreation::KEY))
                .unwrap_or(DmCreation::Nobody),
            friend_requests: on(policy::FRIEND_REQUESTS),
            public_reading: on(policy::PUBLIC_READING),
            builtin_server: Builtin::from_stored(value(crate::db::BUILTIN_STATE).as_deref()),
            calls: on(policy::CALLS),
            incoming_webhooks: on(policy::INCOMING_WEBHOOKS),
            profile_visibility: Level::parse(&stored(Level::KEY)).unwrap_or(Level::Shared),
            profile_choices: ProfileChoices::from_text(&stored(ProfileChoices::KEY))
                .unwrap_or(ProfileChoices::Narrower),
            session_addresses: sessions::AddressPolicy::parse(&stored("session_addresses")),
            password_change: TempChange::from_text(&stored(TempChange::KEY))
                .unwrap_or(TempChange::Required),
            temp_password_hours: controls::number(
                policy::TEMP_PASSWORD_HOURS,
                value(policy::TEMP_PASSWORD_HOURS).as_deref(),
            )
            .unwrap_or(1),
            two_factor_remember_days: controls::number(
                REMEMBER_DAYS,
                value(REMEMBER_DAYS).as_deref(),
            )
            .unwrap_or(0),
            protection_totp: policy::ProtectionScope::from_text(&stored(
                policy::ProtectionScope::TOTP,
            ))
            .unwrap_or_default(),
            protection_totp_grace_hours: controls::number(
                policy::ProtectionScope::TOTP_GRACE,
                value(policy::ProtectionScope::TOTP_GRACE).as_deref(),
            )
            .unwrap_or(0),
            protection_backup_phrase: policy::ProtectionScope::from_text(&stored(
                policy::ProtectionScope::PHRASE,
            ))
            .unwrap_or_default(),
            protection_backup_phrase_grace_hours: controls::number(
                policy::ProtectionScope::PHRASE_GRACE,
                value(policy::ProtectionScope::PHRASE_GRACE).as_deref(),
            )
            .unwrap_or(0),
        };
        if let Ok(mut cache) = SETTINGS_CACHE.lock() {
            cache.insert(pool_key(db), (Instant::now(), settings));
        }
        settings
    }

    pub async fn cached(db: &Db) -> Settings {
        let hit = SETTINGS_CACHE.lock().ok().and_then(|cache| {
            cache
                .get(&pool_key(db))
                .filter(|(at, _)| at.elapsed() < SETTINGS_TTL)
                .map(|(_, settings)| *settings)
        });
        match hit {
            Some(settings) => settings,
            None => Settings::load(db).await,
        }
    }

    /// Neither uploads nor P2P attachments: messages are text and emoji only.
    pub fn text_only(&self) -> bool {
        !self.asset_uploads && !self.p2p_attachments
    }

    /// Whether the feature switch is on.
    pub fn on(&self, feature: Feature) -> bool {
        self.feature_on(feature.switch()).unwrap_or(false)
    }

    /// The site switch of the registry's feature `f`, by its key; none for a feature without one.
    pub fn feature_on(&self, f: &rchat_settings::features::FeatureSwitch) -> Option<bool> {
        let key = f.site?.key();
        macro_rules! switch_fields {
            ($($field:ident),+ $(,)?) => {
                $(if key == stringify!($field) {
                    return Some(self.$field);
                })+
            };
        }
        switch_fields![
            asset_previews,
            asset_uploads,
            p2p_attachments,
            guests_enabled,
            outgoing_webhooks,
            push,
            push_peer_wakes,
            server_reports,
            instance_reports,
            widgets,
            widget_chat,
            vanity_links,
            guest_chat_enabled,
            guest_voice_enabled,
            widget_read_links,
            widget_bridge,
            e2ee,
            e2ee_compliance,
            backup_phrase,
            two_factor,
            oauth_provider,
            application_admin_scope,
            application_metadata_documents,
            personal_tokens,
            personal_tokens_never_expire,
            p2p_backup,
            p2p_listings,
            display_names,
            onboarding,
            password_login,
            sfu,
            p2p,
            client_other_instances,
            server_profiles,
            docs,
            scheduled_messages,
            interactive_docs,
            member_lists,
            profile_pictures,
            animated_profile_pictures,
            gifs,
            custom_embeds,
            threads,
            dm_threads,
            replies,
            forwarding,
            following,
            server_onboarding,
            automations,
            reminders,
            fun_effects,
            device_move,
            pow,
            pow_pages,
            reactions,
            pins,
            polls,
            mention_everyone,
            edits,
            typing,
            video,
            screen_share,
            message_search,
            server_search,
            friend_requests,
            public_reading,
            calls,
            incoming_webhooks,
        ];
        None
    }

    /// New accounts with a password: registration is open and password sign-in is on.
    pub fn password_signup(&self) -> bool {
        self.password_login && self.registration == Registration::Open
    }

    pub fn forget(db: &Db) {
        if let Ok(mut cache) = SETTINGS_CACHE.lock() {
            cache.remove(&pool_key(db));
        }
    }

    /// Takes the settings a `settings_changed` event carries as the current ones, so what
    /// acts on the event doesn't read the values from before it.
    pub fn keep(db: &Db, settings: Settings) {
        if let Ok(mut cache) = SETTINGS_CACHE.lock() {
            cache.insert(pool_key(db), (Instant::now(), settings));
        }
    }

    /// Keeps this process's cached settings and lists current: reloads them whenever
    /// `settings_changed` arrives, from this process or from another one over the bus, ends the
    /// calls a switch no longer allows, and takes out of voice who can no longer open a server.
    pub fn follow(state: &AppState) -> tokio::task::JoinHandle<()> {
        let mut changes = state.hub.settings_changes();
        let state = state.clone();
        tokio::spawn(async move {
            while changes.changed().await.is_ok() {
                let settings = Settings::load(&state.db).await;
                if !settings.guest_voice_enabled || !settings.guests_enabled {
                    for server in state.hub.room_servers() {
                        crate::ws::guests_out_of_voice(&state.hub, &server);
                    }
                }
                policy::Policy::load(&state.db).await;
                crate::ws::end_switched_off(&state).await;
                crate::ws::evict_closed_voice(&state).await;
            }
        })
    }
}

pub async fn require_guest_ok(db: &Db, user: Option<&User>) -> Result<(), ApiError> {
    match user {
        Some(_) => Ok(()),
        None => match Settings::cached(db).await.guests_enabled {
            true => Ok(()),
            false => Err(ApiError::off_site(
                StatusCode::UNAUTHORIZED,
                "Guest access is disabled",
                &rchat_settings::items::GUESTS_ENABLED,
            )),
        },
    }
}

pub(crate) const GRANTS_MAX: usize = 100;

/// Grants have the form of `auth::new_token`: 64 lowercase hex characters.
pub(crate) fn grant_shaped(grant: &str) -> bool {
    grant.len() == 64
        && grant
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// A comma-separated grant list: well-formed grants only, without repeats, at most
/// `GRANTS_MAX`.
pub(crate) fn parse_grants<'a>(lists: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut seen = HashSet::new();
    lists
        .into_iter()
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .filter(|s| grant_shaped(s) && seen.insert(*s))
        .take(GRANTS_MAX)
        .map(str::to_string)
        .collect()
}

pub(crate) fn header_grants(headers: &HeaderMap) -> Vec<String> {
    parse_grants(headers.get("x-guest-grant").and_then(|v| v.to_str().ok()))
}

pub use rchat_content::mentions::NAME_MAX;
pub const SLOWMODE_MAX: i64 = 21600;
pub const TOPIC_MAX: usize = 1024;

pub fn check_len(text: &str, max: usize, what: &str) -> Result<(), ApiError> {
    match text.chars().count() > max {
        true => Err(ApiError::invalid(
            format!("{what} must be at most {max} characters"),
            &what.to_lowercase().replace(' ', "_"),
        )),
        false => Ok(()),
    }
}

pub use rchat_place::colors::valid as valid_color;

impl Settings {
    pub fn blocks(&self, target: ProfanityTarget, text: &str) -> bool {
        let targets = self.profanity_targets;
        let strict = self.profanity_strict_file_names && targets.file_names;
        let read = |links: bool| match strict {
            true => is_profane_strict(text, links),
            false => is_profane(text, links),
        };
        let profane = || match target {
            ProfanityTarget::Messages => read(targets.links),
            ProfanityTarget::FileNames => match strict {
                true => is_profane_file_name_strict(text),
                false => is_profane_file_name(text),
            },
            ProfanityTarget::Usernames
            | ProfanityTarget::ServerNames
            | ProfanityTarget::ChannelNames
            | ProfanityTarget::RoleNames
            | ProfanityTarget::Bios
            | ProfanityTarget::ChannelTopics
            | ProfanityTarget::CategoryNames => read(true),
        };
        self.profanity_filter && targets.get(target.switch()) && off_worker(profane)
    }

    pub fn check_profanity(&self, target: ProfanityTarget, text: &str) -> Result<(), ApiError> {
        match self.blocks(target, text) {
            true => Err(ApiError::invalid(
                "Content blocked by profanity filter",
                target.field(),
            )),
            false => Ok(()),
        }
    }
}

// Runs a check that can take a while (the profanity matcher on a long text) off the async worker
// of the server's runtime, so the other requests on that worker keep going.
fn off_worker<T>(check: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(tokio::runtime::RuntimeFlavor::MultiThread) => tokio::task::block_in_place(check),
        _ => check(),
    }
}

pub async fn check_profanity(db: &Db, target: ProfanityTarget, text: &str) -> Result<(), ApiError> {
    Settings::cached(db).await.check_profanity(target, text)
}

pub use oauth::principal::Principal;

pub struct Authed(pub User);
pub struct MaybeAuthed(pub Option<User>);

pub const AUTH_UNAVAILABLE: &str = "Cannot check your session right now. Try again soon";

fn auth_unavailable(e: sqlx::Error) -> ApiError {
    tracing::warn!("session lookup failed: {e}");
    ApiError::unavailable(AUTH_UNAVAILABLE, None)
}

/// The realtime sign-in and session checks: `token_row` for the socket layer.
pub(crate) async fn socket_session(
    _: &crate::ws::Layer,
    db: &Db,
    limits: &crate::limits::Limits,
    now: i64,
    token: &str,
) -> sqlx::Result<Option<AnyRow>> {
    token_row(db, limits, now, token).await
}

/// The account row of session `token` at `now`, with `session_created_at` and
/// `session_used_at`: `None` for an unknown token, an account being deleted, or a session past
/// `SESSION_MAX_AGE_SECS` or idle past `SESSION_IDLE_SECS`. REST sign-in and the realtime
/// sign-in and session checks all use it. Never answers a client.
async fn token_row(
    db: &Db,
    limits: &crate::limits::Limits,
    now: i64,
    token: &str,
) -> sqlx::Result<Option<AnyRow>> {
    session_row(db, limits, now, "t.token", &crate::db::secret_key(token)).await
}

/// `token_row` of the session whose `key` (`t.token`, its stored token, or `t.session_id`, its
/// handle) is `value`.
async fn session_row(
    db: &Db,
    limits: &crate::limits::Limits,
    now: i64,
    key: &'static str,
    value: &str,
) -> sqlx::Result<Option<AnyRow>> {
    crate::db::count_session_lookup(db);
    let (born_after, used_after) = limits.session_cutoffs(now);
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT u.*, t.created_at AS session_created_at, t.last_used_at AS session_used_at, t.sso_two_factor, CASE WHEN t.sso_provider IS NOT NULL AND COALESCE(t.sign_in_method,'sso')='sso' AND t.sso_two_factor IS NULL THEN t.amr END AS sso_amr, t.address_at, COALESCE((SELECT value FROM settings WHERE key = 'session_addresses'), 'off') AS address_policy, (SELECT COUNT(*) FROM sso_links l WHERE l.username = u.username) AS sso_links, tp.issued_at AS temp_issued_at, tp.expires_at AS temp_expires_at FROM tokens t JOIN users u ON u.username = t.username LEFT JOIN temp_passwords tp ON tp.username = u.username WHERE {key} = $1 AND u.suspended_at IS NULL AND u.password_hash <> '!purging' AND t.created_at >= $2 AND (t.last_used_at >= $3 OR t.created_at >= $3)",
    )))
    .bind(value)
    .bind(born_after)
    .bind(used_after)
    .fetch_optional(db)
    .await
}

/// The account of the live session whose handle is `handle`, refused like `session_for_token`.
pub(crate) async fn user_for_handle(
    state: &AppState,
    handle: &str,
) -> Result<Option<User>, ApiError> {
    let row = session_row(
        &state.db,
        &state.limits,
        state.clock.unix(),
        "t.session_id",
        handle,
    )
    .await
    .map_err(auth_unavailable)?;
    let Some(user) = row
        .map(|row| User::from_row(&row))
        .transpose()
        .map_err(auth_unavailable)?
    else {
        return Ok(None);
    };
    two_factor::requirements::check(&state.db, &user, state.clock.unix()).await?;
    Ok(Some(user))
}

/// Whether the sessions of `user` may only change the password, read the account and sign
/// out: the account still has a temporary password, and the instance requires the change or
/// the temporary password has expired. Settings that can't be read count as `required`.
pub(crate) async fn restricted(db: &Db, user: &User, at: i64) -> bool {
    match user.temp {
        Some(temp) => {
            temp.expired(at) || Settings::cached(db).await.password_change == TempChange::Required
        }
        None => false,
    }
}

/// The account of a session token. `Ok(None)` only when no live account has that token; any
/// other failure (pool closed or starved, query or row errors) is a 503, so clients keep the
/// token and retry. A session that must change its temporary password first is refused with
/// 403 `Change your password first`.
pub(crate) async fn user_for_token(
    state: &AppState,
    token: &str,
) -> Result<Option<User>, ApiError> {
    Ok(session_for_token(state, token).await?.map(|(user, _)| user))
}

/// The account of session `token` and when that session was created, with the errors of
/// `user_for_token`.
pub(crate) async fn session_for_token(
    state: &AppState,
    token: &str,
) -> Result<Option<(User, i64)>, ApiError> {
    let Some(caller) = any_session(state, token).await? else {
        return Ok(None);
    };
    two_factor::requirements::check_session(state, &caller.user, caller.stored()).await?;
    Ok(Some((caller.user, caller.session_created_at)))
}

/// Who the bearer token of a request names.
#[derive(Clone)]
pub(crate) struct ResolvedCaller {
    pub user: User,
    pub session_created_at: i64,
    /// The account is linked to a sign-in provider.
    pub sso: bool,
    stored: String,
}

impl ResolvedCaller {
    /// The session token as the database stores it.
    pub fn stored(&self) -> &str {
        &self.stored
    }
}

/// The caller a request's bearer token names: none without a token or for one no live session
/// has. A session that must change its temporary password is a caller like any other here;
/// the extractors refuse it. A lookup that fails is a 503.
pub(crate) async fn resolve_caller(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Option<ResolvedCaller>, ApiError> {
    match bearer_token(headers) {
        Some(token) => match oauth::principal::kind(token) {
            Some(kind) => oauth::principal::resolve(state, token, kind).await,
            None => any_session(state, token).await,
        },
        None => Ok(None),
    }
}

/// Resolve a session before the extractor decides whether it needs unrestricted access.
async fn any_session(state: &AppState, token: &str) -> Result<Option<ResolvedCaller>, ApiError> {
    let row = token_row(&state.db, &state.limits, state.clock.unix(), token)
        .await
        .map_err(auth_unavailable)?;
    if let Some(row) = &row {
        sessions::record_use(
            state,
            token,
            &row.try_get::<String, _>("address_policy")
                .map_err(auth_unavailable)?,
            row.try_get("address_at").map_err(auth_unavailable)?,
        )
        .await
        .map_err(auth_unavailable)?;
    }
    row.map(|row| {
        Ok(ResolvedCaller {
            user: User::from_row(&row)?,
            session_created_at: row.try_get("session_created_at")?,
            sso: row.try_get::<i64, _>("sso_links")? > 0,
            stored: crate::db::secret_key(token),
        })
    })
    .transpose()
    .map_err(auth_unavailable)
}

/// The token of an `Authorization: Bearer <token>` header.
pub(crate) fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
}

pub(crate) fn unauthorized() -> ApiError {
    crate::api::access::unauthorized()
}

/// Marks that a request uses its session, unless it says it runs in the background.
pub(crate) const BACKGROUND: &str = "x-background";

/// Use the same session resolution for setup and regular requests, including a lookup
/// already made by the proof-of-work gate.
async fn bearer_caller(
    parts: &Parts,
    state: &AppState,
) -> Result<Option<ResolvedCaller>, ApiError> {
    let Some(token) = bearer_token(&parts.headers) else {
        return Ok(None);
    };
    let caller = match parts.extensions.get::<trust::gate::Resolved>() {
        Some(resolved) => resolved.0.clone(),
        None => any_session(state, token).await?,
    };
    if caller
        .as_ref()
        .is_some_and(|c| c.user.principal.grant().is_none())
        && !parts.headers.contains_key(BACKGROUND)
    {
        crate::db::queue_token_touch(&state.db, &crate::db::secret_key(token));
    }
    Ok(caller)
}

async fn bearer_user(parts: &Parts, state: &AppState) -> Result<Option<User>, ApiError> {
    let Some(caller) = bearer_caller(parts, state).await? else {
        return Ok(None);
    };
    if caller.user.principal.grant().is_none() {
        two_factor::requirements::check_session(state, &caller.user, caller.stored()).await?;
    }
    Ok(Some(caller.user))
}

/// Only for reading the account, changing a password and signing out.
pub(crate) struct SetupUser(pub User);

impl FromRequestParts<AppState> for SetupUser {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let caller = bearer_caller(parts, state)
            .await?
            .ok_or_else(unauthorized)?;
        Ok(Self(caller.user))
    }
}

async fn require_token(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let user = media_cookie::reader(&state, req.headers()).await;
    match user {
        Ok(Some(_)) => next.run(req).await,
        Ok(None) => unauthorized().into_response(),
        Err(e) => e.into_response(),
    }
}

impl FromRequestParts<AppState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Authed, ApiError> {
        match bearer_user(parts, state).await? {
            Some(user) => Ok(Authed(user)),
            None => Err(unauthorized()),
        }
    }
}

impl FromRequestParts<AppState> for MaybeAuthed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<MaybeAuthed, ApiError> {
        Ok(MaybeAuthed(bearer_user(parts, state).await?))
    }
}

pub fn routes(
    state: AppState,
    roles: &Roles,
    key: ClientIp,
    swagger_ui: Option<&str>,
) -> Router<AppState> {
    let limits = state.limits.clone();
    let strict = http::layer(
        http::bucket(
            limits.rate_limit_strict_burst,
            limits.rate_limit_strict_per_second,
        ),
        key.clone(),
    );
    let invite_bucket = || {
        http::bucket(
            limits.rate_limit_invite_burst,
            limits.rate_limit_invite_per_second,
        )
    };
    let invite = || http::layer(invite_bucket(), key.clone());
    let shared = state.bus.as_ref().map(crate::bus::Bus::shared);
    let across = |name| http::shared_layer(invite_bucket(), key.clone(), shared.clone(), name);
    let upload_body = DefaultBodyLimit::max(state.limits.upload_body_bytes());
    let mut router = Router::new();
    if roles.api || roles.web {
        router = router.route("/widgets/{id}/framing", get(widgets::framing));
    }
    if roles.api {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async {
                auth::dummy_hash().await;
            });
        }
        let invite_routes = Router::new()
            .route("/invites/{name}", get(servers::get_invite))
            .route("/invites/{name}/metadata", get(servers::invite_metadata))
            .route("/invite_codes/{code}", get(servers::get_invite_code))
            .route_layer(across("invites"))
            .merge(
                Router::new()
                    .route("/servers/{name}/join", post(oauth::servers::join))
                    .route_layer(across("joins")),
            );
        let strict_routes = Router::new()
            .route("/auth/register", post(auth::register))
            .route("/auth/login", post(auth::login))
            .route("/auth/oidc/{provider}/start", get(oidc::start))
            .route("/auth/oidc/{provider}/callback", get(oidc::callback))
            .route("/me/sso/ticket", post(oidc::ticket))
            .route("/auth/oidc/client-consent", post(oidc::client_consent))
            .route("/auth/oidc/exchange", post(oidc::exchange))
            .route(
                "/auth/forward/exchange",
                post(forward_auth::forward_exchange),
            )
            .route(
                "/auth/oidc/exchange/confirmation",
                post(oidc::exchange_confirmation),
            )
            .route("/auth/words/{username}", get(auth::words))
            .route("/auth/recovery/challenge", post(recovery::challenge))
            .route("/auth/recovery", post(recovery::recover))
            .route("/auth/second_factor", post(two_factor::sign_in::finish))
            .route("/me/password", post(auth::change_password))
            .route(
                "/me/recovery",
                put(recovery::set_phrase).delete(recovery::remove_phrase),
            )
            .route("/me/two_factor", delete(two_factor::off))
            .route(
                "/me/two_factor/totp",
                post(two_factor::begin).put(two_factor::confirm),
            )
            .route(
                "/me/two_factor/recovery_codes",
                post(two_factor::recovery_codes),
            )
            .route(
                "/me/delete",
                post(account_deletion::request).delete(account_deletion::cancel),
            )
            .route(
                "/me/p2p_backup/{ik}",
                put(p2p_backup::put_backup).delete(p2p_backup::delete_backup),
            )
            .route(
                "/me/avatar",
                put(avatars::put_my_avatar).delete(avatars::delete_my_avatar),
            )
            .route(
                "/servers/{name}/icon",
                put(avatars::put_server_icon).delete(avatars::delete_server_icon),
            )
            .route(
                "/servers/{name}/profile/avatar",
                put(profiles::put_profile_avatar).delete(profiles::delete_profile_avatar),
            )
            .route(
                "/me/p2p_backup/{ik}/versions/{version}",
                delete(p2p_backup::delete_version),
            )
            .route(
                "/me/p2p_identity/{ik}",
                put(p2p_identity::put_identity).delete(p2p_identity::delete_identity),
            )
            .route("/e2ee/me/identity", put(e2ee::devices::put_identity))
            .route(
                "/e2ee/backup",
                put(e2ee::backup::put_backup).delete(e2ee::backup::delete_backup),
            )
            .route("/e2ee/backup/items", put(e2ee::backup::put_items))
            .route("/e2ee/devices", post(e2ee::devices::register_device))
            .route("/e2ee/devices/{id}/approve", post(e2ee::devices::approve))
            .route("/servers/{name}/guest_access", post(servers::guest_access))
            .route("/widgets/{id}/guest-access", post(widgets::guest_access))
            .route("/servers", post(servers::create_server))
            .route("/admin/servers", post(admin::create_server_for))
            .route(
                "/admin/applications/{id}/may_ask_admin",
                post(oauth::admin_scope::admin_allow_admin_scope)
                    .delete(oauth::admin_scope::admin_disallow_admin_scope),
            )
            .route("/admin/users", post(admin_users::create_account))
            .route(
                "/admin/protections",
                get(admin_users::protection_counts::counts),
            )
            .route(
                "/admin/users/{username}/two_factor/reset",
                post(admin_users::protections::reset_two_factor),
            )
            .route(
                "/admin/users/{username}/protections/more_time",
                post(admin_users::protections::more_time),
            )
            .route("/admin/brand/{kind}", put(brand::put_asset))
            .route(
                "/admin/users/{username}/temp_password",
                post(admin_users::reset_password),
            )
            .route("/servers/{name}", patch(servers::update_server))
            .route(
                "/servers/{name}/onboarding",
                put(onboarding::put_onboarding),
            )
            .route(
                "/servers/{name}/onboarding/reprompt",
                post(onboarding::reprompt),
            )
            .route(
                "/servers/{name}/automations",
                post(automations::create_automation),
            )
            .route(
                "/servers/{name}/automations/test",
                post(automations::try_automation),
            )
            .route(
                "/servers/{name}/automations/paused",
                put(automations::pause_automations),
            )
            .route(
                "/servers/{name}/role_memory",
                put(automations::set_role_memory),
            )
            .route("/servers/{name}/tickets", get(tickets::list))
            .route("/servers/{name}/commands", get(commands::list))
            .route(
                "/me/reminders",
                get(reminders::list).post(reminders::create),
            )
            .route(
                "/me/reminders/{id}",
                patch(reminders::snooze).delete(reminders::delete),
            )
            .route(
                "/servers/{name}/commands/{command}/run",
                post(commands::run),
            )
            .route("/channels/{id}/ticket", get(tickets::get_ticket))
            .route("/channels/{id}/ticket/claim", post(tickets::claim))
            .route("/channels/{id}/ticket/close", post(tickets::close))
            .route("/channels/{id}/ticket/reopen", post(tickets::reopen))
            .route(
                "/channels/{id}/ticket/people/{username}",
                post(tickets::add_person).delete(tickets::remove_person),
            )
            .route(
                "/servers/{name}/automations/{id}",
                patch(automations::update_automation).delete(automations::delete_automation),
            )
            .route(
                "/servers/{name}/automations/{id}/takeover",
                post(automations::take_over_automation),
            )
            .route(
                "/servers/{name}/automations/{id}/post",
                post(automations::post_role_panel),
            )
            .route(
                "/servers/{name}/features",
                patch(place_features::update_server_features),
            )
            .route(
                "/servers/{name}/passwords",
                post(passwords::create_password),
            )
            .route(
                "/servers/{name}/invite",
                post(passwords::make_standing_invite),
            )
            .route("/servers/{name}/available", get(servers::server_available))
            .route("/reports", post(reports::create_report))
            .route(
                "/servers/{name}/reports/export",
                get(reports::export::export_reports),
            )
            .route("/admin/reports/export", get(admin::export_reports))
            .route("/identity/p2p_binding", post(instance::p2p_binding))
            .route("/bridge/join", post(bridge::bridge_join))
            .route(
                "/config_shares",
                get(config_shares::list_shares).post(config_shares::create_share),
            )
            .route(
                "/config_shares/{id}",
                get(config_shares::get_share).delete(config_shares::delete_share),
            )
            .route(
                "/move/slots",
                post(device_move::create_slot).layer(axum::Extension(key.clone())),
            )
            .route("/move/grants", post(device_move::grants::create_grant))
            .route("/auth/move", post(device_move::grants::redeem))
            .route(
                "/move/claims",
                post(device_move::claim_slot).layer(axum::Extension(key.clone())),
            )
            .route("/servers/{name}/webhooks", post(webhooks::create_webhook))
            .route(
                "/servers/{name}/webhooks/{id}/token",
                post(webhooks::reset_token),
            )
            .route("/p2p/hooks", post(webhooks::p2p::create_hook))
            .route("/p2p/out_hooks", post(webhooks::p2p_out::create_out_hook))
            .route(
                "/p2p/out_hooks/{id}/secret",
                post(webhooks::p2p_out::reset_out_secret),
            )
            .route(
                "/p2p/out_hooks/{id}/test",
                post(webhooks::p2p_out::test_out_hook),
            )
            .route(
                "/p2p/hooks/{id}/token",
                post(webhooks::p2p::reset_hook_token),
            )
            .route(
                "/servers/{name}/outgoing_webhooks",
                post(webhooks::create_outgoing),
            )
            .route(
                "/servers/{name}/outgoing_webhooks/{id}/secret",
                post(webhooks::reset_secret),
            )
            .route(
                "/servers/{name}/outgoing_webhooks/{id}/test",
                post(webhooks::test_outgoing),
            )
            .route_layer(strict.clone());
        let invite_routes = invite_routes.merge(
            Router::new()
                .route(
                    "/webhooks/{id}/{token}",
                    get(webhooks::webhook_info)
                        .post(webhooks::execute)
                        .layer(upload_body),
                )
                .route("/p2p/hooks/{id}/{token}", post(webhooks::p2p::execute_hook))
                .route(
                    "/webhooks/{id}/{token}/messages/{message_id}",
                    patch(webhooks::edit_hook_message).delete(webhooks::delete_hook_message),
                )
                .route_layer(invite()),
        );
        router = router.merge(api_routes(
            state.clone(),
            strict_routes,
            invite_routes,
            swagger_ui,
        ));
        router = router.route(
            "/p2p/pipe",
            get(bridge::pipe).layer(axum::Extension(key.clone())),
        );
        router = router.route("/move/relay", get(device_move::relay_socket));
    }
    if roles.gateway {
        router = router.route(
            "/ws",
            get(crate::ws::handler).layer(axum::Extension(key.clone())),
        );
    }
    if roles.sfu {
        router = router.route("/sfu/ws", get(crate::sfu::signal::sfu_socket));
    }
    if roles.media {
        let upload = Router::new()
            .route("/media", post(media::upload_media).layer(upload_body))
            .route_layer(strict);
        router = router
            .merge(upload)
            .route("/media/{id}", get(media::download_media));
    }
    if roles.search {
        router = router
            .route("/search", disappearing::history(get(messages::search)))
            .route("/server_search", get(servers::search_servers));
    }
    if roles.compliance {
        router = router.route(
            "/admin/e2ee/compliance/export",
            get(e2ee::compliance::export),
        );
    }
    router
        .layer(from_fn_with_state(state.clone(), staff_audit::with_request))
        .layer(from_fn(audit::with_reason))
        .layer(from_fn({
            let key = key.clone();
            move |req: Request, next: Next| trust::gate::gate(state.clone(), key.clone(), req, next)
        }))
        .layer(from_fn(move |req: Request, next: Next| {
            let ip = key.exact(req.extensions(), req.headers());
            let budget_ip = ip
                .map(budget::group)
                .unwrap_or(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
            let client = sessions::RequestClient::from_request(ip, &req);
            sessions::with_client(client, budget::with_client(budget_ip, req, next))
        }))
}

fn api_routes(
    state: AppState,
    strict_routes: Router<AppState>,
    invite_routes: Router<AppState>,
    swagger_ui: Option<&str>,
) -> Router<AppState> {
    Router::new()
        .route("/me", get(auth::me).patch(auth::patch_me))
        .route("/avatars/{file}", get(oauth::userinfo::provider_avatar))
        .route("/avatars/{id}/{size}", get(avatars::get_avatar))
        .route("/avatars/{id}/{size}/animated", get(avatars::get_animated))
        .route("/push/config", get(push::config))
        .route("/pow/challenge", post(trust::endpoints::challenge))
        .route("/pow/token", post(trust::endpoints::token))
        .route("/pow/status", get(trust::endpoints::status))
        .route("/pow/pass", post(trust::pages::pass))
        .route("/me/push/mobile", post(push::register_mobile))
        .route("/me/push/rules", get(push::get_rules).put(push::put_rules))
        .route(
            "/me/push/subscriptions",
            get(push::list_devices).post(push::register_device),
        )
        .route("/me/push/subscriptions/{id}", delete(push::remove_device))
        .route("/me/presence", get(presence::my_presence))
        .route("/me/push/wakes/{device}", put(push::peer_wake::accept))
        .route(
            "/me/push/wakes/{device}/{target}",
            delete(push::peer_wake::forget),
        )
        .route("/push/peer_wake", post(push::peer_wake::request))
        .route(
            "/move/grants/{id}",
            delete(device_move::grants::revoke_grant),
        )
        .route("/me/sessions", get(sessions::account_sessions))
        .route(
            "/applications",
            get(applications::list_applications).post(applications::register_application),
        )
        .route(
            "/applications/metadata",
            post(oauth::cimd::preview_metadata),
        )
        .route(
            "/applications/metadata/adopt",
            post(oauth::cimd::adopt_metadata),
        )
        .route(
            "/applications/{id}",
            get(applications::get_application)
                .patch(applications::changes::edit_application)
                .delete(applications::changes::delete_application),
        )
        .route(
            "/applications/{id}/members",
            get(applications::members::application_members)
                .post(applications::members::invite_application_member),
        )
        .route(
            "/applications/{id}/members/{uid}",
            delete(applications::members::remove_application_member),
        )
        .route(
            "/applications/invitations",
            get(applications::members::application_invitations),
        )
        .route(
            "/applications/{id}/invitation",
            post(applications::members::answer_application_invitation),
        )
        .route(
            "/applications/{id}/proposals",
            get(applications::proposals::votes::application_proposals),
        )
        .route(
            "/applications/{id}/proposals/{key}/vote",
            post(applications::proposals::votes::vote_application),
        )
        .route(
            "/applications/{id}/removals",
            get(applications::restores::application_removals),
        )
        .route(
            "/applications/{id}/removals/{key}/restore",
            post(applications::restores::restore_application),
        )
        .route("/oauth/servers", get(oauth::servers::approved_servers))
        .route(
            "/oauth/servers/{key}/member",
            get(oauth::servers::approved_member),
        )
        .route("/oauth/device", post(oauth::device::review_device))
        .route("/oauth/device/decision", post(oauth::device::decide_device))
        .route(
            "/oauth/requests/{handle}",
            get(oauth::requests::authorization_request),
        )
        .route(
            "/oauth/requests/{handle}/decision",
            post(oauth::requests::decide_authorization),
        )
        .route(
            "/applications/{id}/public",
            get(applications::application_card),
        )
        .route(
            "/applications/{id}/audit",
            get(applications::application_audit),
        )
        .route(
            "/applications/{id}/icon",
            get(applications::icons::application_icon)
                .put(applications::icons::set_application_icon)
                .delete(applications::icons::reset_application_icon),
        )
        .route(
            "/applications/{id}/secrets",
            post(applications::secrets::issue_application_secret),
        )
        .route(
            "/applications/{id}/secrets/{key}",
            delete(applications::secrets::revoke_application_secret),
        )
        .route("/me/grants", get(grants::connected_applications))
        .route(
            "/me/grants/{id}",
            patch(grants::narrow_grant).delete(grants::remove_connection),
        )
        .route(
            "/me/grants/{id}/sign_out",
            post(grants::sign_out_application),
        )
        .route(
            "/me/grants/{id}/activity",
            get(grants::activity::application_activity),
        )
        .route(
            "/me/tokens",
            get(tokens::list_tokens)
                .post(tokens::create_token)
                .delete(tokens::revoke_tokens),
        )
        .route(
            "/me/tokens/{id}",
            patch(tokens::patch_token).delete(tokens::revoke_token),
        )
        .route("/me/tokens/{id}/rotate", post(tokens::rotate_token))
        .route("/me/media_cookie", post(media_cookie::media_cookie))
        .route("/me/sessions/{id}", delete(sessions::revoke_session))
        .route(
            "/me/sessions/sign_out_others",
            post(sessions::sign_out_others),
        )
        .route("/me/sessions/notice", get(sessions::session_notice))
        .route(
            "/me/sessions/notice/dismiss",
            post(sessions::dismiss_session_notice),
        )
        .route("/me/sso", get(oidc::list))
        .route("/me/sso/{provider}", delete(oidc::unlink))
        // The static ticket path also matches DELETE for a provider named "ticket".
        .route("/me/sso/ticket", delete(oidc::unlink_ticket_provider))
        .route("/me/recovery", get(recovery::status))
        .route("/me/two_factor", get(two_factor::status))
        .route("/me/protections", get(two_factor::requirements::status))
        .route(
            "/me/trusted_devices",
            get(two_factor::devices::list).delete(two_factor::devices::forget_every),
        )
        .route(
            "/me/trusted_devices/{id}",
            delete(two_factor::devices::forget_one),
        )
        .route("/me/p2p_backup", get(p2p_backup::list_backups))
        .route("/me/p2p_backup/{ik}", get(p2p_backup::get_backup))
        .route(
            "/me/p2p_backup/{ik}/versions",
            get(p2p_backup::list_versions),
        )
        .route(
            "/me/p2p_backup/{ik}/versions/{version}",
            get(p2p_backup::get_version),
        )
        .route("/me/p2p_identity", get(p2p_identity::list_identities))
        .route("/p2p/listings", get(p2p_listings::list_listings))
        .route(
            "/p2p/listings/{room}",
            put(p2p_listings::put_listing).delete(p2p_listings::delete_listing),
        )
        .route("/p2p/listing_search", get(p2p_listings::search_listings))
        .route("/p2p/hooks", get(webhooks::p2p::list_hooks))
        .route("/p2p/hooks/{id}", delete(webhooks::p2p::delete_hook))
        .route("/p2p/hooks/{id}/posts", get(webhooks::p2p::list_posts))
        .route("/p2p/hooks/{id}/posts/ack", post(webhooks::p2p::ack_posts))
        .route("/bridge", get(bridge::bridge_card))
        .route(
            "/bridge/publications/{room}",
            get(bridge::bridge_publication),
        )
        .route("/internal/bridge/link", get(bridge::link))
        .route("/p2p/out_hooks", get(webhooks::p2p_out::list_out_hooks))
        .route(
            "/p2p/out_hooks/{id}",
            patch(webhooks::p2p_out::update_out_hook).delete(webhooks::p2p_out::delete_out_hook),
        )
        .route(
            "/p2p/out_hooks/{id}/deliveries",
            get(webhooks::p2p_out::list_out_deliveries),
        )
        .route(
            "/p2p/out_hooks/{id}/events",
            post(webhooks::p2p_out::push_out_events),
        )
        .route("/rooms/{publication}", get(rooms::room_view))
        .route(
            "/rooms/{publication}/channels/{channel}/messages",
            disappearing::history(get(rooms::room_messages)),
        )
        .route("/me/p2p_identity/{ik}", get(p2p_identity::get_identity))
        .route("/e2ee/me", get(e2ee::devices::get_me))
        .route("/e2ee/backup", get(e2ee::backup::get_backup))
        .route("/e2ee/backup/items", get(e2ee::backup::list_items))
        .route("/e2ee/me/account", put(e2ee::devices::put_account))
        .route(
            "/e2ee/devices/{id}/bind",
            get(e2ee::devices::bind_challenge).post(e2ee::devices::bind),
        )
        .route(
            "/e2ee/devices/{id}/keypackages",
            post(e2ee::devices::upload_keypackages),
        )
        .route("/e2ee/devices/{id}/approval", get(e2ee::devices::approval))
        .route("/e2ee/devices/{id}", patch(e2ee::devices::rename))
        .route("/e2ee/devices/{id}/revoke", post(e2ee::devices::revoke))
        .route("/e2ee/devices/{id}/share", get(e2ee::devices::share))
        .route(
            "/e2ee/users/{username}/devices",
            get(e2ee::devices::user_devices),
        )
        .route(
            "/e2ee/groups/{gid}",
            get(e2ee::groups::get_group).put(e2ee::groups::put_group),
        )
        .route("/e2ee/groups/{gid}/commit", post(e2ee::groups::commit))
        .route("/dms/{id}/e2ee_group", post(e2ee::spaces::dm_group))
        .route(
            "/messages/{id}/annotations",
            get(e2ee::annotations::list).post(e2ee::annotations::annotate),
        )
        .route(
            "/messages/{id}/annotations/{aid}",
            delete(e2ee::annotations::remove),
        )
        .route(
            "/e2ee/groups/{gid}/self_update",
            post(e2ee::upkeep::self_update),
        )
        .route("/e2ee/groups/{gid}/leave", post(e2ee::upkeep::leave))
        .route("/e2ee/groups/{gid}/rejoin", post(e2ee::upkeep::rejoin))
        .route("/e2ee/groups/{gid}/problem", post(e2ee::upkeep::problem))
        .route("/e2ee/groups/{gid}/members", get(e2ee::upkeep::members))
        .route(
            "/e2ee/groups/{gid}/external_commit",
            post(e2ee::external::external_commit),
        )
        .route("/e2ee/welcomes", get(e2ee::welcomes::list_welcomes))
        .route(
            "/e2ee/welcomes/{id}",
            delete(e2ee::welcomes::delete_welcome),
        )
        .route("/e2ee/groups/{gid}/tree", get(e2ee::welcomes::tree))
        .route(
            "/e2ee/groups/{gid}/group_info",
            get(e2ee::welcomes::group_info),
        )
        .route(
            "/e2ee/groups/{gid}/handshakes",
            get(e2ee::groups::handshakes),
        )
        .route(
            "/auth/oidc/{provider}/backchannel_logout",
            post(oidc::backchannel_logout).layer(axum::extract::DefaultBodyLimit::max(16 * 1024)),
        )
        .route("/auth/logout", post(auth::logout))
        .route("/me/servers", get(servers::list_my_servers))
        .route("/users/search", get(users::search))
        .route("/users/{username}/profile", get(users::profile))
        .route("/users/{username}/card", get(users::card))
        .route(
            "/servers/{name}",
            get(servers::get_server).delete(servers::delete_server),
        )
        .route(
            "/servers/{name}/moderators_without_two_factor",
            get(servers::moderators_without_two_factor),
        )
        .route("/servers/{name}/members", get(servers::list_members))
        .route(
            "/servers/{name}/members/search",
            get(member_search::search_members),
        )
        .route("/servers/{name}/interacted", get(servers::list_interacted))
        .route("/servers/{name}/mentions", get(servers::mentions))
        .route("/servers/{name}/leave", post(servers::leave_server))
        .route("/servers/{name}/channels", post(servers::create_channel))
        .route(
            "/servers/{name}/categories",
            post(categories::create_category),
        )
        .route("/servers/{name}/layout", put(categories::reorder_layout))
        .route(
            "/servers/{name}/separators",
            post(separators::create_separator),
        )
        .route(
            "/categories/{id}",
            patch(categories::rename_category).delete(categories::delete_category),
        )
        .route(
            "/separators/{id}",
            patch(separators::update_separator).delete(separators::delete_separator),
        )
        .route(
            "/categories/{id}/perms",
            get(servers::category_perms::list_category_perms)
                .put(servers::category_perms::set_category_perm),
        )
        .route(
            "/categories/{id}/perms/{subject}",
            delete(servers::category_perms::clear_category_perm),
        )
        .route(
            "/channels/{id}/perms/sync",
            post(servers::category_perms::sync_channel_perms),
        )
        .route(
            "/channels/{id}",
            patch(servers::update_channel).delete(servers::delete_channel),
        )
        .route("/servers/{name}/passwords", get(passwords::list_passwords))
        .route(
            "/servers/{name}/invites/pause",
            put(invites_pause::pause_invites).delete(invites_pause::resume_invites),
        )
        .route(
            "/servers/{name}/onboarding",
            get(onboarding::get_onboarding),
        )
        .route(
            "/servers/{name}/automations",
            get(automations::list_automations),
        )
        .route(
            "/servers/{name}/automations/{id}/runs",
            get(automations::list_runs),
        )
        .route(
            "/servers/{name}/automations/{id}",
            get(automations::get_automation),
        )
        .route(
            "/servers/{name}/onboarding/rules",
            post(onboarding::members::agree_rules),
        )
        .route(
            "/servers/{name}/onboarding/answers",
            put(onboarding::members::put_answers),
        )
        .route(
            "/servers/{name}/onboarding/channels",
            put(onboarding::members::guide::pick_channels),
        )
        .route(
            "/servers/{name}/onboarding/welcome",
            post(onboarding::members::guide::see_welcome),
        )
        .route(
            "/servers/{name}/onboarding/todos/{id}",
            post(onboarding::members::guide::complete_todo),
        )
        .route(
            "/servers/{name}/onboarding/pow",
            post(onboarding::members::proof::prove_device),
        )
        .route(
            "/servers/{name}/onboarding/check",
            post(onboarding::members::check_onboarding),
        )
        .route(
            "/servers/{name}/waiting",
            get(onboarding::waiting::list_waiting),
        )
        .route(
            "/servers/{name}/waiting/admit_all",
            post(onboarding::waiting::admit_all),
        )
        .route(
            "/servers/{name}/waiting/{username}/admit",
            post(onboarding::waiting::admit),
        )
        .route(
            "/servers/{name}/waiting/{username}/hold",
            post(onboarding::waiting::hold),
        )
        .route(
            "/servers/{name}/passwords/revoke",
            post(passwords::revoke_links_of),
        )
        .route(
            "/servers/{name}/invite/code",
            put(passwords::codes::set_invite_code).delete(passwords::codes::remove_invite_code),
        )
        .route(
            "/servers/{name}/invite",
            get(passwords::get_standing_invite).delete(passwords::delete_standing_invite),
        )
        .route(
            "/servers/{name}/passwords/{id}",
            delete(passwords::revoke_password),
        )
        .route(
            "/servers/{name}/system_messages",
            get(system_messages::get_system_messages)
                .patch(system_messages::update_system_messages),
        )
        .route("/servers/{name}/kick", post(servers::kick_member))
        .route(
            "/servers/{name}/timeouts/{username}",
            put(timeouts::set_timeout).delete(timeouts::remove_timeout),
        )
        .route("/servers/{name}/presence", put(presence::put_presence))
        .route(
            "/servers/{name}/profile",
            get(profiles::get_profile)
                .patch(profiles::patch_profile)
                .delete(profiles::delete_profile),
        )
        .route(
            "/servers/{name}/members/{username}/profile/reset",
            post(profiles::reset_member_profile),
        )
        .route(
            "/servers/{name}/members/{username}/profile/lock",
            delete(profiles::unlock_member_profile),
        )
        .route(
            "/servers/{name}/voice/{guest}/disconnect",
            post(guest_voice::disconnect_guest),
        )
        .route(
            "/servers/{name}/voice/{guest}/mute",
            put(guest_voice::mute_guest).delete(guest_voice::unmute_guest),
        )
        .route("/servers/{name}/audit", get(audit::list_audit))
        .route("/servers/{name}/webhooks", get(webhooks::list_webhooks))
        .route(
            "/servers/{name}/webhooks/{id}",
            patch(webhooks::update_webhook).delete(webhooks::delete_webhook),
        )
        .route(
            "/servers/{name}/outgoing_webhooks",
            get(webhooks::list_outgoing),
        )
        .route(
            "/servers/{name}/outgoing_webhooks/{id}",
            patch(webhooks::update_outgoing).delete(webhooks::delete_outgoing),
        )
        .route(
            "/servers/{name}/outgoing_webhooks/{id}/deliveries",
            get(webhooks::list_deliveries),
        )
        .route(
            "/servers/{name}/bans",
            get(servers::list_bans).post(servers::ban_member),
        )
        .route(
            "/servers/{name}/bans/{username}",
            delete(servers::unban_member),
        )
        .route("/servers/{name}/admins", post(servers::grant_admin))
        .route(
            "/servers/{name}/admins/{username}",
            delete(servers::revoke_admin),
        )
        .route(
            "/servers/{name}/transfer_admin",
            post(servers::transfer_admin),
        )
        .route(
            "/servers/{name}/admins/{username}/perms",
            patch(servers::set_admin_perms),
        )
        .route("/servers/{name}/roles", post(servers::create_role))
        .route(
            "/servers/{name}/everyone",
            patch(servers::set_everyone_perms),
        )
        .route("/servers/{name}/roles/order", put(servers::reorder_roles))
        .route(
            "/servers/{name}/roles/order/confirm",
            post(servers::confirm_role_order),
        )
        .route(
            "/servers/{name}/roles/display_order",
            put(servers::set_role_display).delete(servers::follow_role_order),
        )
        .route(
            "/servers/{name}/roles/{id}",
            patch(servers::update_role).delete(servers::delete_role),
        )
        .route(
            "/servers/{name}/roles/{id}/assign",
            post(servers::assign_role),
        )
        .route(
            "/servers/{name}/roles/{id}/assign/{username}",
            delete(servers::unassign_role),
        )
        .route(
            "/channels/{id}/features",
            patch(place_features::update_channel_features),
        )
        .route(
            "/channels/{id}/perms",
            get(servers::list_channel_perms).put(servers::set_channel_perm),
        )
        .route(
            "/channels/{id}/perms/{subject}",
            delete(servers::clear_channel_perm),
        )
        .route(
            "/channels/{id}/messages",
            disappearing::history(
                get(messages::channel_messages).post(messages::send_channel_message),
            ),
        )
        .route(
            "/servers/{name}/widgets",
            get(widgets::list).post(widgets::create),
        )
        .route("/servers/{name}/widgets/{id}", put(widgets::update))
        .route("/widgets/{id}/session", post(widgets::open))
        .route("/widgets/{id}/room", get(widgets::metadata))
        .route(
            "/widgets/{id}/view",
            disappearing::history(get(widgets::view)),
        )
        .route("/widgets/{id}/locations", post(widgets::locations))
        .route("/widgets/{id}/messages", post(widgets::post))
        .route(
            "/channels/{id}/guest-messages",
            get(guest_chat::status).post(guest_chat::post),
        )
        .route("/messages/{id}/pause-guest", post(guest_chat::pause))
        .route(
            "/rooms/{publication}/channels/{channel}/guest-messages",
            get(room_guests::status).post(room_guests::post),
        )
        .route("/channels/{id}/follow", post(follows::create_follow))
        .route("/channels/{id}/follows", get(follows::list_follows))
        .route("/channels/{id}/followers", get(follows::list_followers))
        .route(
            "/channels/{id}/followers/{follow_id}",
            delete(follows::remove_follower),
        )
        .route(
            "/follows/{id}",
            patch(follows::update_follow).delete(follows::delete_follow),
        )
        .route(
            "/channels/{id}/pins",
            disappearing::history(get(pins::channel_pins)),
        )
        .route(
            "/channels/{id}/threads",
            disappearing::history(get(threads::channel_threads)),
        )
        .route("/dms", get(dms::list_dms).post(dms::open_dm))
        .route(
            "/dms/{id}/messages",
            disappearing::history(get(messages::dm_messages).post(messages::send_dm)),
        )
        .route("/dms/{id}/pins", disappearing::history(get(pins::dm_pins)))
        .route(
            "/dms/{id}/threads",
            disappearing::history(get(threads::dm_threads)),
        )
        .route("/dms/{id}/close", post(dms::close_dm))
        .route("/dms/{id}/seal", put(seal::put_dm_seal))
        .route("/seal_jobs", get(seal::list_jobs).post(seal::start_job))
        .route("/seal_jobs/{id}", get(seal::get_job))
        .route("/blocks", get(blocks::list_blocks).post(blocks::block_user))
        .route("/blocks/usernames", get(blocks::blocked_usernames))
        .route("/blocks/{username}", delete(blocks::unblock_user))
        .route("/friends", get(friends::list_friends))
        .route("/friends/summary", get(friends::summary))
        .route("/friends/seen", post(friends::mark_seen))
        .route("/inbox", disappearing::history(get(inbox::list_inbox)))
        .route("/inbox/read", post(inbox::read_item))
        .route("/inbox/read_all", post(inbox::read_all))
        .route(
            "/friends/requests",
            get(friends::list_requests).post(friends::send_request),
        )
        .route(
            "/friends/requests/{username}",
            delete(friends::cancel_request),
        )
        .route(
            "/friends/requests/{username}/accept",
            post(friends::accept_request),
        )
        .route(
            "/friends/requests/{username}/deny",
            post(friends::deny_request),
        )
        .route(
            "/users/{username}/friendship",
            get(friends::friendship).delete(friends::remove_friend),
        )
        .route(
            "/me/privacy",
            get(friends::get_privacy).patch(friends::patch_privacy),
        )
        .route(
            "/messages/{id}",
            delete(messages::delete_message).patch(messages::edit),
        )
        .route("/messages/{id}/media", delete(media::delete_media))
        .route(
            "/messages/{id}/location",
            disappearing::history(get(messages::message_lookup)),
        )
        .route("/messages/locations", post(messages::message_locations))
        .route("/places/locations", post(place_locations::place_locations))
        .route(
            "/places/channels",
            post(place_locations::suggest_channel_links),
        )
        .route("/places/dms", post(place_locations::suggest_dm_links))
        .route(
            "/channels/{id}/location",
            get(place_locations::channel_location),
        )
        .route(
            "/servers/{name}/location",
            get(place_locations::server_location),
        )
        .route("/messages/bulk_delete", post(bulk_delete::bulk_delete))
        .route("/messages/bulk_delete/jobs", get(bulk_delete::list_jobs))
        .route(
            "/messages/bulk_delete/jobs/{id}",
            delete(bulk_delete::cancel_job),
        )
        .route("/me/notices", get(notices::list))
        .route("/me/notices/seen", post(notices::seen))
        .route(
            "/me/scheduled",
            get(scheduled::list).post(scheduled::create),
        )
        .route(
            "/me/scheduled/{id}",
            patch(scheduled::patch).delete(scheduled::delete),
        )
        .route("/me/scheduled/{id}/send", post(scheduled::send_now))
        .route(
            "/messages/{id}/publish",
            post(follows::publish_message).delete(follows::unpublish_message),
        )
        .route(
            "/messages/{id}/pin",
            put(pins::pin_message).delete(pins::unpin_message),
        )
        .route(
            "/messages/{id}/reactions/{emoji}",
            get(reactions::list_reactors)
                .put(reactions::add_reaction)
                .delete(reactions::remove_reaction),
        )
        .route(
            "/messages/{id}/components/{cid}",
            post(presses::press_component),
        )
        .route("/messages/{id}/embeds/{ord}", delete(embeds::delete_embed))
        .route(
            "/messages/{id}/rich_embeds/{index}",
            delete(rich_embeds::delete_rich_embed),
        )
        .route("/link_previews", post(link_previews::link_previews))
        .route(
            "/link_previews/image",
            get(link_previews::link_preview_image),
        )
        .route("/gifs/search", get(gifs::search_gifs))
        .route("/gifs/trending", get(gifs::trending_gifs))
        .route("/gifs/file", get(gifs::gif_file))
        .route(
            "/messages/{id}/embeds/{ord}/image",
            get(preview_images::preview_image),
        )
        .route("/polls/{id}", disappearing::history(get(polls::get_poll)))
        .route(
            "/polls/{id}/vote",
            put(polls::vote).delete(polls::retract_vote),
        )
        .route("/polls/{id}/options", post(polls::add_option))
        .route("/polls/{id}/close", post(polls::close_poll))
        .route("/polls/{id}/reopen", post(polls::reopen_poll))
        .route(
            "/polls/{id}/voters",
            disappearing::history(get(polls::list_voters)),
        )
        .route(
            "/messages/{id}/thread",
            disappearing::history(
                get(messages::thread_messages).post(messages::send_thread_message),
            ),
        )
        .route(
            "/messages/{id}/forward_plain",
            post(messages::forward_plain),
        )
        .route("/unreads", get(messages::unreads))
        .route("/unreads/{scope}", get(messages::unread_count))
        .route("/read", post(messages::mark_read))
        .route("/read/batch", post(messages::mark_read_batch))
        .route("/read/unread", post(messages::mark_unread))
        .route("/settings", get(admin::get_settings))
        .route("/brand", get(brand::get_brand))
        .route("/announcements", get(announcements::active))
        .route("/announcements/{id}/dismiss", put(announcements::dismiss))
        .route(
            "/admin/announcements",
            get(announcements::list).post(announcements::schedule),
        )
        .route("/admin/announcements/{id}", delete(announcements::remove))
        .route("/admin/brand/{kind}", delete(brand::delete_asset))
        .route("/instance", get(instance::instance))
        .route("/network/self", get(network::network_self))
        .route("/identity/assertion", post(instance::assertion))
        .route("/p2p/ice", get(instance::ice))
        .route("/admin/settings", patch(admin::repair_settings))
        .route(
            "/servers/{name}/upload_expiry",
            get(upload_expiry::get_upload_expiry).put(upload_expiry::set_upload_expiry),
        )
        .route("/report_forms", get(reports::forms::get_forms))
        .route("/servers/{name}/reports", get(reports::list_reports))
        .route("/servers/{name}/reports/groups", get(reports::list_groups))
        .route("/servers/{name}/reports/open", get(reports::server_open))
        .route("/reports/open", get(reports::my_open))
        .route(
            "/reports/{id}",
            get(reports::get_report).patch(reports::patch_report),
        )
        .route("/reports/{id}/events", get(reports::list_events))
        .route("/reports/{id}/notes", post(reports::add_note))
        .route("/reports/{id}/escalate", post(reports::escalate))
        .route(
            "/servers/{name}/reports/resolve",
            post(reports::bulk_resolve),
        )
        .route("/servers/{name}/report_mutes", get(reports::list_mutes))
        .route(
            "/servers/{name}/report_mutes/{username}",
            put(reports::mute_reporter).delete(reports::unmute_reporter),
        )
        .route("/admin/reports/resolve", post(admin::resolve_reports))
        .route("/admin/report_mutes", get(admin::list_report_mutes))
        .route(
            "/admin/report_mutes/{username}",
            put(admin::mute_reporter).delete(admin::unmute_reporter),
        )
        .route("/admin/reports", get(admin::list_reports))
        .route("/admin/reports/groups", get(admin::report_groups))
        .route("/admin/reports/open", get(admin::reports_open))
        .route(
            "/admin/report_forms",
            get(admin::get_report_forms).put(admin::put_report_forms),
        )
        .route(
            "/admin/applications",
            get(oauth::admin_scope::admin_list_applications),
        )
        .route("/admin/config", get(admin::repair_config))
        .route("/admin/onboarding/counts", get(admin::gated_counts))
        .route("/admin/encryption", get(encryption::admin_status))
        .route("/admin/encryption/required", put(seal::put_required))
        .route("/admin/encryption/copies", put(seal::put_copies))
        .route(
            "/admin/encryption/backed_up",
            put(encryption::put_backed_up),
        )
        .route("/admin/encryption/rotate", post(encryption::post_rotate))
        .route(
            "/admin/oauth/keys/rotate",
            post(oauth::keys::rotate_provider_keys),
        )
        .route(
            "/admin/servers/{name}/seal_forced",
            put(seal::put_server_forced),
        )
        .route("/admin/overview", get(admin::overview))
        .route("/admin/e2ee/problems", get(e2ee::upkeep::admin_problems))
        .route("/admin/publications", get(bridge::list_publications))
        .route(
            "/admin/publications/{id}",
            delete(bridge::remove_publication),
        )
        .route("/admin/users", get(admin::list_users))
        .route("/admin/servers", get(admin::list_servers))
        .route(
            "/admin/servers/{name}/invite_code",
            put(passwords::codes::admin_set_invite_code),
        )
        .route("/admin/servers/{name}", delete(admin::delete_server))
        .route(
            "/admin/users/{username}",
            get(admin_users::get_account).delete(admin::delete_user),
        )
        .route(
            "/admin/users/{username}/servers",
            get(admin::user_servers).post(admin_users::add_to_server),
        )
        .route(
            "/admin/users/{username}/sign_out",
            post(admin_users::sign_out),
        )
        .route(
            "/admin/users/{username}/recovery",
            delete(admin::remove_phrase),
        )
        .route("/admin/audit", get(instance_audit::list))
        .route(
            "/admin/pow",
            get(trust::admin::get_pow).patch(trust::admin::patch_pow),
        )
        .route("/admin/pow/rotate", post(trust::admin::rotate))
        .route("/admin/pow/stats", get(trust::admin::pow_stats))
        .route("/admin/network", get(network::admin_network))
        .route(
            "/admin/channels/{id}/staff_view",
            post(staff_audit::staff_view),
        )
        .route("/admin/messages/{id}", delete(admin::delete_message))
        .route("/admin/ban", post(admin::ban_user))
        .merge(strict_routes)
        .merge(invite_routes)
        .merge(openapi::routes(swagger_ui).route_layer(from_fn_with_state(state, require_token)))
}

#[cfg(test)]
pub const CHANGE_FIRST: &str = "Change your password first";

#[cfg(test)]
mod audit_reason_tests;

#[cfg(test)]
pub(crate) mod test_util {
    pub(crate) mod identity;
    use std::path::PathBuf;

    use crate::db::{AvatarKind, Db, User, now, open_started};
    use crate::instance::{Instance, InstanceConfig};
    use crate::state::AppState;
    use crate::ws::Hub;

    /// `src` with each top-level `#[cfg(test)]` inline module blanked, from its attribute to its
    /// closing `}` at column 0, keeping the line numbers: the code the source scans check.
    pub(crate) fn non_test_code(src: &str) -> String {
        let lines: Vec<&str> = src.split('\n').collect();
        let mut kept = Vec::with_capacity(lines.len());
        let mut skip = false;
        for (i, line) in lines.iter().enumerate() {
            skip |= *line == "#[cfg(test)]"
                && lines.get(i + 1).is_some_and(|next| {
                    let decl = next.strip_prefix("pub(crate) ").unwrap_or(next);
                    decl.starts_with("mod ") && decl.ends_with(" {")
                });
            kept.push(match skip {
                true => "",
                false => line,
            });
            if skip && line.starts_with('}') {
                skip = false;
            }
        }
        kept.join("\n")
    }

    /// Moves `tokio::time` forward by `by` at once, for a test that waits for a bucket to refill
    /// or a hold to run out. The test's own task must not be waiting on a timer meanwhile.
    pub(crate) async fn skip(by: std::time::Duration) {
        tokio::time::pause();
        tokio::time::advance(by).await;
        tokio::time::resume();
    }

    pub(crate) async fn temp_state(tag: &str) -> (AppState, PathBuf) {
        let path = crate::db::temp_db_path(tag);
        let db = open_started(path.to_str()).await.expect("open db");
        let instance = Instance::load(&db, &InstanceConfig::default())
            .await
            .expect("instance");
        (AppState::new(db, Hub::new(), None, None, instance), path)
    }

    /// `temp_state` on a database started with the env `pairs`.
    pub(crate) async fn temp_state_env(tag: &str, pairs: &[(&str, &str)]) -> (AppState, PathBuf) {
        let env = [("FEATURE_POW", "off")]
            .into_iter()
            .chain(pairs.iter().copied())
            .collect::<Vec<_>>();
        temp_state_config(tag, &env).await
    }

    /// Starts with just the supplied configuration, including the registry's proof defaults.
    pub(crate) async fn temp_state_config(
        tag: &str,
        pairs: &[(&str, &str)],
    ) -> (AppState, PathBuf) {
        let path = crate::db::temp_db_path(tag);
        let opts = crate::db::DbOptions {
            ring: Some(crate::db::test_ring()),
            ..crate::config::AppConfig::from_map(pairs)
                .expect("config")
                .db_options()
        };
        let db = crate::db::open_with(path.to_str(), &opts)
            .await
            .expect("open db");
        let instance = Instance::load(&db, &InstanceConfig::default())
            .await
            .expect("instance");
        (AppState::new(db, Hub::new(), None, None, instance), path)
    }

    pub(crate) async fn site_sets(state: &AppState, body: serde_json::Value) {
        let patch = serde_json::from_value(body).expect("patch");
        let _ = super::admin::patch_settings(
            axum::extract::State(state.clone()),
            super::Authed(mem_user("root", true)),
            axum::Json(patch),
        )
        .await
        .expect("settings");
    }

    pub(crate) async fn set_guest_voice(
        state: &AppState,
        by: &str,
        server: &str,
        on: bool,
    ) -> Result<bool, (u16, String)> {
        let patch =
            serde_json::from_value(serde_json::json!({ "guest_voice_opt_in": on })).expect("patch");
        super::servers::update_server(
            axum::extract::State(state.clone()),
            super::Authed(mem_user(by, false)),
            axum::extract::Path(server.to_owned()),
            axum::Json(patch),
        )
        .await
        .map(|axum::Json(updated)| updated.server.guest_voice)
        .map_err(|crate::api::ApiError(code, msg, _)| (code.as_u16(), msg))
    }

    /// Turns the instance profanity filter on, as an operator would.
    pub(crate) async fn profanity_on(db: &Db) {
        sqlx::query("UPDATE settings SET value = '1' WHERE key = 'profanity_filter'")
            .execute(db)
            .await
            .expect("filter on");
        crate::api::Settings::forget(db);
    }

    /// How many session lookups the state's reads made so far.
    pub(crate) fn session_lookups(state: &AppState) -> u64 {
        crate::db::session_lookups(&state.db)
    }

    /// Closes the state's database early. The test's thread owns the file (`temp_db_path`).
    pub(crate) async fn done(state: AppState, _path: PathBuf) {
        crate::db::close(&state.db).await;
    }

    /// An empty database of its own on the Postgres server `TEST_POSTGRES_URL` points to, dropped
    /// when this is dropped (also when the test panics).
    pub(crate) struct PgTemp {
        pub(crate) url: String,
        admin: String,
        name: String,
    }

    /// `None` unless `TEST_POSTGRES_URL` is a postgres:// URL (never `DATABASE_URL`).
    pub(crate) async fn pg_temp(tag: &str) -> Option<PgTemp> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let admin = crate::config::test_env("TEST_POSTGRES_URL")
            .filter(|u| u.starts_with("postgres://") || u.starts_with("postgresql://"))?;
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("rchat_test_{tag}_{}_{n}", std::process::id());
        let mut url = url::Url::parse(&admin).expect("TEST_POSTGRES_URL");
        url.set_path(&name);
        let temp = PgTemp {
            url: url.to_string(),
            admin,
            name,
        };
        admin_sql(&temp.admin, &format!("CREATE DATABASE {}", temp.name))
            .await
            .expect("create the test database");
        Some(temp)
    }

    async fn admin_sql(admin: &str, sql: &str) -> sqlx::Result<()> {
        use sqlx::Connection;
        sqlx::any::install_default_drivers();
        let mut conn = sqlx::AnyConnection::connect(admin).await?;
        sqlx::query(sqlx::AssertSqlSafe(sql.to_string()))
            .execute(&mut conn)
            .await?;
        conn.close().await
    }

    impl Drop for PgTemp {
        fn drop(&mut self) {
            let admin = self.admin.clone();
            let sql = format!("DROP DATABASE IF EXISTS {} WITH (FORCE)", self.name);
            let dropped = std::thread::spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())?
                    .block_on(admin_sql(&admin, &sql))
                    .map_err(|e| e.to_string())
            })
            .join();
            if !matches!(dropped, Ok(Ok(()))) {
                eprintln!("test database {} was not dropped: {dropped:?}", self.name);
            }
        }
    }

    /// `temp_state` on a `pg_temp` database.
    pub(crate) async fn pg_state(tag: &str) -> Option<(AppState, PgTemp)> {
        let temp = pg_temp(tag).await?;
        let db = open_started(Some(temp.url.as_str()))
            .await
            .expect("open postgres");
        let instance = Instance::load(&db, &InstanceConfig::default())
            .await
            .expect("instance");
        Some((AppState::new(db, Hub::new(), None, None, instance), temp))
    }

    pub(crate) async fn pg_done(state: AppState, temp: PgTemp) {
        crate::db::close(&state.db).await;
        drop(temp);
    }

    /// The database behind a state of `each_db`, closed by `done`. A SQLite file goes with the
    /// test's thread (`temp_db_path`), a Postgres database when this is dropped.
    pub(crate) enum TempDb {
        Sqlite(PathBuf),
        Postgres(PgTemp),
    }

    impl TempDb {
        /// The database URL another pool opens it with.
        pub(crate) fn url(&self) -> String {
            match self {
                TempDb::Sqlite(path) => path.display().to_string(),
                TempDb::Postgres(temp) => temp.url.clone(),
            }
        }

        pub(crate) async fn done(self, state: AppState) {
            match self {
                TempDb::Sqlite(path) => done(state, path).await,
                TempDb::Postgres(temp) => pg_done(state, temp).await,
            }
        }
    }

    /// A `temp_state` on SQLite and, when `TEST_POSTGRES_URL` is set, one on Postgres.
    pub(crate) async fn each_db(tag: &str) -> Vec<(AppState, TempDb)> {
        let (state, path) = temp_state(tag).await;
        let mut out = vec![(state, TempDb::Sqlite(path))];
        if let Some((state, temp)) = pg_state(tag).await {
            out.push((state, TempDb::Postgres(temp)));
        }
        out
    }

    /// `each_db` on databases whose ring holds a root key, so encrypted storage can be turned
    /// on. The Postgres one has "every copy runs this build" confirmed.
    pub(crate) async fn each_db_keyed(tag: &str) -> Vec<(AppState, TempDb)> {
        each_db_ringed(tag, false, Default::default()).await
    }

    /// `each_db_keyed` with `SEARCH_SEALED=scan`.
    pub(crate) async fn each_db_scanning(tag: &str) -> Vec<(AppState, TempDb)> {
        each_db_ringed(tag, true, Default::default()).await
    }

    pub(crate) async fn each_db_one_connection(tag: &str) -> Vec<(AppState, TempDb)> {
        // A test waits for the one connection however long a loaded machine takes to give it.
        let limits = crate::limits::Limits {
            database_read_connections: Some(1),
            database_max_connections: Some(1),
            database_acquire_timeout_secs: Some(3600),
            ..Default::default()
        };
        each_db_ringed(tag, false, limits).await
    }

    async fn each_db_ringed(
        tag: &str,
        scan: bool,
        limits: crate::limits::Limits,
    ) -> Vec<(AppState, TempDb)> {
        let open = |url: String| {
            let opts = crate::db::DbOptions {
                limits: limits.clone(),
                ring: Some(crate::db::keyed_ring_with(scan)),
                controls: Some(
                    super::controls::ControlSeeds::of(&[("FEATURE_POW", "off")]).expect("controls"),
                ),
                ..Default::default()
            };
            async move { crate::db::open_with(Some(&url), &opts).await }
        };
        let path = crate::db::temp_db_path(tag);
        let _ = std::fs::remove_file(&path);
        let mut opened = vec![(
            open(path.display().to_string()).await.expect("open db"),
            TempDb::Sqlite(path),
        )];
        if let Some(temp) = pg_temp(tag).await {
            let db = open(temp.url.clone()).await.expect("open postgres");
            sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2)")
                .bind(super::seal::COPIES)
                .bind(env!("CARGO_PKG_VERSION"))
                .execute(&db)
                .await
                .expect("confirm");
            opened.push((db, TempDb::Postgres(temp)));
        }
        let mut out = Vec::with_capacity(opened.len());
        for (db, temp) in opened {
            let instance = Instance::load(&db, &InstanceConfig::default())
                .await
                .expect("instance");
            out.push((AppState::new(db, Hub::new(), None, None, instance), temp));
        }
        out
    }

    /// The account key of the backup phrase `abandon` x11 `about`.
    pub(crate) const PHRASE_KEY: &str = "IOGfm4VeaU9qsds79702OGowi43niF7E3YP1w8Qi4qM";

    /// A signature by `PHRASE_KEY` over `phrase_message`, as base64url without padding.
    pub(crate) fn phrase_sign(purpose: &str, username: &str, nonce: &str, context: &str) -> String {
        use base64::Engine;
        use ed25519_dalek::{Signer, SigningKey};
        let secret: [u8; 32] =
            hex::decode("3ce6f2b19c948b2c6f3cc5d0f429bab3812866054615593caf48839dec55ca2f")
                .expect("hex")
                .try_into()
                .expect("32 bytes");
        let message = crate::api::reauth::phrase_message(purpose, username, nonce, context);
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(SigningKey::from_bytes(&secret).sign(&message).to_bytes())
    }

    /// A grant-shaped value (64 hex characters) derived from `name`, for tests.
    pub(crate) fn test_grant(name: &str) -> String {
        use sha2::Digest;
        hex::encode(sha2::Sha256::digest(name.as_bytes()))
    }

    pub(crate) fn mem_user(username: &str, site_admin: bool) -> User {
        User {
            uid: 0,
            totp_at: None,
            sso_two_factor: None,
            sso_local_otp: None,
            principal: super::Principal::Session,
            username: username.to_string(),
            display_name: username.to_string(),
            password_hash: String::new(),
            password_kind: "text".to_string(),
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            avatar_image: None,
            banner_color: None,
            bio: None,
            bio_sealed: None,
            is_site_admin: site_admin,
            appear_offline: false,
            created_at: now(),
            recovery_pub: None,
            recovery_set_at: None,
            suspended_at: None,
            reply_preference: None,
            temp: None,
        }
    }

    pub(crate) async fn add_member(
        db: &Db,
        server: &str,
        username: &str,
        is_admin: i64,
        perms: i64,
        joined_at: i64,
    ) {
        sqlx::query("INSERT INTO members(server, username, is_admin, perms, joined_at) VALUES($1, $2, $3, $4, $5)")
            .bind(server)
            .bind(username)
            .bind(is_admin)
            .bind(perms)
            .bind(joined_at)
            .execute(db)
            .await
            .expect("insert member");
        crate::db::recount_members(db, server)
            .await
            .expect("recount");
    }

    /// Requires roles to view on every channel with rules, as the upgrade backfill does for
    /// channels that were private before restrictions existed.
    pub(crate) async fn restrict_ruled(db: &Db) {
        sqlx::query("UPDATE channels SET restrict_view = 1 WHERE EXISTS(SELECT 1 FROM channel_perms cp WHERE cp.channel_id = channels.id)")
            .execute(db)
            .await
            .expect("restrict ruled channels");
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use super::*;
    use crate::api::test_util::{done, profanity_on, temp_state};
    use crate::server::client_ip::ProxyTrust;

    #[test]
    fn source_scans_see_all_code_outside_test_modules() {
        let db_mod = include_str!("../db/mod.rs");
        assert_eq!(test_util::non_test_code(db_mod), db_mod);
        let code = [
            "fn a() {}",
            "#[cfg(test)]",
            "mod tests;",
            "fn b() {}",
            "#[cfg(test)]",
            "pub(crate) mod util {",
            "    fn c() {}",
            "}",
            "fn d() {}",
            "#[cfg(test)]",
            "mod more {",
            "    fn f() {}",
            "} // tests",
            "pub fn g() {",
            "    h();",
            "}",
            "#[cfg(test)]",
            "mod tests {",
            "    fn e() {}",
            "}",
            "",
        ]
        .join("\n");
        let kept = test_util::non_test_code(&code);
        assert_eq!(
            kept.lines().count(),
            code.lines().count(),
            "line numbers stay"
        );
        let kept: Vec<&str> = kept.lines().filter(|l| !l.is_empty()).collect();
        assert_eq!(
            kept,
            [
                "fn a() {}",
                "#[cfg(test)]",
                "mod tests;",
                "fn b() {}",
                "fn d() {}",
                "pub fn g() {",
                "    h();",
                "}"
            ]
        );
    }

    #[tokio::test]
    async fn settings_fail_closed_and_never_cache_errors() {
        let (state, path) = temp_state("settings_errors").await;
        let db = state.db.clone();
        sqlx::query("UPDATE settings SET value = '1' WHERE key = 'guests_enabled'")
            .execute(&db)
            .await
            .expect("guests on");
        let good = Settings::load(&db).await;
        assert!(good.guests_enabled && good.asset_uploads);
        crate::db::close(&db).await;
        let stale = Settings::load(&db).await;
        assert!(stale.guests_enabled && stale.asset_uploads);
        Settings::forget(&db);
        let denied = Settings::load(&db).await;
        assert!(!denied.guests_enabled && !denied.asset_uploads && !denied.asset_previews);
        assert!(denied.profanity_filter);
        for f in features::Feature::ALL {
            assert!(!denied.on(f), "{f:?} is off while settings can't be read");
        }
        assert_eq!(denied.registration, features::Registration::Closed);
        assert!(!denied.password_signup());
        let still = Settings::cached(&db).await;
        assert!(!still.guests_enabled);
        assert!(SETTINGS_CACHE.lock().unwrap().get(&pool_key(&db)).is_none());
        assert!(crate::db::setting_on(&db, "guests_enabled").await.is_err());
        done(state, path).await;
    }

    fn settings_with(filter: bool, targets: ProfanityTargets) -> Settings {
        Settings {
            profanity_filter: filter,
            profanity_targets: targets,
            profanity_strict_file_names: false,
            ..Settings::DENY
        }
    }

    #[test]
    fn strict_file_names_also_read_names_and_link_paths_whole() {
        let strict = |filter: bool, targets: ProfanityTargets| Settings {
            profanity_strict_file_names: true,
            ..settings_with(filter, targets)
        };
        let all = settings_with(true, ProfanityTargets::ALL);
        let on = strict(true, ProfanityTargets::ALL);
        let link = "see https://x.org/src/cun.ts";
        for (target, text) in [
            (ProfanityTarget::FileNames, "cun.ts"),
            (ProfanityTarget::FileNames, "test.js"),
            (ProfanityTarget::Messages, link),
            (ProfanityTarget::Bios, link),
            (ProfanityTarget::ChannelTopics, link),
        ] {
            assert!(!all.blocks(target, text), "{target:?} {text}");
            assert!(on.blocks(target, text), "strict: {target:?} {text}");
        }
        let joined = "https://x.org/fu.txt ck you";
        for (target, text) in [
            (ProfanityTarget::FileNames, "fu.txt ck.png"),
            (ProfanityTarget::FileNames, "f.js u.js c.js k.js"),
            (ProfanityTarget::FileNames, "sh.txt-it.txt"),
            (ProfanityTarget::Messages, joined),
            (ProfanityTarget::Messages, "see https://x.org/sh.txt it"),
            (ProfanityTarget::Bios, joined),
            (ProfanityTarget::ChannelTopics, joined),
        ] {
            assert!(all.blocks(target, text), "{target:?} {text}");
            assert!(on.blocks(target, text), "strict: {target:?} {text}");
        }
        for name in [
            "kept.txt",
            "attachment-from-alice.txt",
            "note.txt",
            "p2p.txt",
        ] {
            assert!(!on.blocks(ProfanityTarget::FileNames, name), "{name}");
        }
        for target in ProfanityTarget::ALL {
            assert!(
                !on.blocks(target, "a p2p attachment for the channel"),
                "{target:?}"
            );
            assert!(on.blocks(target, "fuck.txt"), "{target:?}");
        }
        let no_files = strict(
            true,
            ProfanityTargets::from_fn(|t| t != ProfanitySwitch::FileNames),
        );
        assert!(!no_files.blocks(ProfanityTarget::FileNames, "fuck.txt"));
        assert!(!no_files.blocks(ProfanityTarget::Messages, link));
        assert!(no_files.blocks(ProfanityTarget::Messages, "cun.ts"));
        let off = strict(false, ProfanityTargets::ALL);
        for target in ProfanityTarget::ALL {
            assert!(!off.blocks(target, "cun.ts"), "{target:?}");
        }
    }

    #[test]
    fn each_profanity_target_switches_alone() {
        for switch in ProfanitySwitch::ALL {
            let off = ProfanityTargets::from_fn(|t| t != switch);
            let all = settings_with(true, ProfanityTargets::ALL);
            let without = settings_with(true, off);
            let (checked, text) = match ProfanityTarget::ALL
                .into_iter()
                .find(|t| t.switch() == switch)
            {
                Some(target) => (target, "fuck"),
                None => (ProfanityTarget::Messages, "see https://fuck.co/"),
            };
            assert!(all.blocks(checked, text), "{switch:?} on");
            assert!(!without.blocks(checked, text), "{switch:?} off");
            assert!(all.check_profanity(checked, "hello there").is_ok());
            for other in ProfanityTarget::ALL {
                if other.switch() != switch {
                    assert!(without.blocks(other, "fuck"), "{switch:?} off, {other:?}");
                }
            }
            assert_eq!(ProfanitySwitch::parse(switch.name()), Some(switch));
        }
        assert_eq!(ProfanitySwitch::parse("display_names"), None);
    }

    #[test]
    fn master_switch_off_disables_every_target() {
        let off = settings_with(false, ProfanityTargets::ALL);
        for target in ProfanityTarget::ALL {
            assert!(!off.blocks(target, "fuck https://x.co/shit"), "{target:?}");
            assert!(off.check_profanity(target, "fuck").is_ok());
        }
    }

    #[test]
    fn links_off_skips_urls_and_reads_prose() {
        let s = settings_with(
            true,
            ProfanityTargets {
                links: false,
                ..ProfanityTargets::ALL
            },
        );
        let m = ProfanityTarget::Messages;
        let on = settings_with(true, ProfanityTargets::ALL);
        for clean in [
            "https://fuck.co/",
            "see https://shit.example.com/page and more",
            "https://f.u.c.k.co/",
            "https://cockburn.ca/",
            "https://therapist.com/",
        ] {
            assert!(!s.blocks(m, clean), "{clean}");
        }
        for dirty in [
            "nice https://example.com/ but fuck this",
            "fuck https://x.co/",
            "you are a fucking idiot",
            "f u c k",
            "http://fuck",
            "http://nigger",
            "http://you-fucking-idiot",
            "http://x/you,are,a,fucking,idiot",
            "http://x.co/kill-yourself",
            "http://x.co/%66uck",
            "http://x.co/!fuck!you",
            "https://example.com/fuck",
            "nice https://x.co/?q=shit see",
            "kill https://x.co/yourself",
            "kill http://x.co yourself",
            "fu http://x.co ck",
            "https://x.co/#fuck",
            "https://x.co:8080/fuck",
            "http://127.0.0.1/fuck",
            "http://localhost:3000/a?b=fuck",
            "http://fuck@x.co/",
            "http://fuck.c0/",
            "http://x.co:fuck/",
            "see https://x.co/fuck).",
        ] {
            assert!(s.blocks(m, dirty), "{dirty}");
            assert!(on.blocks(m, dirty), "links on: {dirty}");
        }
        for clean in [
            "http://localhost:3000/invite/p0/?password=hunter2",
            "join https://rchat.example.com/invite/My%20Club/?password=correct-horse-battery now",
            "https://rchat-rebase.example/page",
            "https://github.com/org/repo/pull/1550",
            "see https://x.co/abc).",
            "http://192.168.1.10:8080/status?ok=1",
        ] {
            assert!(!s.blocks(m, clean), "links off: {clean}");
            assert!(!on.blocks(m, clean), "links on: {clean}");
        }
        assert!(s.blocks(ProfanityTarget::ChannelNames, "https://x.co/fuck"));
        let no_messages = settings_with(
            true,
            ProfanityTargets {
                messages: false,
                ..ProfanityTargets::ALL
            },
        );
        assert!(!no_messages.blocks(m, "https://x.co/fuck and fuck"));
    }

    #[tokio::test]
    async fn the_instance_filter_starts_off_and_a_stored_choice_stays() {
        let (state, path) = temp_state("profanity_fresh").await;
        let db = state.db.clone();
        let fresh = Settings::load(&db).await;
        assert!(!fresh.profanity_filter);
        assert_eq!(fresh.profanity_targets, ProfanityTargets::ALL);
        assert!(!fresh.profanity_strict_file_names);
        for target in ProfanityTarget::ALL {
            assert!(!fresh.blocks(target, "fuck"), "{target:?}");
        }
        sqlx::query("DELETE FROM settings WHERE key = 'profanity_filter'")
            .execute(&db)
            .await
            .expect("forget");
        assert!(!Settings::load(&db).await.profanity_filter);
        sqlx::query("INSERT INTO settings(key, value) VALUES('profanity_filter', '1')")
            .execute(&db)
            .await
            .expect("an existing instance with the filter on");
        crate::db::close(&db).await;
        Settings::forget(&db);
        let reopened = crate::db::open_started(path.to_str())
            .await
            .expect("restart");
        let kept = Settings::load(&reopened).await;
        assert!(kept.profanity_filter);
        assert!(kept.blocks(ProfanityTarget::Messages, "fuck"));
        crate::db::close(&reopened).await;
        done(state, path).await;
    }

    #[test]
    fn settings_without_profanity_targets_parse_as_all_on() {
        let old: Settings = serde_json::from_value(serde_json::json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": false,
            "guests_enabled": true,
        }))
        .expect("old replica settings");
        assert_eq!(old.profanity_targets, ProfanityTargets::ALL);
        let stale: Settings = serde_json::from_value(serde_json::json!({
            "profanity_filter": true,
            "profanity_targets": {
                "messages": false, "links": true, "usernames": true, "display_names": false,
                "server_names": true, "channel_names": true, "role_names": true, "file_names": true,
            },
            "asset_previews": true,
            "asset_uploads": false,
            "guests_enabled": true,
        }))
        .expect("stale display_names field");
        assert!(stale.profanity_targets.bios);
        assert!(stale.profanity_targets.channel_topics);
        assert!(stale.profanity_targets.category_names);
        assert!(!stale.profanity_targets.messages && stale.profanity_targets.usernames);
    }

    #[test]
    fn settings_from_an_older_copy_get_the_switch_defaults() {
        let old: Settings = serde_json::from_value(serde_json::json!({
            "profanity_filter": true,
            "asset_previews": true,
            "asset_uploads": false,
            "guests_enabled": true,
        }))
        .expect("older settings");
        for f in features::Feature::ALL {
            assert_eq!(old.on(f), f.default_on(), "{f:?}");
        }
        assert_eq!(
            old.push_peer_wakes,
            rchat_settings::items::PUSH_PEER_WAKES.default()
        );
        assert_eq!(old.registration, features::Registration::Open);
        assert!(old.password_signup());
        let signup = |registration: &str, password_login: bool| {
            serde_json::from_value::<Settings>(serde_json::json!({
                "profanity_filter": true,
                "asset_previews": true,
                "asset_uploads": true,
                "guests_enabled": true,
                "registration": registration,
                "password_login": password_login,
            }))
            .expect("settings")
            .password_signup()
        };
        assert!(signup("open", true));
        assert!(!signup("open", false) && !signup("sso", true) && !signup("closed", true));
    }

    #[tokio::test]
    async fn profanity_settings_fail_closed() {
        let (state, path) = temp_state("profanity_errors").await;
        let db = state.db.clone();
        sqlx::query("UPDATE settings SET value = '0' WHERE key LIKE 'profanity%'")
            .execute(&db)
            .await
            .expect("all off");
        let off = Settings::load(&db).await;
        assert!(!off.profanity_filter);
        assert_eq!(off.profanity_targets, ProfanityTargets::from_fn(|_| false));
        crate::db::close(&db).await;
        Settings::forget(&db);
        let denied = Settings::cached(&db).await;
        assert!(denied.profanity_filter);
        assert_eq!(denied.profanity_targets, ProfanityTargets::ALL);
        assert!(denied.profanity_strict_file_names);
        for target in ProfanityTarget::ALL {
            assert!(denied.blocks(target, "fuck"), "{target:?}");
        }
        assert!(denied.blocks(ProfanityTarget::Messages, "https://fuck.co/"));
        done(state, path).await;
    }

    #[tokio::test]
    async fn profanity_targets_gate_each_write_path() {
        use axum::Json;
        use axum::extract::Path;
        use serde_json::{Value, json};

        use crate::api::test_util::mem_user;

        fn req<T: serde::de::DeserializeOwned>(v: Value) -> Json<T> {
            Json(serde_json::from_value(v).expect("request"))
        }
        fn blocked<T>(res: Result<T, ApiError>) -> bool {
            matches!(res, Err(ApiError(StatusCode::BAD_REQUEST, ref m, _)) if m.contains("profanity"))
        }
        let (state, path) = temp_state("profanity_paths").await;
        profanity_on(&state.db).await;
        let st = || State(state.clone());
        let alice = || Authed(mem_user("alice", false));
        let patch = |body: Value| {
            let state = state.clone();
            async move {
                admin::patch_settings(State(state), Authed(mem_user("root", true)), req(body))
                    .await
                    .expect("patch")
                    .0
            }
        };
        let server = |name: &str| servers::create_server(st(), alice(), req(json!({"name": name})));
        let channel = |name: &str| {
            servers::create_channel(
                st(),
                alice(),
                Path("club".into()),
                req(json!({"name": name})),
            )
        };
        let role = |name: &str| {
            servers::create_role(
                st(),
                alice(),
                Path("club".into()),
                req(json!({"name": name, "color": "#123456", "perms": 0})),
            )
        };
        let register = |name: &str| {
            auth::register(
                st(),
                Default::default(),
                req(json!({"username": name, "password": "a", "avatar_kind": "identicon"})),
            )
        };

        assert!(
            admin::patch_settings(st(), alice(), req(json!({"profanity_filter": false})))
                .await
                .is_err()
        );
        for name in ["alice", "bob"] {
            crate::db::NewUser::plain(name).add(&state.db).await;
        }
        let media_seq = std::sync::atomic::AtomicU8::new(0);
        let upload = |filename: &str| {
            let n = media_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let id = format!("{n:02x}").repeat(16);
            let state = state.clone();
            let filename = filename.to_string();
            async move {
                sqlx::query("INSERT INTO media(id, filename, mime, size, data, uploader, uploaded_at) VALUES($1, $2, 'image/png', 1, $3, 'alice', $4)")
                    .bind(&id)
                    .bind(filename)
                    .bind(vec![0u8])
                    .bind(crate::db::now())
                    .execute(&state.db)
                    .await
                    .expect("media");
                json!({"content": "", "media_id": id})
            }
        };
        let club = server("Club").await.expect("club").0;
        let _ = server("Spare").await.expect("spare");
        let general = club.server.channels[0].id;
        let mods = role("mods").await.expect("mods").0;
        let send =
            |body: Value| messages::send_channel_message(st(), Path(general), alice(), req(body));
        let root = send(json!({"content": "hello"})).await.expect("root").0.id;
        let reply =
            |body: Value| messages::send_thread_message(st(), Path(root), alice(), req(body));
        let rename_server = |key: &str, name: &str| {
            servers::update_server(st(), alice(), Path(key.into()), req(json!({"name": name})))
        };
        let rename_channel = |name: &str| {
            servers::update_channel(st(), alice(), Path(general), req(json!({"name": name})))
        };
        let rename_role = |name: &str| {
            servers::update_role(
                st(),
                alice(),
                Path(("club".into(), mods.id)),
                req(json!({"name": name})),
            )
        };
        let p2p = |filename: &str| json!({"content": "", "p2p": {"filename": filename, "size": 1, "mime": "image/png", "p2p_id": "0123456789abcdef0123456789abcdef"}});

        assert!(blocked(server("shit club").await));
        assert!(blocked(rename_server("club", "shit club").await));
        assert!(rename_server("club", "CLUB").await.is_ok());
        assert!(blocked(channel("shit").await));
        assert!(blocked(rename_channel("shit").await));
        assert!(blocked(role("shit").await));
        assert!(blocked(rename_role("shit").await));
        assert!(blocked(send(json!({"content": "fuck"})).await));
        assert!(blocked(reply(json!({"content": "fuck"})).await));
        assert!(blocked(
            send(json!({"content": "see https://x.co/fuck"})).await
        ));
        // P2P files are never checked by the instance filter, in channels too.
        assert!(send(p2p("fuck.png")).await.is_ok());
        assert!(blocked(send(upload("fuck.png").await).await));
        assert!(blocked(reply(upload("shit.png").await).await));
        assert!(send(upload("cat.png").await).await.is_ok());
        assert!(blocked(register("Fuck").await));

        let dm = dms::open_dm(st(), alice(), req(json!({"username": "bob"})))
            .await
            .expect("dm")
            .0
            .id;
        let dm_send = |body: Value| messages::send_dm_message(st(), Path(dm), alice(), req(body));
        assert!(dm_send(json!({"content": "fuck"})).await.is_ok());
        assert!(dm_send(p2p("fuck.png")).await.is_ok());
        assert!(dm_send(upload("fuck.png").await).await.is_ok());

        let got = patch(json!({"profanity_targets": {"usernames": false}})).await;
        assert!(got.profanity_filter && !got.profanity_targets.usernames);
        assert!(register("Fuck").await.is_ok());
        let ignored = patch(json!({"profanity_targets": {"display_names": false}})).await;
        assert_eq!(ignored.profanity_targets, got.profanity_targets);

        patch(json!({"profanity_targets": {"server_names": false}})).await;
        assert!(server("shit club").await.is_ok());
        assert!(rename_server("spare", "shit spare").await.is_ok());
        assert!(blocked(send(json!({"content": "fuck"})).await));
        assert!(blocked(channel("shit").await));
        assert!(blocked(rename_channel("shit").await));

        patch(json!({"profanity_targets": {"channel_names": false}})).await;
        assert!(channel("shit").await.is_ok());
        assert!(rename_channel("shitpost").await.is_ok());
        assert!(blocked(role("shit").await));
        assert!(blocked(rename_role("shit").await));
        patch(json!({"profanity_targets": {"role_names": false}})).await;
        assert!(role("shit").await.is_ok());
        assert!(rename_role("shitty").await.is_ok());

        assert!(blocked(
            send(json!({"content": "see https://fuck.co/"})).await
        ));
        patch(json!({"profanity_targets": {"links": false}})).await;
        assert!(
            send(json!({"content": "see https://fuck.co/"}))
                .await
                .is_ok()
        );
        assert!(
            reply(json!({"content": "see https://fuck.co/"}))
                .await
                .is_ok()
        );
        assert!(blocked(
            send(json!({"content": "see https://x.co/fuck"})).await
        ));
        assert!(blocked(send(json!({"content": "http://fuck"})).await));
        assert!(blocked(
            send(json!({"content": "fuck https://x.co/"})).await
        ));
        assert!(send(p2p("fuck.png")).await.is_ok());
        assert!(blocked(send(upload("fuck.png").await).await));
        patch(json!({"profanity_targets": {"file_names": false}})).await;
        assert!(send(p2p("fuck.png")).await.is_ok());
        assert!(send(upload("fuck.png").await).await.is_ok());
        assert!(reply(upload("shit.png").await).await.is_ok());
        assert!(blocked(reply(json!({"content": "fuck"})).await));
        patch(json!({"profanity_targets": {"messages": false}})).await;
        assert!(send(json!({"content": "fuck"})).await.is_ok());
        assert!(reply(json!({"content": "fuck"})).await.is_ok());

        let all_on = json!({"profanity_targets": {
            "messages": true, "links": true, "usernames": true,
            "server_names": true, "channel_names": true, "role_names": true, "file_names": true,
        }});
        let got = patch(all_on).await;
        assert_eq!(got.profanity_targets, ProfanityTargets::ALL);
        assert!(blocked(send(json!({"content": "fuck"})).await));
        let got = patch(json!({"profanity_filter": false})).await;
        assert_eq!(got.profanity_targets, ProfanityTargets::ALL);
        assert!(send(json!({"content": "fuck"})).await.is_ok());
        assert!(server("fuck club").await.is_ok());
        assert!(channel("fuck").await.is_ok());
        assert!(role("fuck").await.is_ok());
        assert!(register("Shit").await.is_ok());
        let Json(fetched) = admin::get_settings(st()).await;
        assert!(!fetched.profanity_filter);
        assert_eq!(fetched.profanity_targets, ProfanityTargets::ALL);
        done(state, path).await;
    }

    #[test]
    fn profanity_ignores_url_punctuation() {
        let clean = [
            "http://localhost:3000/invite/p0/?password=secret",
            "join http://localhost:3000/invite/p0/?password=hunter2 now",
            "HTTPS://Example.com/invite/p0/?password=x and https://example.com/docs/",
            "https://example.com/invite/gamma%20secret/?password=secret",
            "[invite](https://example.com/invite/p0/?password=secret)",
            "https://example.com/invite/p0/?password=p0",
            "https://example.com/invite/p0/ please join",
            "come to https://example.com/invite/p0/?password=secret please",
            "https://example.com/v1/photos/p0/pizza",
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://github.com/RobbyV2/RChat/pull/12#issuecomment-123",
            "https://rchat-rebase.example/page",
            "see https://rchat-rebase.example/page please",
            "see #55",
            "PR #1550 merged",
            "issue #560",
            "fixed in (#66) and #65, #656",
            "plain words",
        ];
        for text in clean {
            for links in [true, false] {
                assert!(!is_profane(text, links), "{text} links={links}");
            }
        }
    }

    #[test]
    fn profanity_reads_phrases_in_urls() {
        let dirty = [
            "you are a fucking idiot",
            "https://example.com/fuck",
            "https://example.com/?q=shit",
            "nice https://example.com/ but fuck this",
            "p0/?password",
            "f u c k",
            "https://x.co/f.u.c.k",
            "https://x.co/sh.it",
            "https://x.co/f_ck",
            "https://x.co/kill-yourself",
            "xhttp://a\u{2800}f\u{2800}u\u{2800}c\u{2800}k",
            "https://x.co/kill\u{2800}yourself",
            "https://x.co/a\u{2800}f\u{2800}u\u{2800}c\u{2800}k",
            "x https://a\u{2800}f\u{2800}u\u{2800}c\u{2800}k",
            "https://x.co/f%75ck",
            "https://x.co/f/u/c/k",
            // Blocked by design: single-letter path parts are read together.
            "https://x.co/a/s/s",
            "https://example.com/a/s/s",
            "https://x.co/kill/yourself",
            "https://x.co/?q=kill+yourself",
            "https://x.co/kill%20yourself",
            "https://x.co/sh!t",
            "kill https://x.co/yourself",
            "kill https://rchat-rebase.example/yourself",
            "https://f.u.c.k/",
            "ass",
            "a55",
            "#ss",
            "#55hole",
            "you a#55",
        ];
        for text in dirty {
            for links in [true, false] {
                assert!(is_profane(text, links), "{text} links={links}");
            }
        }
    }

    #[test]
    fn client_matcher_agrees_with_the_server_filter() {
        let all = settings_with(true, ProfanityTargets::ALL);
        for text in rchat_profanity::SAMPLES.lines() {
            let profane = rchat_wasm::is_profane(text);
            assert_eq!(
                all.blocks(ProfanityTarget::ServerNames, text),
                profane,
                "{text}"
            );
            assert_eq!(
                all.blocks(ProfanityTarget::Messages, text),
                profane,
                "{text}"
            );
            let masked = rchat_wasm::mask_profanity(text);
            assert_eq!(masked.chars().count(), text.chars().count(), "{text}");
            assert_eq!(masked != text, profane, "{text:?} -> {masked:?}");
            let name = rchat_wasm::mask_file_name(text);
            assert_eq!(name.chars().count(), text.chars().count(), "{text}");
            assert_eq!(
                name != text,
                all.blocks(ProfanityTarget::FileNames, text),
                "{text:?} -> {name:?}"
            );
        }
    }

    #[test]
    fn profanity_passes_ordinary_words_and_file_names() {
        let all = settings_with(true, ProfanityTargets::ALL);
        let clean = [
            "a p2p attachment for the channel",
            "attachment-from-alice.txt",
            "kept.txt",
            "note.txt",
            "p2p",
            "P2P files",
            "h2o",
            "i18n",
            "k8s",
            "report.txt",
            "meeting notes.docx",
            "see example",
            "see https://github.com/a/b/blob/main/src/index.test.js",
            "https://example.com/main.cpp",
        ];
        for text in clean {
            for target in ProfanityTarget::ALL {
                assert!(!all.blocks(target, text), "{text} {target:?}");
            }
        }
        // A file name is its stem and a known extension; every other text reads them together.
        for name in [
            "test.js",
            "index.test.js",
            "main.cpp",
            "but.txt",
            "cun.ts",
            "release.exe",
            "arena.zip",
        ] {
            for target in ProfanityTarget::ALL {
                assert_eq!(
                    all.blocks(target, name),
                    target != ProfanityTarget::FileNames,
                    "{name} {target:?}"
                );
            }
        }
        let dirty = [
            "fuck.txt",
            "kept.fuck",
            "shit.cpp",
            "sh1t",
            "a5s",
            "this shit",
            "f u c k",
            "sh it",
            "blow jobs",
            "kill yourself",
            "xfu ck you",
            "you are a xbi.tch",
            "bi tches",
            "https://u@cun.ts/",
        ];
        for text in dirty {
            for target in ProfanityTarget::ALL {
                assert!(all.blocks(target, text), "{text} {target:?}");
            }
        }
    }

    // A check can take a while on a long text: it runs off the async worker, so the other
    // requests on that worker keep going.
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn a_profanity_check_does_not_hold_up_other_requests() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let all = settings_with(true, ProfanityTargets::ALL);
        let ran = std::sync::Arc::new(AtomicBool::new(false));
        let other = ran.clone();
        let checks = tokio::spawn(async move {
            tokio::spawn(async move { other.store(true, Ordering::SeqCst) });
            let start = tokio::time::Instant::now();
            while !ran.load(Ordering::SeqCst) && start.elapsed() < Duration::from_secs(30) {
                assert!(all.blocks(ProfanityTarget::Messages, "this shit"));
            }
            ran.load(Ordering::SeqCst)
        });
        assert!(
            checks.await.expect("checks"),
            "nothing else ran during the checks"
        );
    }

    #[test]
    fn profanity_reads_long_numbers_as_numbers() {
        let all = settings_with(true, ProfanityTargets::ALL);
        let clean = [
            "club1793",
            "room42",
            "team2024",
            "club1793012345678",
            "club 1793012345678",
            "Club Night 1802167024629",
            "club1800884551090",
            "1801598980006",
            "order 40056 shipped",
            "see https://github.com/org/repo/pull/12#issuecomment-1799207890733",
        ];
        for text in clean {
            for links in [true, false] {
                assert!(!is_profane(text, links), "{text} links={links}");
            }
            assert!(!all.blocks(ProfanityTarget::ServerNames, text), "{text}");
            assert!(!all.blocks(ProfanityTarget::Messages, text), "{text}");
        }
        let dirty = [
            "a55",
            "a555",
            "a55555",
            "a5555555555",
            "a55555555hole",
            "5h1t",
            "sh17",
            "sh1t1234567",
            "f4ck",
            "fuck12345",
            "fuck 1793012345678",
            "1793012345678 fuck",
            "b00b55555",
            "pu55y",
            "n1663r",
            "8008",
            "1488",
            "80085",
            "58008",
            "5318008",
            "club80085",
        ];
        for text in dirty {
            for links in [true, false] {
                assert!(is_profane(text, links), "{text} links={links}");
            }
            assert!(all.blocks(ProfanityTarget::ServerNames, text), "{text}");
        }
    }

    async fn get_as(state: &AppState, path: &str, token: Option<&str>) -> (StatusCode, String) {
        let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
        let app =
            routes(state.clone(), &Roles::ALL, ClientIp(trusted), None).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let req = reqwest::Client::new().get(format!("http://{addr}{path}"));
        let req = match token {
            Some(token) => req.bearer_auth(token),
            None => req,
        };
        let res = req.send().await.expect("request");
        let status = res.status();
        let body = res.text().await.expect("body");
        server.abort();
        (status, body)
    }

    #[tokio::test]
    async fn a_token_lookup_that_fails_is_503_not_401() {
        let (state, path) = temp_state("auth_unavailable").await;
        let db = &state.db;
        crate::db::NewUser::plain("bob").hash("x").add(db).await;
        sqlx::query("INSERT INTO tokens(token, username, created_at) VALUES($1, 'bob', 0)")
            .bind(crate::db::secret_key("tok-bob"))
            .execute(db)
            .await
            .expect("token");
        let found = user_for_token(&state, "tok-bob").await.expect("lookup");
        assert_eq!(found.map(|u| u.username).as_deref(), Some("bob"));
        assert!(
            user_for_token(&state, "tok-nobody")
                .await
                .expect("lookup")
                .is_none()
        );
        assert_eq!(
            get_as(&state, "/me", Some("tok-bob")).await.0,
            StatusCode::OK
        );
        assert_eq!(
            get_as(&state, "/me", Some("tok-nobody")).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert!(AUTH_UNAVAILABLE.is_ascii());
        let unavailable =
            format!(r#"{{"error":"{AUTH_UNAVAILABLE}","reason":{{"kind":"unavailable"}}}}"#);
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let starved = sqlx::any::AnyPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_millis(200))
            .connect(&url)
            .await
            .expect("starved pool");
        let held = starved.acquire().await.expect("the only connection");
        let mut stalled = state.clone();
        stalled.db = starved.clone();
        for token in ["tok-bob", "tok-nobody"] {
            let ApiError(code, msg, _) = user_for_token(&stalled, token)
                .await
                .err()
                .expect("lookup fails");
            assert_eq!(
                (code, msg.as_str()),
                (StatusCode::SERVICE_UNAVAILABLE, AUTH_UNAVAILABLE)
            );
        }
        for path in ["/me", "/invites/rchat", "/openapi.json"] {
            assert_eq!(
                get_as(&stalled, path, Some("tok-bob")).await,
                (StatusCode::SERVICE_UNAVAILABLE, unavailable.clone()),
                "{path}"
            );
        }
        assert_eq!(
            get_as(&stalled, "/me", None).await.0,
            StatusCode::UNAUTHORIZED
        );
        drop(held);
        starved.close().await;
        crate::db::close(&state.db).await;
        assert_eq!(
            get_as(&state, "/me", Some("tok-bob")).await,
            (StatusCode::SERVICE_UNAVAILABLE, unavailable)
        );
        done(state, path).await;
    }

    #[tokio::test]
    async fn invites_have_their_own_strict_limiter() {
        let (state, path) = temp_state("strict_invites").await;
        let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
        let app =
            routes(state.clone(), &Roles::ALL, ClientIp(trusted), None).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let client = reqwest::Client::new();
        let mut limited = HashMap::new();
        let mut first = HashMap::new();
        for (post, path, tries) in [
            (true, "/servers/rchat/join", 40),
            (false, "/invites/rchat", 40),
            (false, "/auth/words/nobody", 20),
            (false, "/settings", 40),
            (true, "/config_shares", 40),
            (true, "/identity/p2p_binding", 40),
            (true, "/auth/recovery/challenge", 40),
            (true, "/auth/recovery", 40),
        ] {
            let mut count = 0;
            for n in 0..tries {
                let url = format!("http://{addr}{path}");
                let req = match post {
                    true => client.post(url),
                    false => client.get(url),
                };
                let res = req
                    .header("X-Forwarded-For", "203.0.113.7")
                    .send()
                    .await
                    .expect("request");
                if n == 0 {
                    first.insert(path, res.status());
                }
                if res.status() == StatusCode::TOO_MANY_REQUESTS {
                    count += 1;
                }
            }
            limited.insert(path, count);
        }
        assert!(limited["/servers/rchat/join"] >= 5, "{limited:?}");
        assert_eq!(first["/invites/rchat"], StatusCode::OK, "{first:?}");
        let other = client
            .get(format!("http://{addr}/invites/rchat"))
            .header("X-Forwarded-For", "198.51.100.9")
            .send()
            .await
            .expect("request");
        server.abort();
        assert_eq!(other.status(), StatusCode::OK);
        assert!(limited["/invites/rchat"] >= 5, "{limited:?}");
        assert!(limited["/config_shares"] >= 5, "{limited:?}");
        assert!(limited["/identity/p2p_binding"] >= 5, "{limited:?}");
        assert!(limited["/auth/recovery/challenge"] >= 5, "{limited:?}");
        assert!(limited["/auth/recovery"] >= 5, "{limited:?}");
        assert_eq!(limited["/auth/words/nobody"], 0, "{limited:?}");
        assert_eq!(limited["/settings"], 0, "{limited:?}");
        done(state, path).await;
    }

    #[tokio::test]
    async fn server_names_and_passwords_change_in_the_strict_bucket() {
        let (state, path) = temp_state("strict_servers").await;
        let trusted = ProxyTrust::from_config(false, Some("127.0.0.1")).expect("trust");
        let app =
            routes(state.clone(), &Roles::ALL, ClientIp(trusted), None).with_state(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        let client = reqwest::Client::new();
        let mut limited = HashMap::new();
        for (n, (method, path)) in [
            ("PATCH", "/servers/club"),
            ("POST", "/servers"),
            ("POST", "/servers/club/passwords"),
            ("GET", "/servers/club"),
            ("GET", "/servers/club/passwords"),
            ("POST", "/admin/servers"),
            ("GET", "/admin/servers"),
        ]
        .into_iter()
        .enumerate()
        {
            let mut count = 0;
            for _ in 0..40 {
                let res = client
                    .request(
                        method.parse().expect("method"),
                        format!("http://{addr}{path}"),
                    )
                    .header("X-Forwarded-For", format!("203.0.113.{n}"))
                    .send()
                    .await
                    .expect("request");
                if res.status() == StatusCode::TOO_MANY_REQUESTS {
                    count += 1;
                }
            }
            limited.insert(format!("{method} {path}"), count);
        }
        server.abort();
        assert!(limited["PATCH /servers/club"] >= 5, "{limited:?}");
        assert!(limited["POST /servers"] >= 5, "{limited:?}");
        assert!(limited["POST /servers/club/passwords"] >= 5, "{limited:?}");
        assert_eq!(limited["GET /servers/club"], 0, "{limited:?}");
        assert_eq!(limited["GET /servers/club/passwords"], 0, "{limited:?}");
        assert!(limited["POST /admin/servers"] >= 5, "{limited:?}");
        assert_eq!(limited["GET /admin/servers"], 0, "{limited:?}");
        done(state, path).await;
    }

    #[test]
    fn grant_lists_are_shaped_deduped_and_capped() {
        let one = "a".repeat(64);
        let list = format!("{one},{one}, bogus,{},{}", "A".repeat(64), "b".repeat(65));
        assert_eq!(parse_grants([list.as_str()]), vec![one.clone()]);
        let many: Vec<String> = (0..500).map(|n| format!("{n:064x}")).collect();
        let joined = many.join(",");
        let parsed = parse_grants([joined.as_str(), one.as_str()]);
        assert_eq!(parsed.len(), GRANTS_MAX);
        assert_eq!(parsed[..], many[..GRANTS_MAX]);
    }

    #[test]
    fn media_removed_events_carry_no_file_name() {
        let ev = crate::ws::WsEvent::MediaRemoved {
            at: crate::ws::At {
                server: Some("rchat".to_string()),
                channel_id: Some(1),
                dm_id: None,
                dm_users: None,
            },
            message_id: 2,
            removed_by_author: false,
        };
        let json = serde_json::to_value(&ev).expect("json");
        assert!(json.get("filename").is_none(), "{json}");
        assert_eq!(json["message_id"], 2);
    }

    #[test]
    fn forward_origins_are_structured_and_old_labels_read() {
        let channel = Origin::Channel {
            id: None,
            channel: "general".to_string(),
            server: "Rust \u{b7} Club".to_string(),
        };
        let fwd = ForwardRef::new(None, 1, 2, Some(&channel.stored()), None);
        assert_eq!(
            (
                fwd.origin.as_deref(),
                fwd.origin_dm,
                fwd.origin_channel.as_deref(),
                fwd.origin_server.as_deref()
            ),
            (
                Some("#general - Rust \u{b7} Club"),
                false,
                Some("general"),
                Some("Rust \u{b7} Club")
            )
        );
        let dm = ForwardRef::new(None, 1, 2, Some(&Origin::Dm.stored()), None);
        assert_eq!(
            (dm.origin.as_deref(), dm.origin_dm, dm.origin_server),
            (Some("Direct message"), true, None)
        );
        let none = ForwardRef::new(None, 1, 2, None, None);
        assert_eq!((none.origin, none.origin_dm), (None, false));
        let named = Origin::Server {
            server: "Vault".to_string(),
            channel: Some("lobby".to_string()),
        };
        assert_eq!(Origin::parse(&named.stored()), named);
        let fwd = ForwardRef::new(None, 1, 2, Some(&named.stored()), None);
        assert_eq!(
            (
                fwd.origin.as_deref(),
                fwd.origin_channel.as_deref(),
                fwd.origin_server.as_deref(),
                fwd.origin_server_channel.as_deref()
            ),
            (Some("Vault"), None, Some("Vault"), Some("lobby"))
        );
        let bare = Origin::parse(r#"{"kind":"server","server":"Vault"}"#);
        assert_eq!(
            bare,
            Origin::Server {
                server: "Vault".to_string(),
                channel: None,
            }
        );
        assert_eq!(bare.stored(), r#"{"kind":"server","server":"Vault"}"#);
        let json = serde_json::to_value(ForwardRef::new(None, 1, 2, Some(&bare.stored()), None))
            .expect("json");
        assert!(json.get("origin_server_channel").is_none(), "{json}");
        for (old, origin) in [
            ("Direct message", Origin::Dm),
            (
                "#general \u{b7} RChat",
                Origin::Channel {
                    id: None,
                    channel: "general".to_string(),
                    server: "RChat".to_string(),
                },
            ),
            (
                "Pub Hall",
                Origin::Server {
                    server: "Pub Hall".to_string(),
                    channel: None,
                },
            ),
        ] {
            assert_eq!(Origin::parse(old), origin);
        }
    }
}
