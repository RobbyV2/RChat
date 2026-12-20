use super::*;
use rchat_perms::{
    Mask,
    eval::{self, Mode, Ow},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A channel rule as stored. A rule with both masks 0 is read from its three flags.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermRow {
    pub subject: String,
    pub view: bool,
    pub send: bool,
    pub history: bool,
    #[serde(default)]
    pub allow: i64,
    #[serde(default)]
    pub deny: i64,
    #[serde(default)]
    pub merge: bool,
}

impl PermRow {
    pub fn evaluated(&self) -> (Ow, Mode) {
        let PermRow {
            subject,
            view,
            send,
            history,
            allow,
            deny,
            merge,
        } = self;
        let mode = match merge {
            true => Mode::Merge,
            false => Mode::Override,
        };
        eval::derived_row(
            *allow as Mask,
            *deny as Mask,
            mode,
            *view,
            *send,
            *history,
            subject.starts_with("u:"),
        )
    }
}

/// Which actions of a channel need an explicit allow from one of its rules (`restrict_view`,
/// `restrict_send`).
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct Restrict {
    pub view: bool,
    pub send: bool,
}

/// One explicit choice of a server or channel: a feature turned on or off there. A feature
/// without a choice follows its default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FeatureChoice {
    /// The feature's key (`attachments`, `calls`, ...).
    pub key: String,
    /// Whether the place turned it on (`true`) or off (`false`).
    pub on: bool,
}

/// The audience and side effects of a reaction follow the line being reacted to.
/// Kept on the bus so a reconnect or a delayed removal needs no message body.
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct ReactionLine {
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    pub kind: ReactionKind,
}

impl ReactionLine {
    pub fn posted(created_at: i64) -> Self {
        Self {
            created_at,
            expires_at: None,
            kind: ReactionKind::Post,
        }
    }

    pub fn post(self) -> bool {
        matches!(self.kind, ReactionKind::Post)
    }

    pub fn membership(self) -> bool {
        matches!(self.kind, ReactionKind::Membership)
    }
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum ReactionKind {
    Post,
    System,
    Membership,
}

/// The view rules of a channel (`restrict_view` and its overrides), taken before it is deleted
/// so `channel_deleted` and the `layout_changed` after it reach only those who could view it.
/// Routing only, never sent to a client.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct ViewRules {
    pub restrict: Restrict,
    pub rules: Vec<PermRow>,
    /// The @everyone mask of the channel's server; a node that does not send it means the
    /// default.
    #[serde(default)]
    pub everyone: Option<i64>,
    /// The channel; a node that does not send it shows the channel to nobody who is limited to
    /// a waiting room.
    #[serde(default)]
    pub channel: Option<i64>,
}

/// A link the app shows with its about text and under the sign-in form.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Link {
    /// 1 to 32 characters.
    #[cfg_attr(feature = "schema", schema(example = "Help"))]
    pub label: String,
    /// An `https` address.
    #[cfg_attr(feature = "schema", schema(example = "https://help.example.com"))]
    pub url: String,
}

/// An instance the app suggests when someone adds one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Suggestion {
    /// The instance's address: an `http` or `https` origin.
    #[cfg_attr(feature = "schema", schema(example = "https://chat.example.com"))]
    pub url: String,
    /// Up to 32 characters; may be empty.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(example = "Example"))]
    pub label: String,
}

/// Whether the instance's suggestions come after the app's own list or replace it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum SuggestionMode {
    #[default]
    Add,
    Replace,
}

/// The instances the app suggests.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Suggestions {
    /// `add` (after the list the app was built with) or `replace` (instead of it).
    #[serde(default)]
    pub mode: SuggestionMode,
    /// Up to 20 instances.
    #[serde(default)]
    pub list: Vec<Suggestion>,
}

/// The brand of this instance and of the app it serves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Brand {
    /// The instance's name, as in `GET /api/v1/instance`.
    #[cfg_attr(feature = "schema", schema(example = "Example Chat"))]
    pub instance_name: String,
    /// The name of the app this instance serves: its own, or the instance's name.
    #[cfg_attr(feature = "schema", schema(example = "Example Chat"))]
    pub app_name: String,
    /// Up to 16 characters, for home screens.
    #[cfg_attr(feature = "schema", schema(example = "Example"))]
    pub short_name: String,
    /// Plain text about the app, up to 1,000 characters; empty when unset.
    pub about: String,
    /// Up to 4 links.
    pub links: Vec<Link>,
    /// Plain text to show under the sign-in form, up to 300 characters; empty when unset.
    pub login_note: String,
    /// The instances the app suggests when someone adds one.
    pub suggestions: Suggestions,
    /// The uploaded images by kind (`logo`, `mark-32`, `mark-180`, `mark-192`, `mark-512`,
    /// `mark-maskable`), each as a path on this instance with its version. A kind that is
    /// missing has no image: the app shows its own.
    #[cfg_attr(feature = "schema", schema(example = json!({"logo": "/brand/logo.png?v=3f2a9c1e5b7d0a46"})))]
    pub assets: BTreeMap<String, String>,
}

/// Someone in a voice channel of a published P2P server, as a guest there sees them.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct RoomVoiceUser {
    /// A member's P2P identity key, or a guest's voice name (`@guest:` and 16 hex digits).
    pub id: String,
    /// The name they show in the P2P server, or `Guest` and the start of a guest's id. Not
    /// filtered.
    pub name: String,
    /// A guest.
    #[serde(default)]
    pub guest: bool,
    /// They said their mic is off.
    #[serde(default)]
    pub muted: bool,
    /// They said their sound is off.
    #[serde(default)]
    pub deafened: bool,
    /// Nobody plays their audio: they may not speak there, or the P2P server's moderators muted
    /// them.
    #[serde(default)]
    pub silenced: bool,
}

crate::text_enum! {
    /// Where a bulk delete job is: `running`, `done`, `cancelled` (by you) or `failed` (the scope
    /// went away or an error stopped it).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum JobStatus {
        Running = "running",
        Done = "done",
        Cancelled = "cancelled",
        Failed = "failed",
    }
}

/// A background deletion of every message in a scope (`all: true`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct BulkJob {
    /// Job id, for cancelling.
    pub id: i64,
    /// The scope, as in the request.
    pub scope: String,
    /// Where the job is.
    pub status: JobStatus,
    /// Messages deleted so far.
    pub deleted: i64,
    /// Messages looked at but not deleted (gone meanwhile, or no longer allowed).
    pub skipped: i64,
    /// How many messages it expected to delete when it started.
    pub estimate: i64,
    /// When it started.
    pub created_at: i64,
    /// When it ended; `null` while running.
    pub finished_at: Option<i64>,
    /// Why a `failed` job stopped.
    pub error: Option<String>,
}

/// Public facts about a server, without membership details.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct ServerSummaryLite {
    /// Lowercase server name, the server's unique key used in URLs.
    #[cfg_attr(feature = "schema", schema(example = "rustaceans"))]
    pub name: String,
    /// The name in its original casing.
    #[cfg_attr(feature = "schema", schema(example = "Rustaceans"))]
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
    pub join_mode: JoinMode,
    /// Whether server search lists it for people who aren't members, while anyone can read it
    /// by its name. Only servers people join by name (`name` and `password`) are ever listed.
    #[serde(default = "yes")]
    pub listed: bool,
    /// What members may set in their server profile: `all`, `no_names` or `off`.
    #[serde(default)]
    pub profiles_mode: ProfilesMode,
    /// What the server is about: plain text, at most 300 characters; `null` without one.
    #[serde(default)]
    pub description: Option<String>,
    /// How its icon is drawn: `letter` (the first letter of its name, the default) or
    /// `identicon` (a pattern made from its key), on its `banner_color` when it has one.
    #[serde(default)]
    pub icon_kind: IconKind,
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
    pub features: Vec<FeatureChoice>,
    /// Whether new messages of the server are stored encrypted with a key this site keeps
    /// (this is not end-to-end encryption), and whether the site requires it. Set with
    /// `PATCH /api/v1/servers/{name}`. Older servers send nothing, which reads as off.
    pub seal: SealView,
    /// Invites are paused: nobody new joins by themselves, by any way in, until `until`.
    /// Absent while they aren't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = JoinPause, required = false))]
    pub joins_paused: Option<JoinPause>,
    /// Moderators need two-factor authentication in this hosted server.
    #[serde(default)]
    pub mod_totp: bool,
}

/// A pause of a server's invites.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct JoinPause {
    /// When it ends, Unix seconds; `null` until a manager resumes invites.
    #[cfg_attr(feature = "schema", schema(required))]
    pub until: Option<i64>,
}

/// A channel in a server.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Channel {
    /// Channel id, unique across the instance.
    pub id: i64,
    /// Channel name, unique within the server, at most 100 characters.
    #[cfg_attr(feature = "schema", schema(example = "general"))]
    pub name: String,
    /// Text or voice.
    pub kind: ChannelKind,
    /// Minimum seconds between two messages from the same member, 0 (off) to 21600; members
    /// with Bypass slow mode in the channel (Manage channels passes it) are exempt.
    pub slowmode_seconds: i64,
    /// Seconds until new messages in this channel disappear. The shortest active
    /// channel or sender role timer wins. Omitted when off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = i64, required = false))]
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
    #[cfg_attr(feature = "schema", schema(value_type = i64, minimum = 0))]
    pub follows_max: Option<i64>,
    /// Subscription counts visible to managers of the destination channel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = FollowCounts, required = false))]
    pub follows: Option<FollowCounts>,
    /// Current subscriptions of this announcement channel, visible to its channel managers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = i64, required = false))]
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
    pub features: Vec<FeatureChoice>,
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

/// A category in a channel layout, with its channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Separator {
    /// Separator id, unique across the instance.
    pub id: i64,
    /// Text on the line, exactly as written: at most 100 characters, empty for a bare line.
    #[cfg_attr(feature = "schema", schema(example = "updates"))]
    pub label: String,
    /// How the line is drawn.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(required = true))]
    pub style: SeparatorStyle,
    /// Id of the category it is listed in; `null` lists it among the channels without one.
    #[serde(default)]
    pub category_id: Option<i64>,
    /// How many channels of its list are above it, counting the channels the caller can see.
    /// Separators with the same `after` keep the order they have in their list.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schema(required = true))]
    pub after: i64,
}

/// The order of a server's channel list: channels without a category first, then each
/// category with its channels.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Role {
    /// This role grants permissions only to members with two-factor authentication.
    #[serde(default)]
    pub requires_totp: bool,
    /// Role id, unique across the instance.
    pub id: i64,
    /// Role name, at most 100 characters.
    #[cfg_attr(feature = "schema", schema(example = "Moderator"))]
    pub name: String,
    /// Name color as `#rrggbb`.
    #[cfg_attr(feature = "schema", schema(example = "#e91e63"))]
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
    #[cfg_attr(feature = "schema", schema(example = 6))]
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
    #[cfg_attr(feature = "schema", schema(value_type = i64, required = false))]
    pub disappear_seconds: Option<i64>,
}

crate::text_enum! {
    /// What a job does to the stored messages of its place.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum Direction {
        /// Stores encrypted what the place stored plain before it encrypted new messages.
        Seal = "seal",
        /// Stores encrypted messages plain again.
        Unseal = "unseal",
    }
}

/// Where a job is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    Running,
    Done,
    Failed,
}

impl JobState {
    pub fn parse(text: &str) -> Option<JobState> {
        match text {
            "running" => Some(JobState::Running),
            "done" => Some(JobState::Done),
            "failed" => Some(JobState::Failed),
            _ => None,
        }
    }
}

/// A job over the stored messages of one place.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct SealJob {
    /// The job's id.
    pub id: i64,
    /// `s:<server>`, `d:<dm id>` or `*` (every place).
    #[cfg_attr(feature = "schema", schema(example = "s:club"))]
    pub place: String,
    /// What it does.
    pub direction: Direction,
    /// The newest message id when the job started: it covers messages up to it.
    pub upto: i64,
    /// The message id it has finished up to.
    pub done: i64,
    /// The message id before the first one of the place it covers, while it runs (0 once it
    /// ended): how far it got is `(done - from) / (upto - from)`.
    #[serde(default)]
    pub from: i64,
    /// Whether it runs, ended, or stopped on an error.
    pub state: JobState,
    /// Unix seconds.
    pub created_at: i64,
    /// Unix seconds, once it ended.
    pub finished_at: Option<i64>,
}

/// Whether a server or DM stores new messages encrypted.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct SealView {
    /// New messages are stored encrypted, by the place's own switch or because the site
    /// requires it.
    pub on: bool,
    /// The site requires it, so the switch can't be turned off.
    pub forced: bool,
    /// The place's own switch, whatever the site requires.
    #[serde(default)]
    pub own: bool,
    /// The site requires it of this server in particular; false for a DM. With
    /// `encryption_required` of the settings, a client keeps `on` and `forced` current when only
    /// the site-wide requirement changes.
    #[serde(default)]
    pub server_forced: bool,
}

/// How a server's icon is drawn, on the server's `banner_color` when it has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum IconKind {
    /// The first letter of the server's name.
    #[default]
    Letter,
    /// A pattern made from the server's key.
    Identicon,
}

impl IconKind {
    pub fn as_str(self) -> &'static str {
        match self {
            IconKind::Letter => "letter",
            IconKind::Identicon => "identicon",
        }
    }

    /// The stored column: `NULL` and anything unknown read as a letter.
    pub fn stored(value: Option<&str>) -> Self {
        match value {
            Some("identicon") => IconKind::Identicon,
            _ => IconKind::Letter,
        }
    }
}
