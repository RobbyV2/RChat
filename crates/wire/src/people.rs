use super::*;
use serde::{Deserialize, Serialize};

/// A user you blocked.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct BlockedUser {
    /// The blocked user.
    pub user: UserRef,
    /// When you blocked them, Unix seconds.
    pub blocked_at: i64,
}

crate::text_enum! {
    /// Who may open a DM with you or write in one.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum DmPolicy {
        /// Anyone who has not been blocked.
        #[default]
        Everyone = "everyone",
        /// Only your friends.
        Friends = "friends",
    }
}

crate::text_enum! {
    /// Who may send you a friend request.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum RequestPolicy {
        /// Anyone who has not been blocked.
        #[default]
        Everyone = "everyone",
        /// People who are a member of a server you are a member of.
        Servers = "servers",
        /// Nobody.
        Nobody = "nobody",
    }
}

crate::text_enum! {
    /// Who can see your profile (your description, banner color and when you joined) and find you
    /// by name. The instance's `profile_choices` decides which choices apply.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum ProfilePolicy {
        /// Whoever the instance's `profile_visibility` allows.
        #[default]
        Default = "default",
        /// People who share a server, a direct conversation you wrote in or a friendship with you.
        Shared = "shared",
        /// Only your friends, and people whose friend request to you is pending.
        Friends = "friends",
        /// Everyone.
        Everyone = "everyone",
    }
}

impl ProfilePolicy {
    /// The stored form: `None` for the instance's level.
    pub fn stored(self) -> Option<&'static str> {
        match self {
            ProfilePolicy::Default => None,
            ProfilePolicy::Shared | ProfilePolicy::Friends | ProfilePolicy::Everyone => {
                Some(self.as_str())
            }
        }
    }

    pub fn parse(stored: Option<&str>) -> ProfilePolicy {
        stored
            .and_then(ProfilePolicy::from_text)
            .unwrap_or_default()
    }
}

crate::text_enum! {
    /// Which other instances can see your name and picture.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum RemoteProfilePolicy {
        /// Instances you wrote to or accepted a letter from.
        #[default]
        Known = "known",
        Everyone = "everyone",
        Nobody = "nobody",
    }
}

/// Your privacy settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Privacy {
    /// Who can DM you.
    pub dms: DmPolicy,
    /// Who can send you friend requests.
    pub friend_requests: RequestPolicy,
    /// Who can see your profile and find you by name.
    #[serde(default)]
    pub profile: ProfilePolicy,
    /// Who can see your name and picture on other instances.
    #[serde(default)]
    pub profile_remote: RemoteProfilePolicy,
}

/// One of your friends.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Friend {
    /// The friend.
    pub user: UserRef,
    /// When you became friends, Unix seconds.
    pub since: i64,
    /// Whether they have the site open (never for users who appear offline).
    pub online: bool,
}

/// A pending friend request.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct FriendRequest {
    /// The other user: the sender of an incoming request, the recipient of an outgoing one.
    pub user: UserRef,
    /// When the request was sent, Unix seconds.
    pub created_at: i64,
    /// `true` when the request was sent to you.
    pub incoming: bool,
}

/// A user as shown next to messages and in lists. A deleted account still appears, as its
/// username on a grey color avatar.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct UserRef {
    /// Lowercase username, the user's unique key.
    #[cfg_attr(feature = "schema", schema(example = "alice"))]
    pub username: String,
    /// The name shown for the user: the username as registered until they change it.
    #[cfg_attr(feature = "schema", schema(example = "Alice"))]
    pub display_name: String,
    /// How the avatar is drawn.
    pub avatar_kind: AvatarKind,
    /// Avatar color as lowercase `#rrggbb` when `avatar_kind` is `color`. For identicons it is
    /// the chosen background color, or `null` for the default background.
    #[cfg_attr(feature = "schema", schema(example = "#4caf50"))]
    pub avatar_color: Option<String>,
    /// The id of the user's uploaded profile picture, served at
    /// `GET /api/v1/avatars/{id}/{size}`; `null` without one. The avatar of `avatar_kind` is
    /// what shows until the picture has loaded, and when it is not shown.
    #[serde(default)]
    #[cfg_attr(
        feature = "schema",
        schema(example = "0123456789abcdef0123456789abcdef")
    )]
    pub avatar_image: Option<String>,
    /// How the user asks to be answered: `mention` to be pinged by replies to their messages,
    /// `no_mention` to be answered without a ping. Absent without a preference. A reply still
    /// pings or not as its sender chose (`mention_reply`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(value_type = ReplyPreference, required = false))]
    pub reply_preference: Option<ReplyPreference>,
}

/// A server member: the user's `UserRef` fields plus their standing in the server.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
    /// How the member joined. Only in member lists and searches for callers with
    /// Manage invites. Instance placements never reveal the source of the membership.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined_via: Option<JoinedVia>,
    /// Who made the invite link the member joined with (their username). Only for callers with
    /// the Manage invites permission, in the same lists as `joined_via`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invited_by: Option<String>,
    /// The member's running timeout. Only in `GET /api/v1/servers/{name}/members` and `GET
    /// /api/v1/servers/{name}/members/search` for callers with the Timeout members permission;
    /// absent otherwise and when none is running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<MemberTimeout>,
    /// The name and avatar the member set for this server; absent when they use the account's,
    /// and while server profiles are off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<MemberLook>,
}

fn extra_kind() -> String {
    "extra".to_string()
}

/// How the member joined, without the password or the source of an instance placement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct JoinedVia {
    /// `permanent`, `extra`, `removed` (a password missing before upgrade), or `instance`.
    #[serde(default = "extra_kind")]
    pub kind: String,
    /// Stable password id. Zero for an instance placement.
    pub id: i64,
    /// Its label; `null` when it has none.
    pub label: Option<String>,
}

/// Where a notice came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum NoticeKind {
    /// An automation of a server: its `notify` action, or what a press came to while you had
    /// no connection open.
    Automation,
    /// A reminder you set came due.
    Reminder,
    /// A scheduled message could not be sent.
    Scheduled,
    /// Something happened to the account's own security: a sign-in with the backup phrase or a
    /// recovery code, codes turned on or off, new recovery codes, wrong codes after the right
    /// password, a new remembered device. Never dropped for newer notices.
    Security,
    /// A moderation warning from a server.
    Warning,
}

impl NoticeKind {
    pub fn name(self) -> &'static str {
        match self {
            NoticeKind::Automation => "automation",
            NoticeKind::Reminder => "reminder",
            NoticeKind::Scheduled => "scheduled",
            NoticeKind::Security => "security",
            NoticeKind::Warning => "warning",
        }
    }

    pub fn parse(s: &str) -> Option<NoticeKind> {
        match s {
            "automation" => Some(NoticeKind::Automation),
            "reminder" => Some(NoticeKind::Reminder),
            "scheduled" => Some(NoticeKind::Scheduled),
            "security" => Some(NoticeKind::Security),
            "warning" => Some(NoticeKind::Warning),
            _ => None,
        }
    }
}

/// A reply only you see.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Notice {
    /// Its id, for dismissing it.
    pub id: i64,
    /// The server it came from; `null` once that server is gone.
    pub server: Option<String>,
    /// The channel it belongs to, where it shows at the end of the list; `null` when none.
    pub channel_id: Option<i64>,
    /// Where it came from.
    pub kind: NoticeKind,
    /// What it says.
    pub text: String,
    /// UTF-16 ranges of substituted values, absent for notices saved before this feature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub spans: Option<Vec<FeedbackSpan>>,
    /// Where it points; `null` when nowhere.
    pub jump: Option<FeedbackJump>,
    /// Unix seconds when it was made.
    pub created_at: i64,
    /// Whether you dismissed it.
    pub seen: bool,
}

/// Where a member stands: `in`, `pending` (not let in yet), `held` (a moderator has to let them
/// in) or `rules` (they have to agree to the updated rules).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum GateState {
    In,
    Pending,
    Held,
    Rules,
}

impl From<rchat_automation::onboarding::Gate> for GateState {
    fn from(gate: rchat_automation::onboarding::Gate) -> GateState {
        use rchat_automation::onboarding::Gate;
        match gate {
            Gate::In => GateState::In,
            Gate::Pending => GateState::Pending,
            Gate::Held => GateState::Held,
            Gate::RulesLock => GateState::Rules,
        }
    }
}

/// What members of a server may set in their server profile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ProfilesMode {
    /// Name, avatar, banner color and description.
    #[default]
    All,
    /// Everything but the name.
    NoNames,
    /// Nothing: stored server profiles are kept and not shown.
    Off,
}

impl ProfilesMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ProfilesMode::All => "all",
            ProfilesMode::NoNames => "no_names",
            ProfilesMode::Off => "off",
        }
    }

    pub fn parse(raw: &str) -> ProfilesMode {
        match raw {
            "no_names" => ProfilesMode::NoNames,
            "off" => ProfilesMode::Off,
            _ => ProfilesMode::All,
        }
    }
}

/// The part of a server profile shown wherever the member is listed: each field is `null` when
/// the member uses the account's value.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MemberLook {
    /// The name shown for the member in this server.
    #[cfg_attr(feature = "schema", schema(example = "Ali"))]
    pub name: Option<String>,
    /// How the avatar is drawn in this server; `null` uses the whole account avatar.
    pub avatar_kind: Option<AvatarKind>,
    /// Lowercase `#rrggbb` color of a `color` avatar or background of an `identicon`. Only set
    /// together with `avatar_kind`.
    #[cfg_attr(feature = "schema", schema(example = "#4caf50"))]
    pub avatar_color: Option<String>,
    /// The id of the profile picture uploaded for this server (see `UserRef.avatar_image`);
    /// `null` without one. It shows over the avatar of this look, or over the account's when
    /// `avatar_kind` is `null`. A look with an `avatar_kind` and no picture shows no picture.
    #[serde(default)]
    pub avatar_image: Option<String>,
}

impl MemberLook {
    pub fn shown(self) -> Option<MemberLook> {
        match (&self.name, self.avatar_kind, &self.avatar_image) {
            (None, None, None) => None,
            (_, _, _) => Some(self),
        }
    }

    /// `user` as this look shows it.
    pub fn over(&self, user: &UserRef) -> UserRef {
        let (avatar_kind, avatar_color) = match self.avatar_kind {
            Some(kind) => (kind, self.avatar_color.clone()),
            None => (user.avatar_kind, user.avatar_color.clone()),
        };
        let avatar_image = match (self.avatar_kind, &self.avatar_image) {
            (_, Some(image)) => Some(image.clone()),
            (Some(_), None) => None,
            (None, None) => user.avatar_image.clone(),
        };
        UserRef {
            username: user.username.clone(),
            display_name: self
                .name
                .clone()
                .unwrap_or_else(|| user.display_name.clone()),
            avatar_kind,
            avatar_color,
            avatar_image,
            reply_preference: user.reply_preference,
        }
    }
}

/// A timeout that is running now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct MemberTimeout {
    /// When it ends, in unix seconds.
    pub until: i64,
    /// Seconds left when the response or event was made.
    pub remaining: i64,
    /// The reason the moderator gave.
    pub reason: Option<String>,
}

/// What a security alert to the account's connections is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Alert {
    /// A sign-in with the backup phrase.
    PhraseSignIn,
    /// A sign-in with a recovery code.
    RecoveryCodeSignIn,
    /// A site admin reset the authenticator.
    AdminTwoFactorReset,
}

crate::text_enum! {
    /// How an avatar is drawn: `identicon` is a pattern generated from the username (on the
    /// `avatar_color` background when one is set), `color` is a solid `avatar_color` circle.
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum AvatarKind {
        Identicon = "identicon",
        Color = "color",
    }
}

/// How an account asks to be answered: `mention` to be pinged by replies to its messages,
/// `no_mention` to be answered without a ping.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReplyPreference {
    Mention,
    NoMention,
}

impl ReplyPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            ReplyPreference::Mention => "mention",
            ReplyPreference::NoMention => "no_mention",
        }
    }

    /// The stored choice; a value this build does not know reads as no preference.
    pub fn stored(s: Option<&str>) -> Option<ReplyPreference> {
        match s {
            Some("mention") => Some(ReplyPreference::Mention),
            Some("no_mention") => Some(ReplyPreference::NoMention),
            Some(_) | None => None,
        }
    }
}

crate::text_enum! {
    /// `text` channels hold messages, `forum` channels organize messages as posts, and `voice`
    /// channels hold voice and video calls.
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum ChannelKind {
        Text = "text",
        Forum = "forum",
        Voice = "voice",
    }
}

crate::text_enum! {
    /// `server`: uploaded through `POST /api/v1/media` and stored by the instance. `p2p`: kept in the
    /// sender's browser and shared peer to peer while they are online; the server stores only the
    /// metadata.
    #[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum MediaKind {
        Server = "server",
        P2p = "p2p",
    }
}
