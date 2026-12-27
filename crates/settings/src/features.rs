//! The feature switches: each feature people use that the site, a server or a channel can turn
//! off, with its texts, the levels that can turn it off and its P2P parts. `state` is the one rule
//! that says whether a feature is on in a place; the server uses it natively and the client
//! through `crates/wasm`.

use crate::Switch as SiteSwitch;
use crate::items as st;

/// How a sentence names the feature: "Threads are", "Forwarding is".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Subject {
    One(&'static str),
    Many(&'static str),
}

/// Storage of a place's own that is read as the feature's level there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// A server's profiles mode: `off` turns server profiles off.
    ProfilesModeOff,
    /// Whether the server shows its member list to ordinary members.
    MemberListVisible,
    /// A server's opt-in to guest messages.
    GuestChatOptIn,
    /// A server's opt-in to guests in voice.
    GuestVoiceOptIn,
}

impl Link {
    /// The level's choice when the storage says nothing.
    pub const fn default_on(self) -> bool {
        match self {
            Link::ProfilesModeOff | Link::MemberListVisible => true,
            Link::GuestChatOptIn | Link::GuestVoiceOptIn => false,
        }
    }
}

/// Whether servers or channels can turn the feature off, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    No,
    /// Choices stored per place; a place without one has `default_on`.
    Rows {
        default_on: bool,
    },
    /// The place's own storage.
    Linked(Link),
}

impl Level {
    pub const fn exists(self) -> bool {
        !matches!(self, Level::No)
    }

    const fn default_on(self) -> bool {
        match self {
            Level::No => true,
            Level::Rows { default_on } => default_on,
            Level::Linked(link) => link.default_on(),
        }
    }
}

/// Whether the site level also applies in direct messages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dms {
    Site,
    No,
}

/// Where the feature sits on the server and channel pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaceGroup {
    Messages,
    FilesAndMedia,
    Voice,
    Members,
    Channels,
}

impl PlaceGroup {
    pub const ALL: [PlaceGroup; 5] = [
        PlaceGroup::Messages,
        PlaceGroup::FilesAndMedia,
        PlaceGroup::Voice,
        PlaceGroup::Members,
        PlaceGroup::Channels,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            PlaceGroup::Messages => "Messages",
            PlaceGroup::FilesAndMedia => "Files and media",
            PlaceGroup::Voice => "Voice",
            PlaceGroup::Members => "Members",
            PlaceGroup::Channels => "Channels",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            PlaceGroup::Messages => "messages",
            PlaceGroup::FilesAndMedia => "files",
            PlaceGroup::Voice => "voice",
            PlaceGroup::Members => "members",
            PlaceGroup::Channels => "channels",
        }
    }
}

/// A part of a P2P event that a display decision reads per feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Thread,
    Reply,
    Forward,
    ReactOn,
    PinOn,
    Files,
    Poll,
    Embeds,
    EditBody,
    Everyone,
}

impl Part {
    pub const fn key(self) -> &'static str {
        match self {
            Part::Thread => "thread",
            Part::Reply => "reply",
            Part::Forward => "fwd",
            Part::ReactOn => "react_on",
            Part::PinOn => "pin_on",
            Part::Files => "att",
            Part::Poll => "poll",
            Part::Embeds => "emb",
            Part::EditBody => "edit_body",
            Part::Everyone => "everyone",
        }
    }
}

/// What the feature means in P2P rooms and conversations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P2p {
    /// Not a P2P feature.
    No,
    /// The device's own app follows it; others' content carries nothing to decide.
    OwnApp,
    /// Parts of others' events hidden or not read while it is off.
    Parts(&'static [Part]),
    /// The feature is not built for P2P yet.
    NotBuilt,
}

pub struct FeatureSwitch {
    /// The wire name: settings key, server and channel rows, P2P registers, a refusal's
    /// `control`.
    pub key: &'static str,
    pub label: &'static str,
    pub subject: Subject,
    /// What it is.
    pub line: &'static str,
    /// What off means, shown while it is off.
    pub off_line: Option<&'static str>,
    /// The site switch; none for a feature whose site level is other switches.
    pub site: Option<&'static SiteSwitch>,
    pub server: Level,
    pub channel: Level,
    pub parent: Option<&'static FeatureSwitch>,
    pub dms: Dms,
    /// A text-only channel turns it off.
    pub text_only: bool,
    /// The site admin page's group.
    pub site_group: &'static str,
    /// The server and channel pages' group, for a feature with a level there.
    pub place_group: Option<PlaceGroup>,
    pub keywords: &'static [&'static str],
    pub p2p: P2p,
    /// How a client reads an instance that sends no value for it: on for features that existed
    /// before their switch.
    pub before: bool,
    /// The device's own site switch also governs its own use of the feature in P2P rooms and
    /// conversations (its entry points and its own sends); others' content never follows it.
    pub p2p_site: bool,
}

impl FeatureSwitch {
    /// Its place in `ALL`, the index of its byte in packed levels and states.
    pub fn ordinal(&self) -> usize {
        ALL.iter()
            .position(|f| f.key == self.key)
            .expect("a registered feature")
    }

    const fn site_default(&self) -> bool {
        match self.site {
            Some(s) => s.default(),
            None => true,
        }
    }
}

/// A feature's marker type. Only the registry makes them, one per item.
pub trait Switch: sealed::Sealed {
    const ITEM: &'static FeatureSwitch;
}

mod sealed {
    pub trait Sealed {}
}

const fn site(sw: &'static SiteSwitch, group: &'static str) -> FeatureSwitch {
    FeatureSwitch {
        key: sw.key(),
        label: "",
        subject: Subject::One(""),
        line: "",
        off_line: None,
        site: Some(sw),
        server: Level::No,
        channel: Level::No,
        parent: None,
        dms: Dms::No,
        text_only: false,
        site_group: group,
        place_group: None,
        keywords: &[],
        p2p: P2p::No,
        before: false,
        p2p_site: false,
    }
}

macro_rules! features {
    ($($marker:ident $name:ident = $item:expr;)*) => {
        $(
            pub static $name: FeatureSwitch = $item;
            pub enum $marker {}
            impl sealed::Sealed for $marker {}
            impl Switch for $marker {
                const ITEM: &'static FeatureSwitch = &$name;
            }
        )*

        /// Every feature switch.
        pub static ALL: &[&FeatureSwitch] = &[$(&$name),*];
    };
}

features! {
    PasswordLogin PASSWORD_LOGIN = FeatureSwitch {
        label: "Password sign-in",
        subject: Subject::One("Password sign-in"),
        line: "Lets people sign in and sign up with a password.",
        off_line: Some("Password sign-in is off unless a profile or account setting allows it."),
        keywords: &["login", "log in"],
        before: true,
        ..site(&st::AUTH_PASSWORD_LOGIN, "Accounts")
    };
    VanityLinks VANITY_LINKS = FeatureSwitch {
        label: "Custom invite links",
        subject: Subject::Many("Custom invite links"),
        line: "Server managers can give their server link a custom code.",
        ..site(&st::FEATURE_VANITY_LINKS, "Servers")
    };
    GuestsEnabled GUESTS = FeatureSwitch {
        label: "Guests",
        subject: Subject::Many("Guests"),
        line: "Lets people open servers without an account.",
        off_line: Some("Guests can't read anything. Their pages show sign-in."),
        before: true,
        ..site(&st::GUESTS_ENABLED, "Accounts")
    };
    GuestChat GUEST_CHAT = FeatureSwitch {
        label: "Guest text chat",
        subject: Subject::One("Guest text chat"),
        line: "Lets servers allow messages from guests.",
        off_line: Some("No server takes guest messages. Each keeps its choice for later."),
        parent: Some(&GUESTS),
        server: Level::Linked(Link::GuestChatOptIn),
        place_group: Some(PlaceGroup::Members),
        ..site(&st::GUEST_CHAT_ENABLED, "Accounts")
    };
    GuestVoice GUEST_VOICE = FeatureSwitch {
        label: "Guest voice",
        subject: Subject::One("Guest voice"),
        line: "Lets servers allow guests in voice channels.",
        off_line: Some(
            "No server takes guests in voice, and guests in calls leave. Each keeps its choice for later.",
        ),
        parent: Some(&GUESTS),
        server: Level::Linked(Link::GuestVoiceOptIn),
        place_group: Some(PlaceGroup::Voice),
        ..site(&st::GUEST_VOICE_ENABLED, "Accounts")
    };
    DisplayNames DISPLAY_NAMES = FeatureSwitch {
        label: "Display names",
        subject: Subject::Many("Display names"),
        line: "Lets people change their display name.",
        off_line: Some("Display names stay as they are."),
        ..site(&st::FEATURE_DISPLAY_NAMES, "Accounts")
    };
    Onboarding ONBOARDING = FeatureSwitch {
        label: "Onboarding",
        subject: Subject::One("Onboarding"),
        line: "Shows new accounts a short tour.",
        ..site(&st::FEATURE_ONBOARDING, "Accounts")
    };
    BackupPhrase BACKUP_PHRASE = FeatureSwitch {
        label: "Backup phrase",
        subject: Subject::Many("Backup phrases"),
        line: "Lets people set or reset a backup phrase.",
        off_line: Some("Existing phrases still work."),
        keywords: &["recovery"],
        ..site(&st::FEATURE_BACKUP_PHRASE, "Accounts")
    };
    TwoFactor TWO_FACTOR = FeatureSwitch {
        label: "Authenticator codes",
        subject: Subject::Many("Authenticator codes"),
        line: "Lets people set up authenticator codes.",
        off_line: Some("No new set-ups. Codes already on are still asked."),
        keywords: &["two-factor", "2fa", "totp", "mfa"],
        ..site(&st::FEATURE_TWO_FACTOR, "Accounts")
    };
    OAuthProvider OAUTH_PROVIDER = FeatureSwitch {
        label: "Sign in to other services",
        subject: Subject::One("Sign-in to other services"),
        line: "Let people connect applications to their account. Requires a public URL and the web client there.",
        off_line: Some("Existing applications stop working until you turn this back on."),
        keywords: &["oauth", "openid connect", "provider", "applications"],
        ..site(&st::FEATURE_OAUTH_PROVIDER, "Accounts")
    };
    ApplicationAdminScope APPLICATION_ADMIN_SCOPE = FeatureSwitch {
        label: "Site administration through applications",
        subject: Subject::One("Site administration through applications"),
        line: "Let approved applications ask site admins for permission to administer this site.",
        off_line: Some("Existing applications lose this permission."),
        keywords: &["oauth", "admin", "permissions"],
        parent:Some(&OAUTH_PROVIDER),
        ..site(&st::APP_ADMIN_SCOPE, "Accounts")
    };
    ApplicationEncryptedAccess APPLICATION_ENCRYPTED_ACCESS = FeatureSwitch {
        label: "Application access to encrypted chats",
        subject: Subject::One("Application access to encrypted chats"),
        line: "Let people choose which encrypted chats an application can read.",
        off_line: Some("Existing applications lose encrypted chat access."),
        keywords: &["oauth", "applications", "encrypted", "e2ee"],
        parent: Some(&OAUTH_PROVIDER),
        ..site(&st::APP_ENCRYPTED_ACCESS, "Accounts")
    };
    ApplicationMetadataDocuments APPLICATION_METADATA_DOCUMENTS = FeatureSwitch {
        label: "Application metadata documents",
        subject: Subject::One("Application metadata"),
        line: "Let people register an application from the description published on its website.",
        off_line: Some("Applications registered this way cannot sign people in."),
        keywords: &["oauth", "metadata", "registration"],
        parent: Some(&OAUTH_PROVIDER),
        ..site(&st::APP_METADATA_DOCUMENTS, "Accounts")
    };
    PersonalTokens PERSONAL_TOKENS = FeatureSwitch {
        label: "Personal tokens",
        subject: Subject::Many("Personal tokens"),
        line: "Let people make scoped tokens for scripts and other clients.",
        off_line: Some("Existing tokens stop working. People can still remove them."),
        keywords: &["api", "access token"],
        ..site(&st::FEATURE_PERSONAL_TOKENS, "Accounts")
    };
    PersonalTokensNeverExpire PERSONAL_TOKENS_NEVER_EXPIRE = FeatureSwitch {
        label: "Tokens without an expiry",
        subject: Subject::Many("Tokens without an expiry"),
        line: "Let people make personal tokens that never expire.",
        parent: Some(&PERSONAL_TOKENS),
        ..site(&st::PERSONAL_TOKENS_NEVER_EXPIRE, "Accounts")
    };
    PublicReading PUBLIC_READING = FeatureSwitch {
        label: "Public reading",
        subject: Subject::One("Public reading"),
        line: "Lets a server's owner let people who aren't members read it.",
        off_line: Some("Only members read servers."),
        before: true,
        ..site(&st::PUBLIC_READING, "Servers")
    };
    ServerSearch SERVER_SEARCH = FeatureSwitch {
        label: "Server search",
        subject: Subject::One("Server search"),
        line: "Lets people find servers by name.",
        off_line: Some(
            "Browsing and join suggestions are hidden. Servers stay reachable by name or invite.",
        ),
        keywords: &["discovery", "browse"],
        before: true,
        ..site(&st::SERVER_SEARCH, "Servers")
    };
    FriendRequests FRIEND_REQUESTS = FeatureSwitch {
        label: "Friend requests",
        subject: Subject::Many("Friend requests"),
        line: "Lets people send friend requests.",
        off_line: Some(
            "New requests are refused. Pending ones can still be answered, and friends stay.",
        ),
        before: true,
        ..site(&st::FEATURE_FRIEND_REQUESTS, "Messages and files")
    };
    AssetUploads ASSET_UPLOADS = FeatureSwitch {
        label: "File uploads",
        subject: Subject::Many("File uploads"),
        line: "Lets people upload files to this site.",
        off_line: Some("Files already uploaded stay."),
        keywords: &["attachments"],
        before: true,
        ..site(&st::FEATURE_FILE_UPLOADS, "Messages and files")
    };
    P2pAttachments P2P_ATTACHMENTS = FeatureSwitch {
        label: "P2P attachments",
        subject: Subject::Many("P2P attachments"),
        line: "Files stay in the sender's browser, with no size limit.",
        before: true,
        ..site(&st::P2P_ATTACHMENTS, "Messages and files")
    };
    Attachments ATTACHMENTS = FeatureSwitch {
        key: "attachments",
        label: "Files",
        subject: Subject::Many("Files"),
        line: "Attach files to messages.",
        off_line: Some("Nobody can attach files here. Files already posted stay until they expire."),
        site: None,
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        text_only: true,
        place_group: Some(PlaceGroup::FilesAndMedia),
        keywords: &["attachments", "uploads"],
        p2p: P2p::Parts(&[Part::Files]),
        before: true,
        ..site(&st::P2P_ATTACHMENTS, "Messages and files")
    };
    AssetPreviews ASSET_PREVIEWS = FeatureSwitch {
        label: "Link previews",
        subject: Subject::Many("Link previews"),
        line: "Shows a preview of links in messages.",
        off_line: Some("No previews are made for new messages. Existing ones stay."),
        keywords: &["embeds"],
        before: true,
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        text_only: true,
        place_group: Some(PlaceGroup::FilesAndMedia),
        p2p: P2p::NotBuilt,
        ..site(&st::FEATURE_LINK_PREVIEWS, "Messages and files")
    };
    OutgoingWebhooks OUTGOING_WEBHOOKS = FeatureSwitch {
        label: "Outgoing webhooks",
        subject: Subject::Many("Outgoing webhooks"),
        line: "Lets server managers send events to URLs they choose.",
        ..site(&st::OUTGOING_WEBHOOKS, "Messages and files")
    };
    IncomingWebhooks INCOMING_WEBHOOKS = FeatureSwitch {
        label: "Incoming webhooks",
        subject: Subject::Many("Incoming webhooks"),
        line: "Lets server managers post messages from other services.",
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Channels),
        p2p: P2p::NotBuilt,
        off_line: Some("None can be created and none post. Existing ones are kept."),
        before: true,
        ..site(&st::FEATURE_INCOMING_WEBHOOKS, "Messages and files")
    };
    Calls CALLS = FeatureSwitch {
        label: "Calls",
        subject: Subject::Many("Calls"),
        line: "Voice channels and calls through this site.",
        off_line: Some(
            "Running calls end and nobody can start one. Voice channels stay. P2P calls follow Peer-to-peer.",
        ),
        keywords: &["voice"],
        before: true,
        server: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Voice),
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_CALLS, "Calls")
    };
    Sfu SFU = FeatureSwitch {
        label: "Media server",
        subject: Subject::One("The media server"),
        line: "Sends calls through the media server when it runs.",
        keywords: &["sfu"],
        ..site(&st::FEATURE_SFU, "Calls")
    };
    P2pFeature P2P = FeatureSwitch {
        label: "Peer-to-peer",
        subject: Subject::One("Peer-to-peer"),
        line: "Shows P2P servers and conversations in the app.",
        off_line: Some("The app hides P2P. Data stays on devices."),
        before: true,
        ..site(&st::FEATURE_P2P, "P2P")
    };
    P2pListings P2P_LISTINGS = FeatureSwitch {
        label: "P2P servers in search",
        subject: Subject::Many("P2P servers in search"),
        line: "Lets members list P2P servers in server search. Their names and descriptions are not checked or filtered here.",
        keywords: &["listing", "discovery"],
        ..site(&st::FEATURE_P2P_LISTINGS, "P2P")
    };
    P2pBackup P2P_BACKUP = FeatureSwitch {
        label: "P2P backups",
        subject: Subject::Many("P2P backups"),
        line: "Lets people store P2P backups here.",
        off_line: Some("No new backups. Restores always work."),
        ..site(&st::FEATURE_P2P_BACKUP, "P2P")
    };
    ServerReports SERVER_REPORTS = FeatureSwitch {
        label: "Server reports",
        subject: Subject::Many("Server reports"),
        line: "Lets people report to a server's moderators.",
        ..site(&st::FEATURE_SERVER_REPORTS, "Safety")
    };
    InstanceReports INSTANCE_REPORTS = FeatureSwitch {
        label: "Instance reports",
        subject: Subject::Many("Instance reports"),
        line: "Lets people report to this site.",
        ..site(&st::FEATURE_INSTANCE_REPORTS, "Safety")
    };
    Widgets WIDGETS = FeatureSwitch {
        label: "Widgets",
        subject: Subject::Many("Widgets"),
        line: "Lets servers embed their chat on other sites.",
        ..site(&st::WIDGETS, "Widgets")
    };
    WidgetChat WIDGET_CHAT = FeatureSwitch {
        label: "Widget chat",
        subject: Subject::One("Widget chat"),
        line: "Lets widget visitors send messages and quick join.",
        ..site(&st::FEATURE_WIDGET_CHAT, "Widgets")
    };
    WidgetReadLinks WIDGET_READ_LINKS = FeatureSwitch {
        label: "Widget read links",
        subject: Subject::Many("Widget read links"),
        line: "Lets read-only widget links work.",
        ..site(&st::FEATURE_WIDGET_READ_LINKS, "Widgets")
    };
    WidgetBridge WIDGET_BRIDGE = FeatureSwitch {
        label: "Widget bridge",
        subject: Subject::One("The widget bridge"),
        line: "Serves widgets for P2P servers through a bridge.",
        ..site(&st::WIDGET_BRIDGE, "Widgets")
    };
    E2ee E2EE = FeatureSwitch {
        label: "Encryption",
        subject: Subject::One("Encryption"),
        line: "Lets servers and DMs turn on end-to-end encryption.",
        keywords: &["e2ee"],
        ..site(&st::E2EE, "Encryption")
    };
    E2eeCompliance E2EE_COMPLIANCE = FeatureSwitch {
        label: "Encryption archive",
        subject: Subject::One("The encryption archive"),
        line: "Adds a compliance archive to new encrypted spaces.",
        ..site(&st::E2EE_COMPLIANCE, "Encryption")
    };
    ClientOtherInstances CLIENT_OTHER_INSTANCES = FeatureSwitch {
        label: "Other instances in this site's app",
        subject: Subject::Many("Other instances in this site's app"),
        line: "Lets people add other instances in this site's web app. Other apps ignore it.",
        before: true,
        ..site(&st::FEATURE_CLIENT_OTHER_INSTANCES, "This site's app")
    };
    ServerProfiles SERVER_PROFILES = FeatureSwitch {
        label: "Server profiles",
        subject: Subject::Many("Server profiles"),
        line: "Lets members set a name, avatar, banner and description per server.",
        off_line: Some("No server profiles show. Stored ones are kept."),
        server: Level::Linked(Link::ProfilesModeOff),
        place_group: Some(PlaceGroup::Members),
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_SERVER_PROFILES, "Servers")
    };
    Docs DOCS = FeatureSwitch {
        label: "Documentation",
        subject: Subject::One("The documentation"),
        line: "Serves the documentation at /docs.",
        ..site(&st::FEATURE_DOCS, "This site's app")
    };
    Bulk BULK = FeatureSwitch {
        label: "Offline downloads",
        subject: Subject::Many("Offline downloads"),
        line: "Lets people download message history for offline use.",
        off_line: Some("Existing downloads stay on each device. People cannot download or refresh history here."),
        server: Level::Rows { default_on: true },
        dms: Dms::Site,
        place_group: Some(PlaceGroup::Messages),
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_BULK, "Messages and files")
    };
    ScheduledMessages SCHEDULED_MESSAGES = FeatureSwitch {
        label: "Scheduled messages",
        subject: Subject::Many("Scheduled messages"),
        line: "Lets people schedule messages that this site sends for them later. Turning it off stops new ones; scheduled ones still send.",
        server: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Messages),
        p2p: P2p::OwnApp,
        off_line: Some("Nobody can schedule new messages here. Waiting messages still send."),
        ..site(&st::FEATURE_SCHEDULED_MESSAGES, "Messages and files")
    };
    InteractiveDocs INTERACTIVE_DOCS = FeatureSwitch {
        label: "Interactive docs",
        subject: Subject::Many("Interactive docs"),
        line: "Lets the docs run requests as the accounts people hold on this site.",
        before: true,
        ..site(&st::FEATURE_INTERACTIVE_DOCS, "This site's app")
    };
    MemberLists MEMBER_LISTS = FeatureSwitch {
        label: "Member lists",
        subject: Subject::Many("Member lists"),
        line: "Allow users to view server member lists. Turning this off hides member lists across all servers.",
        before: true,
        server: Level::Linked(Link::MemberListVisible),
        place_group: Some(PlaceGroup::Members),
        off_line: Some("Only moderators can see the member list."),
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_MEMBER_LISTS, "Servers")
    };
    ProfilePictures PROFILE_PICTURES = FeatureSwitch {
        label: "Profile pictures",
        subject: Subject::Many("Profile pictures"),
        line: "Lets people upload a profile picture. Turning it off stops uploads and shows the built-in avatars.",
        ..site(&st::FEATURE_PROFILE_PICTURES, "Accounts")
    };
    AnimatedProfilePictures ANIMATED_PROFILE_PICTURES = FeatureSwitch {
        label: "Animated pictures",
        subject: Subject::Many("Animated pictures"),
        line: "Keeps the animation of an animated upload. Turning it off keeps and shows only the first frame.",
        parent: Some(&PROFILE_PICTURES),
        ..site(&st::FEATURE_ANIMATED_PROFILE_PICTURES, "Accounts")
    };
    Gifs GIFS = FeatureSwitch {
        label: "GIF picker",
        subject: Subject::One("The GIF picker"),
        line: "Lets people search for GIFs to send. Needs GIF_API_KEY; searches and files go through this server.",
        keywords: &["gif", "giphy", "klipy"],
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        text_only: true,
        place_group: Some(PlaceGroup::FilesAndMedia),
        p2p: P2p::OwnApp,
        p2p_site: true,
        off_line: Some("The picker is hidden here. New GIF links stay as links."),
        ..site(&st::FEATURE_GIFS, "Messages and files")
    };
    CustomEmbeds CUSTOM_EMBEDS = FeatureSwitch {
        label: "Custom embeds",
        subject: Subject::Many("Custom embeds"),
        line: "Attach cards with text and links to messages.",
        off_line: Some("Members and webhooks cannot post new cards. Existing cards stay."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        text_only: true,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["cards", "webhooks"],
        p2p: P2p::Parts(&[Part::Embeds]),
        p2p_site: true,
        ..site(&st::FEATURE_CUSTOM_EMBEDS, "Messages and files")
    };
    Threads THREADS = FeatureSwitch {
        label: "Threads",
        subject: Subject::Many("Threads"),
        line: "Start discussions alongside a message.",
        off_line: Some("Existing threads can be read. Nobody can start one or add replies."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["discussion", "replies"],
        p2p: P2p::Parts(&[Part::Thread]),
        p2p_site: true,
        ..site(&st::FEATURE_THREADS, "Messages and files")
    };
    DmThreads DM_THREADS = FeatureSwitch {
        label: "Threads in DMs",
        subject: Subject::Many("Threads in DMs"),
        line: "Start threads and add replies in direct messages.",
        off_line: Some("Existing threads in direct messages can be read."),
        parent: Some(&THREADS),
        dms: Dms::Site,
        before: true,
        keywords: &["discussion", "replies"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_DM_THREADS, "Messages and files")
    };
    Replies REPLIES = FeatureSwitch {
        label: "Replies",
        subject: Subject::Many("Replies"),
        line: "Quote another message when replying.",
        off_line: Some("Existing quotes stay visible. New messages cannot quote another message."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["quotes"],
        p2p: P2p::Parts(&[Part::Reply]),
        p2p_site: true,
        ..site(&st::FEATURE_REPLIES, "Messages and files")
    };
    Forwarding FORWARDING = FeatureSwitch {
        label: "Forwarding",
        subject: Subject::One("Forwarding"),
        line: "Copy messages to another channel or direct message.",
        off_line: Some("Existing copies stay visible. Messages cannot be forwarded from or into this place."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["copies"],
        p2p: P2p::Parts(&[Part::Forward]),
        p2p_site: true,
        ..site(&st::FEATURE_FORWARDING, "Messages and files")
    };
    Reactions REACTIONS = FeatureSwitch {
        label: "Reactions",
        subject: Subject::Many("Reactions"),
        line: "Add emoji reactions to messages.",
        off_line: Some("Existing reactions stay visible. People can remove their own reactions."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["emoji"],
        p2p: P2p::Parts(&[Part::ReactOn]),
        p2p_site: true,
        ..site(&st::FEATURE_REACTIONS, "Messages and files")
    };
    Pins PINS = FeatureSwitch {
        label: "Pins",
        subject: Subject::Many("Pins"),
        line: "Pin messages to a channel or direct message.",
        off_line: Some("Existing pins stay in the pinned list. People with permission can still unpin them."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["pinned messages"],
        p2p: P2p::Parts(&[Part::PinOn]),
        p2p_site: true,
        ..site(&st::FEATURE_PINS, "Messages and files")
    };
    Polls POLLS = FeatureSwitch {
        label: "Polls",
        subject: Subject::Many("Polls"),
        line: "Create polls and vote in them.",
        off_line: Some("Existing results stay visible. People can close an open poll."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        text_only: true,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["votes", "surveys"],
        p2p: P2p::Parts(&[Part::Poll]),
        p2p_site: true,
        ..site(&st::FEATURE_POLLS, "Messages and files")
    };
    MentionEveryone MENTION_EVERYONE = FeatureSwitch {
        label: "Mentions of everyone and here",
        subject: Subject::Many("Mentions of everyone and here"),
        line: "Notify a channel with @everyone or @here.",
        off_line: Some("Messages keep the text without notifying the channel. Individual and role mentions still work."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["mentions", "pings", "everyone", "here"],
        p2p: P2p::Parts(&[Part::Everyone]),
        p2p_site: true,
        ..site(&st::FEATURE_MENTION_EVERYONE, "Messages and files")
    };
    Edits EDITS = FeatureSwitch {
        label: "Message edits",
        subject: Subject::Many("Message edits"),
        line: "Edit the text of a sent message.",
        off_line: Some("Existing edits stay visible. Image descriptions can be changed."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["editing", "corrections"],
        p2p: P2p::Parts(&[Part::EditBody]),
        p2p_site: true,
        ..site(&st::FEATURE_EDITS, "Messages and files")
    };
    Typing TYPING = FeatureSwitch {
        label: "Typing indicators",
        subject: Subject::Many("Typing indicators"),
        line: "Shows who is typing.",
        off_line: Some("Nobody sees who is typing."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["typing", "indicators"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_TYPING, "Messages and files")
    };
    Video VIDEO = FeatureSwitch {
        label: "Video",
        subject: Subject::One("Video"),
        line: "Share your camera in calls and voice channels.",
        off_line: Some("Cameras turn off. Everyone can still use voice."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Voice),
        keywords: &["camera", "video"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_VIDEO, "Calls")
    };
    ScreenShare SCREEN_SHARE = FeatureSwitch {
        label: "Screen share",
        subject: Subject::One("Screen share"),
        line: "Share your screen and its audio in calls and voice channels.",
        off_line: Some("Running screen shares stop. Everyone can still use voice."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Voice),
        keywords: &["screen", "share", "presentation"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_SCREEN_SHARE, "Calls")
    };
    MessageSearch MESSAGE_SEARCH = FeatureSwitch {
        label: "Message search",
        subject: Subject::One("Message search"),
        line: "Find messages by text, author, channel or date.",
        off_line: Some("Messages can still be read by scrolling."),
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["search", "find", "history"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_MESSAGE_SEARCH, "Messages and files")
    };
    Push PUSH = FeatureSwitch {
        label: "Push notifications",
        subject: Subject::Many("Push notifications"),
        line: "Lets people enable notifications on their devices.",
        off_line: Some("Your site turned push notifications off."),
        ..site(&st::FEATURE_PUSH, "Messages and files")
    };
    Following FOLLOWING = FeatureSwitch {
        label: "Channel following",
        subject: Subject::Many("Channel follows"),
        line: "Announcement channels and follows between servers.",
        off_line: Some("No new follows. Existing follows pause and resume when it is on again."),
        keywords: &["announcement", "publish"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_FOLLOWING, "Servers")
    };
    ServerOnboarding SERVER_ONBOARDING = FeatureSwitch {
        label: "Server onboarding",
        subject: Subject::One("Server onboarding"),
        line: "Lets servers ask people who join to agree to rules, answer questions or wait for a moderator.",
        off_line: Some("Every setup is kept. Waiting members are let in until it is on again. Members a moderator holds stay held."),
        keywords: &["rules", "questions", "waiting room", "welcome", "join"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_SERVER_ONBOARDING, "Servers")
    };
    Automations AUTOMATIONS = FeatureSwitch {
        label: "Automations",
        subject: Subject::Many("Automations"),
        line: "Lets servers set up rules that welcome, moderate, give roles and post for them.",
        off_line: Some("Every automation is kept and none starts. Roles, locks and bans set for a time still end."),
        keywords: &["bots", "auto moderation", "role panels", "tickets", "commands"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_AUTOMATIONS, "Servers")
    };
    WorkspaceApps WORKSPACE_APPS = FeatureSwitch {
        label: "Workspace apps",
        subject: Subject::Many("Workspace apps"),
        line: "Server managers can install shared apps. Members can use the apps and edit records.",
        off_line: Some("Apps and their records are kept. Nobody can open or change them."),
        keywords: &["forms", "boards", "sheets", "documents"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_WORKSPACE_APPS, "Servers")
    };
    AppLinks APP_LINKS = FeatureSwitch {
        label: "App links",
        subject: Subject::Many("App links"),
        line: "Owners may approve links that copy selected fields between installed apps here or on allowed instances.",
        off_line: Some("Links are kept. New transfers stop."),
        keywords: &["workspace", "sharing", "collections"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_APP_LINKS, "Servers")
    };
    AppsRemote APPS_REMOTE = FeatureSwitch {
        label: "Remote app members",
        subject: Subject::Many("Remote app members"),
        line: "Server owners can grant named accounts on allowed instances access to a specific app.",
        off_line: Some("Remote app access and renewals are disabled."),
        keywords: &["workspace", "federation", "members"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_APPS_REMOTE, "Servers")
    };
    RoomEvents ROOM_EVENTS = FeatureSwitch {
        label: "Room events",
        subject: Subject::Many("Room events"),
        line: "Moderators can schedule stages and members can ask for a reminder.",
        off_line: Some("Scheduled events are hidden. People keep their reminder choices."),
        keywords: &["stages", "schedule", "notify me"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_ROOM_EVENTS, "Servers")
    };
    Reminders REMINDERS = FeatureSwitch {
        label: "Reminders",
        subject: Subject::Many("Reminders"),
        line: "Lets people ask this site to remind them of a message or a note later.",
        off_line: Some("Nobody can set new reminders. Waiting ones still arrive."),
        keywords: &["remind me"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_REMINDERS, "Messages and files")
    };
    FunEffects FUN_EFFECTS = FeatureSwitch {
        label: "Fun effects",
        subject: Subject::Many("Fun effects"),
        line: "Seasonal rain, confetti and easter eggs in the app.",
        off_line: Some("Nothing plays. People keep their own choices for later."),
        server: Level::Rows { default_on: true },
        dms: Dms::Site,
        before: true,
        place_group: Some(PlaceGroup::Messages),
        keywords: &["confetti", "seasons", "holidays", "easter eggs", "animations"],
        p2p: P2p::OwnApp,
        p2p_site: true,
        ..site(&st::FEATURE_FUN_EFFECTS, "Messages and files")
    };
    DeviceMove DEVICE_MOVE = FeatureSwitch {
        label: "Move to another device",
        subject: Subject::Many("Moves to another device"),
        line: "Lets people move their accounts, settings and P2P identities to a new device through this site.",
        off_line: Some("New moves can't start here. Moving with a file still works."),
        keywords: &["transfer", "new phone", "qr"],
        p2p: P2p::OwnApp,
        ..site(&st::FEATURE_DEVICE_MOVE, "Accounts")
    };
    Pow POW = FeatureSwitch {
        label: "Proof of work",
        subject: Subject::One("Proof of work"),
        line: "Clients solve a short puzzle to get a token the API needs.",
        off_line: Some("No request needs a token."),
        keywords: &["pow", "puzzle", "trust", "bots", "abuse"],
        ..site(&st::FEATURE_POW, "Safety")
    };
    PowPages POW_PAGES = FeatureSwitch {
        label: "Page check",
        subject: Subject::One("The page check"),
        line: "Browsers solve the puzzle before the site's pages load.",
        keywords: &["pow", "puzzle", "crawlers", "interstitial"],
        parent: Some(&POW),
        ..site(&st::FEATURE_POW_PAGES, "Safety")
    };
    FollowOut FOLLOW_OUT = FeatureSwitch {
        key: "follow_out",
        label: "Others can follow our channels",
        subject: Subject::Many("Follows of this server's channels"),
        line: "Lets other servers follow this server's announcement channels.",
        off_line: Some("Follows of this server's channels pause."),
        site: None,
        server: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Channels),
        p2p: P2p::OwnApp,
        before: true,
        ..site(&st::FEATURE_FOLLOWING, "Servers")
    };
    FollowIn FOLLOW_IN = FeatureSwitch {
        key: "follow_in",
        label: "This server can follow channels",
        subject: Subject::Many("Followed channels"),
        line: "Lets announcements from other channels appear here.",
        off_line: Some("New announcements and edits from followed channels pause."),
        site: None,
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Channels),
        p2p: P2p::OwnApp,
        before: true,
        ..site(&st::FEATURE_FOLLOWING, "Servers")
    };
    AppearOffline APPEAR_OFFLINE = FeatureSwitch {
        key: "appear_offline",
        label: "Members can appear offline",
        subject: Subject::One("Appearing offline"),
        line: "Lets members hide that they are online here.",
        off_line: Some("Everyone connected shows as online here, whatever their own status setting."),
        site: None,
        server: Level::Rows { default_on: true },
        place_group: Some(PlaceGroup::Members),
        keywords: &["status", "presence", "online", "invisible"],
        p2p: P2p::OwnApp,
        before: true,
        ..site(&st::FEATURE_FRIEND_REQUESTS, "Servers")
    };
    Fed FED = FeatureSwitch {
        label: "Instance protocol",
        subject: Subject::One("The instance protocol"),
        line: "Lets this site send and receive calls from other instances, including letters.",
        off_line: Some("Calls stop in both directions. Queued items wait."),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED, "Other instances")
    };
    FedAllowlist FED_ALLOWLIST = FeatureSwitch {
        label: "Allow list only",
        subject: Subject::One("The allow list"),
        line: "Limits each service to the instances you allow for it.",
        off_line: Some("Blocked instances stay blocked."),
        parent: Some(&FED),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED_ALLOWLIST, "Other instances")
    };
    FedInvites FED_INVITES = FeatureSwitch {
        label: "Invite previews for other instances",
        subject: Subject::Many("Invite previews for other instances"),
        line: "Lets this site request and provide invite previews.",
        off_line: Some("People can still load previews directly from the other instance."),
        parent: Some(&FED),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED_INVITES, "Other instances")
    };
    FedProfiles FED_PROFILES = FeatureSwitch {
        label: "Profiles for other instances",
        subject: Subject::Many("Profiles for other instances"),
        line: "Lets this site request and share profiles according to each person's privacy settings.",
        parent: Some(&FED),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED_PROFILES, "Other instances")
    };
    FedReports FED_REPORTS = FeatureSwitch {
        label: "Reports from other instances",
        subject: Subject::Many("Reports from other instances"),
        line: "Accepts reports about accounts here from other instances.",
        off_line: Some("People here can still forward reports to other instances."),
        parent: Some(&FED),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED_REPORTS, "Other instances")
    };
    FedDirectory FED_DIRECTORY = FeatureSwitch {
        label: "Server search for other instances",
        subject: Subject::One("Server search for other instances"),
        line: "Lets people search for public servers on other instances and makes public servers here searchable there.",
        parent: Some(&FED),
        keywords: &["federation", "remote"],
        ..site(&st::FEATURE_FED_DIRECTORY, "Other instances")
    };
    ProfilePosts PROFILE_POSTS = FeatureSwitch {
        label: "Profile posts",
        subject: Subject::Many("Profile posts"),
        line: "Lets people write and read posts on profiles hosted here. Profile visibility and each post's audience still apply.",
        off_line: Some("Authors can still remove posts or withdraw permission to share them."),
        keywords: &["social", "publishing"],
        before: true,
        ..site(&st::FEATURE_PROFILE_POSTS, "Accounts")
    };
    GuestPosts GUEST_POSTS = FeatureSwitch {
        label: "Guest viewing of public posts",
        subject: Subject::One("Guest viewing of public posts"),
        line: "Guests can read public posts when the author allows guest viewing and the profile is visible to them. Guests cannot post or interact.",
        off_line: Some("Reading profile posts requires an account."),
        keywords: &["anonymous", "signed out", "profile"],
        parent: Some(&GUESTS),
        before: true,
        ..site(&st::FEATURE_GUEST_POSTS, "Accounts")
    };
    PublicPosts PUBLIC_POSTS = FeatureSwitch {
        label: "Public profile posts",
        subject: Subject::Many("Public profile posts"),
        line: "Lets authors choose a public audience for individual posts. Each profile's visibility still applies.",
        off_line: Some("Authors can still take posts out of public view."),
        keywords: &["visibility", "audience"],
        parent: Some(&PROFILE_POSTS),
        before: true,
        ..site(&st::FEATURE_PUBLIC_POSTS, "Accounts")
    };
    PostMedia POST_MEDIA = FeatureSwitch {
        label: "Media in profile posts",
        subject: Subject::One("Media in profile posts"),
        line: "Allows images, video and audio in posts. Readers need access to the post to open its media.",
        off_line: Some("Images, video and audio in profile posts are unavailable."),
        keywords: &["photos", "attachments", "video", "audio"],
        before: true,
        ..site(&st::FEATURE_POST_MEDIA, "Messages and files")
    };
    PostRss POST_RSS = FeatureSwitch {
        label: "RSS feeds for profile posts",
        subject: Subject::Many("RSS feeds for profile posts"),
        line: "Lets authors offer an RSS feed of public posts that guests can read.",
        off_line: Some("Feed readers can keep copies they have already downloaded."),
        keywords: &["syndication", "public"],
        parent: Some(&PROFILE_POSTS),
        before: true,
        ..site(&st::FEATURE_POST_RSS, "Accounts")
    };
    PostFollows POST_FOLLOWS = FeatureSwitch {
        label: "Following profiles",
        subject: Subject::One("Following profiles"),
        line: "Lets people follow profiles for new posts they can already read.",
        off_line: Some("People can still unfollow profiles."),
        keywords: &["following", "subscriptions"],
        parent: Some(&PROFILE_POSTS),
        before: true,
        ..site(&st::FEATURE_POST_FOLLOWS, "Accounts")
    };
    PostReplies POST_REPLIES = FeatureSwitch {
        label: "Replies to profile posts",
        subject: Subject::Many("Replies to profile posts"),
        line: "Lets people reply to profile posts they can read.",
        keywords: &["comments", "conversation"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_REPLIES, "Accounts")
    };
    PostBoosts POST_BOOSTS = FeatureSwitch {
        label: "Boosts of profile posts",
        subject: Subject::Many("Boosts of profile posts"),
        line: "Lets people reshare a post with readers who can see the original.",
        off_line: Some("People can still undo their boosts."),
        keywords: &["share", "repost"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_BOOSTS, "Accounts")
    };
    PostFavorites POST_FAVORITES = FeatureSwitch {
        label: "Favorites on profile posts",
        subject: Subject::Many("Favorites on profile posts"),
        line: "Lets people mark a profile post as a favorite.",
        off_line: Some("People can still remove favorites."),
        keywords: &["likes", "favourites", "stars"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_FAVORITES, "Accounts")
    };
    SocialFeed SOCIAL_FEED = FeatureSwitch {
        label: "Profile post feeds",
        subject: Subject::Many("Profile post feeds"),
        line: "Shows posts from multiple profiles in one timeline. Readers see only posts they can open.",
        off_line: Some("People can still read posts on individual profiles when allowed."),
        keywords: &["home", "following", "timeline", "social"],
        before: true,
        ..site(&st::FEATURE_SOCIAL_FEED, "Accounts")
    };
    SocialRanking SOCIAL_RANKING = FeatureSwitch {
        label: "Personalized feed order",
        subject: Subject::One("Personalized feed order"),
        line: "Lets readers choose a personalized order for posts in their feeds.",
        off_line: Some("Feeds show the newest posts first."),
        keywords: &["ranking", "chronological", "timeline"],
        parent: Some(&SOCIAL_FEED),
        ..site(&st::FEATURE_SOCIAL_RANKING, "Accounts")
    };
    Recommendations RECOMMENDATIONS = FeatureSwitch {
        label: "Post recommendations",
        subject: Subject::Many("Post recommendations"),
        line: "Lets readers receive suggested public posts. Authors must opt in and choose each post for recommendations.",
        keywords: &["suggestions", "discovery", "for you"],
        parent: Some(&SOCIAL_FEED),
        ..site(&st::FEATURE_RECOMMENDATIONS, "Accounts")
    };
    Activitypub ACTIVITYPUB = FeatureSwitch {
        label: "ActivityPub",
        subject: Subject::One("ActivityPub"),
        line: "Lets people opt in separately to receiving remote posts and sharing public posts with other sites. Authors must also choose each post to share.",
        off_line: Some("Other sites may keep copies of posts they already received."),
        keywords: &["federation", "fediverse", "Mastodon", "remote posts"],
        ..site(&st::FEATURE_ACTIVITYPUB, "Other instances")
    };
    PostVideo POST_VIDEO = FeatureSwitch {
        label: "Video in profile posts",
        subject: Subject::One("Video in profile posts"),
        line: "Lets people attach and play videos in profile posts, including available captions.",
        keywords: &["clips", "captions"],
        parent: Some(&POST_MEDIA),
        ..site(&st::FEATURE_POST_VIDEO, "Messages and files")
    };
    PostAudio POST_AUDIO = FeatureSwitch {
        label: "Audio in profile posts",
        subject: Subject::One("Audio in profile posts"),
        line: "Lets people attach and play audio in profile posts.",
        keywords: &["sound", "recordings"],
        parent: Some(&POST_MEDIA),
        ..site(&st::FEATURE_POST_AUDIO, "Messages and files")
    };
    PostTags POST_TAGS = FeatureSwitch {
        label: "Hashtags in profile posts",
        subject: Subject::Many("Hashtags in profile posts"),
        line: "Lets people use hashtags to group profile posts by topic.",
        keywords: &["topics", "tags"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_TAGS, "Accounts")
    };
    PostSearch POST_SEARCH = FeatureSwitch {
        label: "Profile post search",
        subject: Subject::One("Profile post search"),
        line: "Lets people search posts they can read. Finding topics also requires hashtags.",
        keywords: &["find", "topics", "discovery"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_SEARCH, "Accounts")
    };
    PostPolls POST_POLLS = FeatureSwitch {
        label: "Polls in profile posts",
        subject: Subject::Many("Polls in profile posts"),
        line: "Lets people add polls to profile posts and vote in polls they can access.",
        keywords: &["voting"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_POLLS, "Accounts")
    };
    PostNotices POST_NOTICES = FeatureSwitch {
        label: "Profile post notifications",
        subject: Subject::Many("Profile post notifications"),
        line: "Lets people receive notifications about activity on profile posts.",
        keywords: &["alerts", "mentions", "notices"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_NOTICES, "Accounts")
    };
    PostBookmarks POST_BOOKMARKS = FeatureSwitch {
        label: "Private post bookmarks",
        subject: Subject::Many("Private post bookmarks"),
        line: "Lets people bookmark posts privately. Opening a bookmark still requires access to the post.",
        off_line: Some("People can still remove bookmarks."),
        keywords: &["saved", "read later"],
        parent: Some(&PROFILE_POSTS),
        ..site(&st::FEATURE_POST_BOOKMARKS, "Accounts")
    };
}

/// The refusal's text while `f` is off at `at`: "Threads are turned off in this server".
pub fn off_text(f: &FeatureSwitch, at: OffAt) -> String {
    let (noun, verb) = match f.subject {
        Subject::One(noun) => (noun, "is"),
        Subject::Many(noun) => (noun, "are"),
    };
    let place = match at {
        OffAt::Site => "on this site",
        OffAt::Server => "in this server",
        OffAt::Channel => "in this channel",
    };
    format!("{noun} {verb} turned off {place}")
}

/// The feature with this key.
pub fn by_key(key: &str) -> Option<&'static FeatureSwitch> {
    ALL.iter().copied().find(|f| f.key == key)
}

/// A level's stored choice for one feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Unset,
    On,
    Off,
}

impl Choice {
    fn enabled(self, default_on: bool) -> bool {
        match self {
            Choice::Unset => default_on,
            Choice::On => true,
            Choice::Off => false,
        }
    }

    pub const fn of(on: bool) -> Choice {
        match on {
            true => Choice::On,
            false => Choice::Off,
        }
    }

    /// Packed: 1 on, 2 off, anything else unset.
    pub const fn from_byte(b: u8) -> Choice {
        match b {
            1 => Choice::On,
            2 => Choice::Off,
            _ => Choice::Unset,
        }
    }

    pub const fn byte(self) -> u8 {
        match self {
            Choice::Unset => 0,
            Choice::On => 1,
            Choice::Off => 2,
        }
    }
}

/// A place's choices, by ordinal in `ALL`; a missing ordinal is unset.
#[derive(Clone, Copy, Debug)]
pub struct Levels<'a> {
    pub site: &'a [Choice],
    /// None outside a server (DMs, site pages).
    pub server: Option<&'a [Choice]>,
    /// None outside a channel.
    pub channel: Option<&'a [Choice]>,
    pub text_only: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OffAt {
    Site,
    Server,
    Channel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    Switch,
    Parent(&'static FeatureSwitch),
    TextOnly,
}

impl PartialEq for FeatureSwitch {
    fn eq(&self, other: &FeatureSwitch) -> bool {
        self.key == other.key
    }
}

impl Eq for FeatureSwitch {}

impl std::fmt::Debug for FeatureSwitch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    On,
    Off { at: OffAt, why: Why },
}

impl State {
    pub const fn is_on(self) -> bool {
        matches!(self, State::On)
    }

    /// Packed: 0 on; else the level in bits 0-1 (1 site, 2 server, 3 channel) and the reason in
    /// bits 2-3 (0 its own switch, 1 its parent, 2 a text-only channel).
    pub const fn byte(self) -> u8 {
        match self {
            State::On => 0,
            State::Off { at, why } => {
                let at = match at {
                    OffAt::Site => 1,
                    OffAt::Server => 2,
                    OffAt::Channel => 3,
                };
                let why = match why {
                    Why::Switch => 0,
                    Why::Parent(_) => 1,
                    Why::TextOnly => 2,
                };
                at | (why << 2)
            }
        }
    }
}

fn choice_at(all: &[&FeatureSwitch], f: &FeatureSwitch, choices: &[Choice]) -> Choice {
    all.iter()
        .position(|g| g.key == f.key)
        .and_then(|i| choices.get(i).copied())
        .unwrap_or(Choice::Unset)
}

/// Whether `f` is off at one level, and why, ignoring the levels above.
fn off_at(
    f: &FeatureSwitch,
    at: OffAt,
    choice: &impl Fn(OffAt, &FeatureSwitch) -> Option<Choice>,
    text_only: bool,
) -> Option<Why> {
    let default_on = match at {
        OffAt::Site => f.site.map(|_| f.site_default()),
        OffAt::Server => f.server.exists().then(|| f.server.default_on()),
        OffAt::Channel => f.channel.exists().then(|| f.channel.default_on()),
    };
    if let Some(default_on) = default_on
        && let Some(value) = choice(at, f)
        && !value.enabled(default_on)
    {
        return Some(Why::Switch);
    }
    if let Some(parent) = f.parent
        && off_at(parent, at, choice, text_only).is_some()
    {
        return Some(Why::Parent(parent));
    }
    (at == OffAt::Channel && text_only && f.text_only).then_some(Why::TextOnly)
}

/// The first level that turns the feature off. The reader returns `None` for a level outside
/// this place and `Some(Choice::Unset)` for a level following its default.
pub fn state_for(
    f: &FeatureSwitch,
    choice: impl Fn(OffAt, &FeatureSwitch) -> Option<Choice>,
    text_only_channel: bool,
) -> State {
    for at in [OffAt::Site, OffAt::Server, OffAt::Channel] {
        if let Some(why) = off_at(f, at, &choice, text_only_channel) {
            return State::Off { at, why };
        }
    }
    State::On
}

/// The feature's state with choices indexed by their position in `all`.
pub fn state_in(all: &[&FeatureSwitch], f: &FeatureSwitch, l: &Levels) -> State {
    state_for(
        f,
        |at, feature| {
            let choices = match at {
                OffAt::Site => l.site,
                OffAt::Server => l.server?,
                OffAt::Channel => l.channel?,
            };
            Some(choice_at(all, feature, choices))
        },
        l.text_only && l.channel.is_some(),
    )
}

pub fn state(f: &FeatureSwitch, l: &Levels) -> State {
    state_in(ALL, f, l)
}

/// Every feature's state, by ordinal.
pub fn states(l: &Levels) -> Vec<State> {
    ALL.iter().map(|f| state(f, l)).collect()
}

/// `states` over packed bytes: one choice byte per feature for each level (`Choice::from_byte`),
/// `flags` bit 0 for a server, bit 1 for a channel, bit 2 for a text-only channel; one state
/// byte per feature out (`State::byte`).
pub fn packed_states(site: &[u8], server: &[u8], channel: &[u8], flags: u8) -> Vec<u8> {
    let read =
        |bytes: &[u8]| -> Vec<Choice> { bytes.iter().map(|b| Choice::from_byte(*b)).collect() };
    let (site, server, channel) = (read(site), read(server), read(channel));
    let levels = Levels {
        site: &site,
        server: (flags & 1 != 0).then_some(&server[..]),
        channel: (flags & 2 != 0).then_some(&channel[..]),
        text_only: flags & 4 != 0,
    };
    states(&levels).into_iter().map(State::byte).collect()
}

fn level_json(level: Level) -> serde_json::Value {
    use serde_json::json;
    match level {
        Level::No => json!("no"),
        Level::Rows { default_on } => json!({ "rows": default_on }),
        Level::Linked(link) => json!({ "linked": link_key(link) }),
    }
}

const fn link_key(link: Link) -> &'static str {
    match link {
        Link::ProfilesModeOff => "profiles_mode",
        Link::MemberListVisible => "hide_members",
        Link::GuestChatOptIn => "guest_chat_opt_in",
        Link::GuestVoiceOptIn => "guest_voice_opt_in",
    }
}

fn p2p_json(p2p: P2p) -> serde_json::Value {
    use serde_json::json;
    match p2p {
        P2p::No => json!("no"),
        P2p::OwnApp => json!("own_app"),
        P2p::NotBuilt => json!("not_built"),
        P2p::Parts(parts) => {
            json!({ "parts": parts.iter().map(|p| p.key()).collect::<Vec<_>>() })
        }
    }
}

/// The registry as data, for `assets/settings.json`.
pub fn json() -> serde_json::Value {
    use serde_json::json;
    let items: Vec<serde_json::Value> = ALL
        .iter()
        .map(|f| {
            let FeatureSwitch {
                key,
                label,
                subject,
                line,
                off_line,
                site,
                server,
                channel,
                parent,
                dms,
                text_only,
                site_group,
                place_group,
                keywords,
                p2p,
                before,
                p2p_site,
            } = **f;
            let mut row = json!({ "key": key, "label": label });
            row["subject"] = match subject {
                Subject::One(text) => json!({ "one": text }),
                Subject::Many(text) => json!({ "many": text }),
            };
            row["line"] = json!(line);
            if let Some(off) = off_line {
                row["off"] = json!(off);
            }
            if let Some(site) = site {
                row["site"] = json!(site.env());
            }
            row["server"] = level_json(server);
            row["channel"] = level_json(channel);
            if let Some(parent) = parent {
                row["parent"] = json!(parent.key);
            }
            row["dms"] = json!(matches!(dms, Dms::Site));
            row["text_only"] = json!(text_only);
            row["group"] = json!(site_group);
            if let Some(group) = place_group {
                row["place"] = json!(group.key());
            }
            row["keywords"] = json!(keywords);
            row["p2p"] = p2p_json(p2p);
            row["before"] = json!(before);
            row["p2p_site"] = json!(p2p_site);
            row
        })
        .collect();
    json!(items)
}

fn js(text: &str) -> String {
    serde_json::to_string(text).expect("json")
}

fn level_ts(level: Level) -> String {
    match level {
        Level::No => "null".to_string(),
        Level::Rows { default_on } => format!("{{ default: {default_on}, linked: null }}"),
        Level::Linked(link) => format!(
            "{{ default: {}, linked: {} }}",
            link.default_on(),
            js(link_key(link))
        ),
    }
}

/// `apps/web/app/lib/features/registry.gen.ts`: the feature switches as the client reads them.
pub fn registry_ts() -> String {
    let keys: Vec<String> = ALL.iter().map(|f| format!("  {},\n", js(f.key))).collect();
    let before: Vec<String> = ALL
        .iter()
        .map(|f| format!("  {}: {},\n", f.key, f.before))
        .collect();
    let groups: Vec<String> = PlaceGroup::ALL
        .iter()
        .map(|g| format!("  {{ key: {}, label: {} }},\n", js(g.key()), js(g.label())))
        .collect();
    let items: Vec<String> = ALL
        .iter()
        .map(|f| {
            let FeatureSwitch {
                key,
                label,
                subject,
                line,
                off_line,
                site,
                server,
                channel,
                parent,
                dms,
                text_only,
                site_group,
                place_group,
                keywords,
                p2p,
                before: _,
                p2p_site,
            } = **f;
            let (many, noun) = match subject {
                Subject::One(text) => (false, text),
                Subject::Many(text) => (true, text),
            };
            let opt = |v: Option<&str>| v.map_or("null".to_string(), js);
            let words: Vec<String> = keywords.iter().map(|k| js(k)).collect();
            let p2p = match p2p {
                P2p::No => js("no"),
                P2p::OwnApp => js("own_app"),
                P2p::NotBuilt => js("not_built"),
                P2p::Parts(parts) => {
                    let parts: Vec<String> = parts.iter().map(|p| js(p.key())).collect();
                    format!("[{}]", parts.join(", "))
                }
            };
            format!(
                "  {{\n    key: {},\n    label: {},\n    subject: {},\n    many: {many},\n    line: {},\n    off: {},\n    site: {},\n    server: {},\n    channel: {},\n    parent: {},\n    dms: {},\n    textOnly: {text_only},\n    group: {},\n    place: {},\n    keywords: [{}],\n    p2p: {p2p},\n    p2pSite: {p2p_site},\n  }},\n",
                js(key),
                js(label),
                js(noun),
                js(line),
                opt(off_line),
                opt(site.map(|s| s.env())),
                level_ts(server),
                level_ts(channel),
                opt(parent.map(|p| p.key)),
                matches!(dms, Dms::Site),
                js(site_group),
                opt(place_group.map(PlaceGroup::key)),
                words.join(", "),
            )
        })
        .collect();
    format!(
        "// Written by `UPDATE_FIXTURES=1 cargo test -p rchat-settings` from crates/settings: the\n\
         // feature switches, in the order the shared rules number them.\n\n\
         import type {{ FeatureItem }} from './item'\n\n\
         export const FEATURE_KEYS = [\n{}] as const\n\n\
         export type FeatureKey = (typeof FEATURE_KEYS)[number]\n\n\
         // How each reads on an instance that sends no value for it.\n\
         export const BEFORE_SWITCHES: Record<FeatureKey, boolean> = {{\n{}}}\n\n\
         export const PLACE_GROUPS = [\n{}] as const\n\n\
         export const FEATURES: readonly FeatureItem<FeatureKey>[] = [\n{}]\n",
        keys.concat(),
        before.concat(),
        groups.concat(),
        items.concat()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static SITE_ONLY: FeatureSwitch = FeatureSwitch {
        key: "site_only",
        ..site(&st::FEATURE_CALLS, "Calls")
    };
    static ROWS: FeatureSwitch = FeatureSwitch {
        key: "rows",
        site: None,
        server: Level::Rows { default_on: true },
        channel: Level::Rows { default_on: true },
        text_only: true,
        ..site(&st::FEATURE_CALLS, "Calls")
    };
    static CHILD: FeatureSwitch = FeatureSwitch {
        key: "child",
        site: None,
        server: Level::Rows { default_on: true },
        channel: Level::No,
        parent: Some(&ROWS),
        ..site(&st::FEATURE_CALLS, "Calls")
    };
    static SHUT: FeatureSwitch = FeatureSwitch {
        key: "shut",
        site: None,
        server: Level::Rows { default_on: false },
        channel: Level::Rows { default_on: true },
        ..site(&st::FEATURE_CALLS, "Calls")
    };
    static ALL_T: &[&FeatureSwitch] = &[&SITE_ONLY, &ROWS, &CHILD, &SHUT];

    use Choice::{Off as X, On as O, Unset as U};

    fn at(f: &FeatureSwitch, l: &Levels) -> State {
        state_in(ALL_T, f, l)
    }

    const fn off(at: OffAt, why: Why) -> State {
        State::Off { at, why }
    }

    #[test]
    fn the_first_level_that_turns_it_off_says_so() {
        let site = [U, U, U, U];
        let none = Levels {
            site: &site,
            server: None,
            channel: None,
            text_only: false,
        };
        assert_eq!(at(&SITE_ONLY, &none), State::On);
        assert_eq!(at(&ROWS, &none), State::On);
        assert_eq!(
            at(&SHUT, &none),
            State::On,
            "no server level outside a server"
        );
        let site_off = [X, X, U, U];
        let l = Levels {
            site: &site_off,
            ..none
        };
        assert_eq!(at(&SITE_ONLY, &l), off(OffAt::Site, Why::Switch));
        assert_eq!(at(&ROWS, &l), State::On, "a feature without a site switch");
        let server = [U, X, U, U];
        let l = Levels {
            server: Some(&server),
            ..none
        };
        assert_eq!(at(&ROWS, &l), off(OffAt::Server, Why::Switch));
        assert_eq!(at(&CHILD, &l), off(OffAt::Server, Why::Parent(&ROWS)));
        assert_eq!(
            at(&SHUT, &l),
            off(OffAt::Server, Why::Switch),
            "its default"
        );
        let server_on = [U, O, O, O];
        let channel = [U, X, U, U];
        let l = Levels {
            server: Some(&server_on),
            channel: Some(&channel),
            ..none
        };
        assert_eq!(at(&ROWS, &l), off(OffAt::Channel, Why::Switch));
        assert_eq!(
            at(&CHILD, &l),
            off(OffAt::Channel, Why::Parent(&ROWS)),
            "a parent off in the channel"
        );
        assert_eq!(at(&SHUT, &l), State::On);
    }

    #[test]
    fn a_text_only_channel_turns_off_what_it_takes_out() {
        let site = [U, U, U, U];
        let server = [U, U, U, U];
        let channel = [U, U, U, U];
        let l = Levels {
            site: &site,
            server: Some(&server),
            channel: Some(&channel),
            text_only: true,
        };
        assert_eq!(at(&ROWS, &l), off(OffAt::Channel, Why::TextOnly));
        assert_eq!(
            at(&SHUT, &l),
            off(OffAt::Server, Why::Switch),
            "its default"
        );
        let l = Levels { channel: None, ..l };
        assert_eq!(at(&ROWS, &l), State::On, "outside a channel");
    }

    #[test]
    fn a_lower_choice_waits_while_a_level_above_is_off() {
        let site = [U, U, U, U];
        let server = [U, X, U, U];
        let channel = [U, O, U, U];
        let l = Levels {
            site: &site,
            server: Some(&server),
            channel: Some(&channel),
            text_only: false,
        };
        assert_eq!(at(&ROWS, &l), off(OffAt::Server, Why::Switch));
        let server = [U, O, U, U];
        let l = Levels {
            server: Some(&server),
            ..l
        };
        assert_eq!(at(&ROWS, &l), State::On);
    }

    #[test]
    fn missing_and_extra_ordinals_read_as_unset() {
        let site = [];
        let server = [U, U, U, U, X, X, X];
        let l = Levels {
            site: &site,
            server: Some(&server),
            channel: None,
            text_only: false,
        };
        assert_eq!(at(&SITE_ONLY, &l), State::On);
        assert_eq!(at(&ROWS, &l), State::On);
    }

    #[test]
    fn packed_states_read_and_write_bytes() {
        assert_eq!(State::On.byte(), 0);
        assert_eq!(off(OffAt::Site, Why::Switch).byte(), 1);
        assert_eq!(off(OffAt::Server, Why::Parent(&ROWS)).byte(), 2 | 4);
        assert_eq!(off(OffAt::Channel, Why::TextOnly).byte(), 3 | 8);
        for b in [0u8, 1, 2, 3, 255] {
            let c = Choice::from_byte(b);
            assert_eq!(Choice::from_byte(c.byte()), c);
        }
        let n = ALL.len();
        let mut site = vec![0u8; n];
        site[CALLS.ordinal()] = 2;
        let out = packed_states(&site, &[], &[], 0);
        assert_eq!(out.len(), n);
        assert_eq!(out[CALLS.ordinal()], 1);
        assert_eq!(out[PASSWORD_LOGIN.ordinal()], 0);
    }
}
