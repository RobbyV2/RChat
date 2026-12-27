use serde::{Deserialize, Serialize};

/// Who may see an account's profile, least open first: `friends` (only an account's own
/// choice), `shared` (people who share a server, a direct conversation the account wrote in or
/// a friendship with it), `public_servers` (also everyone, for an account in a server anyone
/// can read) and `everyone`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum Level {
    Friends,
    Shared,
    PublicServers,
    Everyone,
}

impl Level {
    pub const KEY: &str = rchat_settings::items::PROFILE_VISIBILITY.key();
    pub const ENV: &str = rchat_settings::items::PROFILE_VISIBILITY.env();

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Friends => "friends",
            Level::Shared => "shared",
            Level::PublicServers => "public_servers",
            Level::Everyone => "everyone",
        }
    }

    /// The instance level `value` names.
    pub fn parse(value: &str) -> Option<Level> {
        match value {
            "everyone" => Some(Level::Everyone),
            "public_servers" => Some(Level::PublicServers),
            "shared" => Some(Level::Shared),
            _ => None,
        }
    }
}

crate::text_enum! {
    /// What accounts may choose for themselves (`profile_choices`): `any` of the three choices,
    /// only a `narrower` one than the instance's level (a wider one acts as no choice), or nothing
    /// (`site`: every account follows the instance's level, and stored choices are kept).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum ProfileChoices {
        Any = "any",
        Narrower = "narrower",
        Site = "site",
    }
}

impl ProfileChoices {
    pub const KEY: &str = rchat_settings::items::PROFILE_CHOICES.key();
    pub const ENV: &str = rchat_settings::items::PROFILE_CHOICES.env();
}

/// How people may register. Password sign-up can be open or require a registration code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[cfg_attr(feature = "cli", derive(clap::ValueEnum))]
#[serde(rename_all = "lowercase")]
pub enum Registration {
    #[default]
    Open,
    Codes,
    Sso,
    Closed,
}

impl Registration {
    pub const KEY: &str = rchat_settings::items::AUTH_REGISTRATION.key();
    pub const ENV: &str = rchat_settings::items::AUTH_REGISTRATION.env();

    /// A first provider login may create an account only in these modes.
    pub fn provider_signup(self) -> bool {
        matches!(self, Self::Open | Self::Sso)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Registration::Open => "open",
            Registration::Codes => "codes",
            Registration::Sso => "sso",
            Registration::Closed => "closed",
        }
    }

    pub fn parse(value: &str) -> Option<Registration> {
        match value.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Registration::Open),
            "codes" => Some(Registration::Codes),
            "sso" => Some(Registration::Sso),
            "closed" => Some(Registration::Closed),
            _ => None,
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

/// Where the profanity filter applies when `profanity_filter` is on. `links` covers the
/// domain part of URLs inside messages: off skips `scheme://host` and still reads the
/// path and the prose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
#[derive(Clone, Copy, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
    /// People can grant applications access to selected encrypted chats.
    #[serde(default)]
    pub application_encrypted_access: bool,
    /// Allow local accounts to adopt client metadata from HTTPS addresses.
    #[serde(default)]
    pub application_metadata_documents: bool,
    /// Who may register applications. The list of allowed people stays private.
    #[serde(default)]
    pub application_registration: ServerCreation,
    /// Who can approve sign-in to RChat from another device.
    #[serde(default)]
    pub device_sign_in: DeviceSignIn,
    /// Who can create proxy applications for protected sites.
    #[serde(default)]
    pub proxy_apps: ProxyApps,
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
    /// Signed-in users may download channel and DM histories for offline use.
    #[serde(default = "yes")]
    pub bulk: bool,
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
    /// Scheduled stages and opt-in notifications for room events.
    #[serde(default = "yes")]
    pub room_events: bool,
    /// Allow members to open installed workspace apps and edit their records.
    #[serde(default = "yes")]
    pub workspace_apps: bool,
    /// Owners can approve links between installed apps on this site.
    #[serde(default)]
    pub app_links: bool,
    /// Explicitly approved remote members can access a shared app through their instance.
    #[serde(default)]
    pub apps_remote: bool,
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
    /// Password registration requires `password_login` and either `open` or `codes`.
    /// In `codes` mode it also requires a live registration code. The other modes
    /// are `sso` (single sign-on only) and `closed`.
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
    /// Exchange calls with other instances. When off, queued items wait.
    #[serde(default = "yes")]
    pub fed: bool,
    /// Only exchange calls with instances allowed for the service.
    #[serde(default)]
    pub fed_allowlist: bool,
    /// Request and serve invite previews across instances.
    #[serde(default = "yes")]
    pub fed_invites: bool,
    /// Request and serve profiles across instances, subject to each person's privacy settings.
    #[serde(default = "yes")]
    pub fed_profiles: bool,
    /// Accept reports from other instances. Sending reports is independent.
    #[serde(default = "yes")]
    pub fed_reports: bool,
    /// Search for and list public servers across instances.
    #[serde(default = "yes")]
    pub fed_directory: bool,
    /// Which instances may send members to servers that opt in here.
    #[serde(default)]
    pub fed_servers_in: FedServerMode,
    /// Which instances may host servers for accounts here.
    #[serde(default)]
    pub fed_servers_out: FedServerMode,
    /// Which instances may share server copies with this instance.
    #[serde(default)]
    pub fed_servers_hold: FedServerMode,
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
    pub session_addresses: AddressPolicy,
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
    pub protection_totp: ProtectionScope,
    /// Hours an account has to set up authenticator codes once they are required, 0 to 720. 72
    /// by default.
    #[serde(default = "three_days")]
    pub protection_totp_grace_hours: i64,
    /// Who must save a backup phrase (`PROTECTION_BACKUP_PHRASE`): `off`, `admins` or
    /// `everyone`. Off by default.
    #[serde(default)]
    pub protection_backup_phrase: ProtectionScope,
    /// Hours an account has to save a backup phrase once one is required, 0 to 720. 72 by
    /// default.
    #[serde(default = "three_days")]
    pub protection_backup_phrase_grace_hours: i64,
    /// Whether the site hosts profile posts. Each post keeps its own audience.
    #[serde(default = "yes")]
    pub profile_posts: bool,
    /// Guests may read public profile posts when guest access, the author and
    /// profile visibility allow it. Guests cannot post or interact.
    #[serde(default = "yes")]
    pub guest_posts: bool,
    /// Authors may choose a public audience for individual profile posts.
    #[serde(default = "yes")]
    pub public_posts: bool,
    /// Whether profile posts support media attachments.
    #[serde(default = "yes")]
    pub post_media: bool,
    /// Whether authors may offer RSS feeds of posts visible to signed-out readers.
    #[serde(default = "yes")]
    pub post_rss: bool,
    /// Whether signed-in people may follow profiles for their posts.
    #[serde(default = "yes")]
    pub post_follows: bool,
    /// Whether signed-in people may reply to profile posts they can read.
    #[serde(default = "yes")]
    pub post_replies: bool,
    /// Whether signed-in people may boost posts within the original audience.
    #[serde(default = "yes")]
    pub post_boosts: bool,
    /// Whether signed-in people may mark profile posts as favorites.
    #[serde(default = "yes")]
    pub post_favorites: bool,
    /// Whether the site offers timelines of profile posts.
    #[serde(default = "yes")]
    pub social_feed: bool,
    /// Whether viewers may choose personalized ordering for their timelines.
    #[serde(default = "yes")]
    pub social_ranking: bool,
    /// Whether viewers may receive suggestions. Authors must opt in separately
    /// before their eligible public posts can be recommended.
    #[serde(default = "yes")]
    pub recommendations: bool,
    /// Whether the site supports ActivityPub. Off by default. Receiving remote
    /// posts and publishing to other sites require separate account choices.
    /// Publishing also requires explicit consent for the individual public post.
    #[serde(default)]
    pub activitypub: bool,
    /// Whether profile posts support video when post media is enabled.
    #[serde(default = "yes")]
    pub post_video: bool,
    /// Whether profile posts support audio when post media is enabled.
    #[serde(default = "yes")]
    pub post_audio: bool,
    /// Whether profile posts support tags and topics.
    #[serde(default = "yes")]
    pub post_tags: bool,
    /// Whether people may search posts visible to them. Topic discovery also
    /// requires tags to be enabled.
    #[serde(default = "yes")]
    pub post_search: bool,
    /// Whether profile posts support polls.
    #[serde(default = "yes")]
    pub post_polls: bool,
    /// Whether people may receive notifications about profile post activity.
    #[serde(default = "yes")]
    pub post_notices: bool,
    /// Whether signed-in people may keep private bookmarks of profile posts.
    #[serde(default = "yes")]
    pub post_bookmarks: bool,
}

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
        application_encrypted_access: false,
        application_metadata_documents: false,
        application_registration: ServerCreation::Nobody,
        device_sign_in: DeviceSignIn::Off,
        proxy_apps: ProxyApps::Off,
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
        bulk: false,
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
        room_events: false,
        workspace_apps: false,
        app_links: false,
        apps_remote: false,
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
        fed: false,
        fed_allowlist: false,
        fed_invites: false,
        fed_profiles: false,
        fed_reports: false,
        fed_directory: false,
        fed_servers_in: FedServerMode::Off,
        fed_servers_out: FedServerMode::Off,
        fed_servers_hold: FedServerMode::Off,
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
        session_addresses: AddressPolicy::Off,
        temp_password_hours: 1,
        two_factor_remember_days: 0,
        protection_totp: ProtectionScope::Off,
        protection_totp_grace_hours: 0,
        protection_backup_phrase: ProtectionScope::Off,
        protection_backup_phrase_grace_hours: 0,
        profile_posts: false,
        guest_posts: false,
        public_posts: false,
        post_media: false,
        post_rss: false,
        post_follows: false,
        post_replies: false,
        post_boosts: false,
        post_favorites: false,
        social_feed: false,
        social_ranking: false,
        recommendations: false,
        activitypub: false,
        post_video: false,
        post_audio: false,
        post_tags: false,
        post_search: false,
        post_polls: false,
        post_notices: false,
        post_bookmarks: false,
    };
    /// Neither uploads nor P2P attachments: messages are text and emoji only.
    pub fn text_only(&self) -> bool {
        !self.asset_uploads && !self.p2p_attachments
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
            application_encrypted_access,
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
            fed,
            fed_allowlist,
            fed_invites,
            fed_profiles,
            fed_reports,
            fed_directory,
            server_profiles,
            docs,
            scheduled_messages,
            bulk,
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
            room_events,
            workspace_apps,
            app_links,
            apps_remote,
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
            profile_posts,
            guest_posts,
            public_posts,
            post_media,
            post_rss,
            post_follows,
            post_replies,
            post_boosts,
            post_favorites,
            social_feed,
            social_ranking,
            recommendations,
            activitypub,
            post_video,
            post_audio,
            post_tags,
            post_search,
            post_polls,
            post_notices,
            post_bookmarks,
        ];
        None
    }

    /// Whether password registration is available, subject to any code requirement.
    pub fn password_signup(&self) -> bool {
        self.password_login && matches!(self.registration, Registration::Open | Registration::Codes)
    }
}

/// The public settings as `GET /api/v1/settings` and the `settings_changed` WebSocket event
/// send them: every switch of `Settings`, plus the lists that are public.
#[derive(Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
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
    #[cfg_attr(feature = "schema", schema(required = false))]
    pub e2ee_compliance_key: Option<String>,
}

impl std::ops::Deref for PublicSettings {
    type Target = Settings;

    fn deref(&self) -> &Settings {
        &self.settings
    }
}

pub fn target_default() -> bool {
    true
}

pub fn thirty() -> i64 {
    30
}

/// What an instance from before `profile_visibility` does.
pub fn everyone() -> Level {
    Level::Everyone
}

/// What an instance from before `profile_choices` does.
pub fn narrower() -> ProfileChoices {
    ProfileChoices::Narrower
}

/// How long a temporary password of an instance from before `temp_password_hours` lasts.
pub fn three_days() -> i64 {
    72
}

pub fn yes() -> bool {
    true
}

pub fn default_follows_per_server() -> i64 {
    rchat_settings::items::FOLLOWS_PER_SERVER.default()
}

pub fn default_followers_per_channel() -> i64 {
    rchat_settings::items::FOLLOWERS_PER_CHANNEL.default()
}

pub fn default_follow_deliveries_per_minute() -> i64 {
    rchat_settings::items::FOLLOW_DELIVERIES_PER_MINUTE.default()
}

pub fn default_follow_queue_max() -> i64 {
    rchat_settings::items::FOLLOW_QUEUE_MAX.default()
}

pub fn default_follow_publishes_per_minute() -> i64 {
    rchat_settings::items::FOLLOW_PUBLISHES_PER_MINUTE.default()
}

pub fn default_follows_per_channel() -> i64 {
    rchat_settings::items::FOLLOWS_PER_CHANNEL.default()
}

crate::text_enum! {
    /// Who can approve a new RChat session from another signed-in device.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum DeviceSignIn {
        On = "on",
        NotAdmins = "not_admins",
        #[default]
        Off = "off",
    }
}

crate::text_enum! {
    /// Who can create proxy applications for protected sites.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "snake_case")]
    pub enum ProxyApps {
        Admins = "admins",
        #[default]
        Off = "off",
    }
}

impl ProxyApps {
    pub const KEY: &'static str = rchat_settings::items::PROXY_APPS.key();
}

impl DeviceSignIn {
    pub const KEY: &'static str = rchat_settings::items::DEVICE_SIGN_IN.key();
}

crate::text_enum! {
    /// Who may create servers with `POST /api/v1/servers`: `everyone`, `nobody`, or `some` (the
    /// accounts and role holders the instance lists). `can_create_servers` in `GET /api/v1/me`
    /// says what it means for the caller.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum ServerCreation {
        #[default]
        Everyone = "everyone",
        Nobody = "nobody",
        Some = "some",
    }
}

impl ServerCreation {
    pub const KEY: &str = rchat_settings::items::SERVER_CREATION.key();
    pub const ENV: &str = rchat_settings::items::SERVER_CREATION.env();
}

crate::text_enum! {
    /// How people get into servers by themselves: `everyone` may join any server they can open,
    /// `invites` needs a server password or a ticket (a server without a password can't be joined
    /// or opened by its name alone), `nobody` turns joining off (only members open servers).
    /// Members stay in their servers either way.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum ServerJoining {
        #[default]
        Everyone = "everyone",
        Invites = "invites",
        Nobody = "nobody",
    }
}

crate::text_enum! {
    /// Site policy for joining or sharing servers across instances.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum FedServerMode {
        #[default]
        Off = "off",
        Listed = "listed",
        Any = "any",
    }
}

impl ServerJoining {
    pub const KEY: &str = rchat_settings::items::SERVER_JOINING.key();
    pub const ENV: &str = rchat_settings::items::SERVER_JOINING.env();
}

crate::text_enum! {
    /// Who needs a proof-of-work trust token for the API: `both` (accounts and people without
    /// one), `guests`, `accounts` or `none`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum PowWho {
        #[default]
        Both = "both",
        Guests = "guests",
        Accounts = "accounts",
        None = "none",
    }
}

impl PowWho {
    pub const KEY: &str = rchat_settings::items::POW_WHO.key();
    pub const ENV: &str = rchat_settings::items::POW_WHO.env();
}

crate::text_enum! {
    /// Who may start a direct conversation with `POST /api/v1/dms`: `everyone`, `friends` (only
    /// with a friend) or `nobody`. Conversations that exist keep working, and so does the self DM.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum DmCreation {
        #[default]
        Everyone = "everyone",
        Friends = "friends",
        Nobody = "nobody",
    }
}

impl DmCreation {
    pub const KEY: &str = rchat_settings::items::DM_CREATION.key();
    pub const ENV: &str = rchat_settings::items::DM_CREATION.env();
}

crate::text_enum! {
    /// Who must have a protection: `off` (nobody), `admins` (the people who run this site) or `everyone`.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum ProtectionScope {
        #[default]
        Off = "off",
        Admins = "admins",
        Everyone = "everyone",
    }
}

impl ProtectionScope {
    pub const TOTP: &str = rchat_settings::items::PROTECTION_TOTP.key();
    pub const PHRASE: &str = rchat_settings::items::PROTECTION_BACKUP_PHRASE.key();
    pub const TOTP_GRACE: &str = rchat_settings::items::PROTECTION_TOTP_GRACE_HOURS.key();
    pub const PHRASE_GRACE: &str =
        rchat_settings::items::PROTECTION_BACKUP_PHRASE_GRACE_HOURS.key();
}

crate::text_enum! {
    /// What an account that signed in with a temporary password must do: `required` (its sessions
    /// can only change the password, read the account and sign out) or `encouraged` (it works as
    /// usual until the temporary password expires, then as under `required`).
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
    #[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
    #[serde(rename_all = "lowercase")]
    pub enum TempChange {
        #[default]
        Required = "required",
        Encouraged = "encouraged",
    }
}

impl TempChange {
    pub const KEY: &str = rchat_settings::items::TEMP_PASSWORD_CHANGE.key();
    pub const ENV: &str = rchat_settings::items::TEMP_PASSWORD_CHANGE.env();
}

/// Whether the instance still has the built-in server it started with.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum Builtin {
    #[default]
    Kept,
    Removed,
}

impl Builtin {
    pub fn from_stored(value: Option<&str>) -> Self {
        match value {
            Some("removed") => Self::Removed,
            _ => Self::Kept,
        }
    }
}

/// Site policy controlling the network addresses retained for account sessions.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
#[serde(rename_all = "lowercase")]
pub enum AddressPolicy {
    #[default]
    Full,
    Truncated,
    Off,
}

impl AddressPolicy {
    pub fn parse(value: &str) -> Self {
        match value {
            "full" => Self::Full,
            "truncated" => Self::Truncated,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Truncated => "truncated",
            Self::Off => "off",
        }
    }
}
