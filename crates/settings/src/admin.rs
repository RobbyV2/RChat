//! The site admin page's rows: each live setting's label, line and how the page shows it.
//! Its kind, range and env name come from its item. `rows_ts` writes the web app's rows.

use crate::Setting;
use crate::features::{self, FeatureSwitch};
use crate::items::*;

/// A choice's option.
pub struct Opt {
    pub value: &'static str,
    pub label: &'static str,
    /// What choosing it means.
    pub line: Option<&'static str>,
}

/// How the page shows a row.
pub enum View {
    /// `off`: what off means, shown while it is off.
    Switch {
        off: Option<&'static str>,
    },
    /// `list`: a list with each option's line instead of chips; `note`: shown under the choices.
    Choice {
        options: &'static [Opt],
        list: bool,
        note: Option<&'static str>,
    },
    Number {
        unit: &'static str,
    },
    Targets,
    Names,
    /// A control another section edits.
    Link {
        to: &'static str,
        action: &'static str,
    },
    /// A control only the server config or its own editor sets.
    Info,
    Text {
        placeholder: Option<&'static str>,
    },
    Links,
    Suggestions,
}

/// Where a row sits.
pub enum Place {
    /// The Features section: its group, and the key of the row it sits under.
    Features {
        group: &'static str,
        under: Option<&'static str>,
    },
    Branding,
    /// The Proof of work section.
    ProofOfWork,
}

pub struct Row {
    pub setting: &'static Setting,
    pub place: Place,
    pub label: &'static str,
    pub line: &'static str,
    pub keywords: &'static [&'static str],
    pub view: View,
}

/// The Features section's groups, in order.
pub const GROUPS: &[&str] = &[
    "Accounts",
    "Servers",
    "Other instances",
    "Privacy",
    "Messages and files",
    "Calls",
    "P2P",
    "Safety",
    "Widgets",
    "Encryption",
    "This site's app",
];

const fn row(
    setting: &'static Setting,
    place: Place,
    label: &'static str,
    line: &'static str,
    keywords: &'static [&'static str],
    view: View,
) -> Row {
    Row {
        setting,
        place,
        label,
        line,
        keywords,
        view,
    }
}

/// A feature switch's row: its texts, group and parent come from its registry item.
const fn feature(f: &'static FeatureSwitch) -> Row {
    let setting = match f.site {
        Some(s) => &s.setting,
        None => panic!("a feature row needs a site switch"),
    };
    Row {
        setting,
        place: Place::Features {
            group: f.site_group,
            under: match f.parent {
                Some(p) => Some(p.key),
                None => None,
            },
        },
        label: f.label,
        line: f.line,
        keywords: f.keywords,
        view: View::Switch { off: f.off_line },
    }
}

const fn federation_choices() -> View {
    View::Choice {
        options: &[
            Opt {
                value: "off",
                label: "Off",
                line: None,
            },
            Opt {
                value: "listed",
                label: "Only listed instances",
                line: None,
            },
            Opt {
                value: "any",
                label: "Any instance",
                line: None,
            },
        ],
        list: false,
        note: None,
    }
}

const fn features(group: &'static str) -> Place {
    Place::Features { group, under: None }
}

const fn under(group: &'static str, key: &'static str) -> Place {
    Place::Features {
        group,
        under: Some(key),
    }
}

/// Every row, in the page's order.
pub const ROWS: &[Row] = &[
    row(
        &STORAGE_PLACEMENT.setting,
        features("Messages and files"),
        "Storage rules",
        "Choose file destinations by type. Use default or version 1 JSON up to 200000 characters.",
        &[],
        View::Link {
            to: "storage",
            action: "Open storage",
        },
    ),
    row(
        &FILECOIN.setting,
        features("Messages and files"),
        "Filecoin tiers",
        "Show Filecoin tier schedules for IPFS files, on or off.",
        &["warm", "cold"],
        View::Link {
            to: "storage",
            action: "Open storage",
        },
    ),
    row(
        &FILECOIN_MIN_MIB.setting,
        features("Messages and files"),
        "Filecoin minimum size",
        "Minimum file size for a warm copy in MiB, 0 to 1024.",
        &[],
        View::Link {
            to: "storage",
            action: "Open storage",
        },
    ),
    row(
        &FILECOIN_SPEND_CAP_MONTH.setting,
        features("Messages and files"),
        "Filecoin monthly cap",
        "Maximum committed monthly rate in USDFC, 0 to 1000000000. Zero blocks new commitments.",
        &[],
        View::Link {
            to: "storage",
            action: "Open storage",
        },
    ),
    row(
        &MESH.setting,
        features("Other instances"),
        "Mesh devices",
        "Let people pair a device with spaces they can read, on or off.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_UPLINK.setting,
        features("Other instances"),
        "Upload mesh messages",
        "Accept messages from paired devices, on or off.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_RATE_SECS.setting,
        features("Other instances"),
        "Radio send interval",
        "Seconds between messages, 10 to 3600.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_DAYS_KEPT.setting,
        features("Other instances"),
        "Mesh delivery window",
        "Days to accept delayed messages, 1 to 90.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_DAYS_AHEAD.setting,
        features("Other instances"),
        "Mesh keys for offline use",
        "Days to prepare for offline reading, 1 to 30.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_HELD_PER_HOUR.setting,
        features("Other instances"),
        "Held mesh messages",
        "Messages to hold per hour for each account in a space, 10 to 100000.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &MESH_UPLINK_PER_MIN.setting,
        features("Other instances"),
        "Mesh messages per minute",
        "Messages a gateway can submit per minute, 1 to 6000.",
        &[],
        View::Link {
            to: "networks",
            action: "Open networks",
        },
    ),
    row(
        &AUTH_REGISTRATION.setting,
        features("Accounts"),
        "New accounts",
        "Who can sign up with a password.",
        &["sign-up", "signup", "registration", "register", "codes"],
        View::Choice {
            options: &[
                Opt {
                    value: "open",
                    label: "Open",
                    line: Some("Anyone can create an account."),
                },
                Opt {
                    value: "codes",
                    label: "Only with a registration code",
                    line: Some("People sign up with a code you give them."),
                },
                Opt {
                    value: "sso",
                    label: "Sign-on only",
                    line: Some("Accounts come from your sign-in provider."),
                },
                Opt {
                    value: "closed",
                    label: "Closed",
                    line: Some("Nobody can sign up."),
                },
            ],
            list: true,
            note: None,
        },
    ),
    row(
        &SSO_GROUP_PROFILES.setting,
        features("Accounts"),
        "Sign-on rules",
        "Assign an access profile using the first matching group.",
        &["SSO", "SCIM", "provider"],
        View::Link {
            to: "profiles",
            action: "Show in Access profiles",
        },
    ),
    row(
        &SSO_UNMATCHED.setting,
        features("Accounts"),
        "When no group matches",
        "Refuse sign-in or assign a profile when no sign-on rule matches.",
        &["SSO", "SCIM", "provider"],
        View::Link {
            to: "profiles",
            action: "Show in Access profiles",
        },
    ),
    feature(&features::PASSWORD_LOGIN),
    row(
        &SESSION_ADDRESSES.setting,
        features("Accounts"),
        "Session addresses",
        "IP addresses people see for their own sign-ins.",
        &["device", "privacy", "IP"],
        View::Choice {
            options: &[
                Opt {
                    value: "full",
                    label: "Full address",
                    line: None,
                },
                Opt {
                    value: "truncated",
                    label: "Network only",
                    line: None,
                },
                Opt {
                    value: "off",
                    label: "Off",
                    line: None,
                },
            ],
            list: true,
            note: None,
        },
    ),
    row(
        &TEMP_PASSWORD_CHANGE.setting,
        features("Accounts"),
        "Temporary passwords",
        "What people do after they sign in with a temporary password.",
        &["temp", "reset", "first sign-in"],
        View::Choice {
            options: &[
                Opt {
                    value: "required",
                    label: "Change required",
                    line: Some("They choose their own password before anything else."),
                },
                Opt {
                    value: "encouraged",
                    label: "Change encouraged",
                    line: Some("They are asked to, and must once the temporary password expires."),
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &TEMP_PASSWORD_HOURS.setting,
        under("Accounts", "password_change"),
        "Temporary passwords last",
        "Hours a temporary password signs in, 1 to 720. 0: it never expires.",
        &["temp", "expiry", "lifetime"],
        View::Number { unit: "hours" },
    ),
    feature(&features::GUESTS),
    feature(&features::GUEST_CHAT),
    feature(&features::GUEST_VOICE),
    feature(&features::GUEST_POSTS),
    feature(&features::DISPLAY_NAMES),
    feature(&features::PROFILE_POSTS),
    feature(&features::PUBLIC_POSTS),
    feature(&features::POST_RSS),
    feature(&features::POST_FOLLOWS),
    feature(&features::POST_REPLIES),
    feature(&features::POST_BOOSTS),
    feature(&features::POST_FAVORITES),
    feature(&features::POST_TAGS),
    feature(&features::POST_SEARCH),
    feature(&features::POST_POLLS),
    feature(&features::POST_NOTICES),
    feature(&features::POST_BOOKMARKS),
    feature(&features::SOCIAL_FEED),
    feature(&features::SOCIAL_RANKING),
    feature(&features::RECOMMENDATIONS),
    feature(&features::ONBOARDING),
    feature(&features::BACKUP_PHRASE),
    feature(&features::TWO_FACTOR),
    feature(&features::OAUTH_PROVIDER),
    feature(&features::APPLICATION_ADMIN_SCOPE),
    feature(&features::APPLICATION_ENCRYPTED_ACCESS),
    feature(&features::APPLICATION_METADATA_DOCUMENTS),
    row(
        &PROXY_APPS.setting,
        under("Accounts", "oauth_provider"),
        "Who can create proxy applications",
        "Use accounts here to sign in to sites behind a reverse proxy. Existing sites keep working when creation is off.",
        &["proxy", "forward", "nginx", "caddy", "traefik"],
        View::Choice {
            options: &[
                Opt {
                    value: "admins",
                    label: "Site admins",
                    line: None,
                },
                Opt {
                    value: "off",
                    label: "Nobody",
                    line: None,
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &DEVICE_SIGN_IN.setting,
        under("Accounts", "oauth_provider"),
        "Sign in on another device",
        "Let people sign in by entering the new device’s code here and confirming their identity.",
        &["device", "code", "cli"],
        View::Choice {
            options: &[
                Opt {
                    value: "on",
                    label: "Everyone",
                    line: None,
                },
                Opt {
                    value: "not_admins",
                    label: "Everyone except site admins",
                    line: None,
                },
                Opt {
                    value: "off",
                    label: "Nobody",
                    line: None,
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &APPLICATION_REGISTRATION.setting,
        under("Accounts", "oauth_provider"),
        "Who can register applications",
        "Existing applications keep working when registration changes.",
        &["oauth", "developer"],
        View::Choice {
            options: &[
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: Some("Anyone with an account can register an application."),
                },
                Opt {
                    value: "nobody",
                    label: "Nobody",
                    line: Some("No new applications can be registered."),
                },
                Opt {
                    value: "some",
                    label: "Some people",
                    line: Some("Only the people and role holders listed below."),
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &APPLICATION_REGISTRANTS.setting,
        under("Accounts", "application_registration"),
        "People who can register applications",
        "Enter usernames or roles such as lobby:Staff. Applies when registration is limited to some people.",
        &["oauth", "developer"],
        View::Names,
    ),
    feature(&features::PERSONAL_TOKENS),
    feature(&features::PERSONAL_TOKENS_NEVER_EXPIRE),
    row(
        &TWO_FACTOR_REMEMBER_DAYS.setting,
        under("Accounts", "two_factor"),
        "Skip the code on a remembered device",
        "Days a device can skip the authenticator code, up to 90. 0: never.",
        &["2fa", "trusted device", "remember"],
        View::Number { unit: "days" },
    ),
    row(
        &PROTECTION_TOTP.setting,
        under("Accounts", "two_factor"),
        "Who must use authenticator codes",
        "Accounts set them up within the time below, then can only finish setting up.",
        &["2fa", "require", "mfa", "protection"],
        View::Choice {
            options: &[
                Opt {
                    value: "off",
                    label: "Nobody",
                    line: None,
                },
                Opt {
                    value: "admins",
                    label: "Site admins",
                    line: None,
                },
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: None,
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &PROTECTION_TOTP_GRACE_HOURS.setting,
        under("Accounts", "two_factor"),
        "Time to set up authenticator codes",
        "Hours before the account is limited, 0 to 720.",
        &["2fa", "grace", "deadline"],
        View::Number { unit: "hours" },
    ),
    row(
        &PROTECTION_BACKUP_PHRASE.setting,
        under("Accounts", "backup_phrase"),
        "Who must save a backup phrase",
        "Accounts save one within the time below, then can only finish setting up.",
        &["recovery", "require", "protection"],
        View::Choice {
            options: &[
                Opt {
                    value: "off",
                    label: "Nobody",
                    line: None,
                },
                Opt {
                    value: "admins",
                    label: "Site admins",
                    line: None,
                },
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: None,
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &PROTECTION_BACKUP_PHRASE_GRACE_HOURS.setting,
        under("Accounts", "backup_phrase"),
        "Time to save a backup phrase",
        "Hours before the account is limited, 0 to 720.",
        &["recovery", "grace", "deadline"],
        View::Number { unit: "hours" },
    ),
    row(
        &SERVER_CREATION.setting,
        features("Servers"),
        "Who can create servers",
        "Existing servers and their owners are untouched.",
        &[],
        View::Choice {
            options: &[
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: Some("Anyone with an account can create a server."),
                },
                Opt {
                    value: "nobody",
                    label: "Nobody",
                    line: Some(
                        "Nobody can create a server. You can still make one for someone in Servers.",
                    ),
                },
                Opt {
                    value: "some",
                    label: "Some people",
                    line: Some("Only the people and holders of the roles on the list below."),
                },
            ],
            list: false,
            note: None,
        },
    ),
    row(
        &SERVER_CREATORS.setting,
        under("Servers", "server_creation"),
        "People who can create servers",
        "Usernames, and roles as server:role, for example lobby:Staff. Used while only some people can create servers.",
        &["creators"],
        View::Names,
    ),
    row(
        &SERVER_JOINING.setting,
        features("Servers"),
        "How people join servers",
        "Members stay whatever you choose, and leaving works.",
        &["invite", "private"],
        View::Choice {
            options: &[
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: Some("Anyone can join a server by its name."),
                },
                Opt {
                    value: "invites",
                    label: "Only with an invite or password",
                    line: Some("Servers can't be opened or joined by name alone."),
                },
                Opt {
                    value: "nobody",
                    label: "Nobody",
                    line: Some("Only members can open servers. Nobody new can join."),
                },
            ],
            list: false,
            note: None,
        },
    ),
    feature(&features::VANITY_LINKS),
    row(
        &VANITY_CODES_BLOCKED.setting,
        under("Servers", "vanity_links"),
        "Blocked invite codes",
        "Codes nobody can take. End with * to block every code that starts with it.",
        &["custom", "reserved"],
        View::Names,
    ),
    feature(&features::PUBLIC_READING),
    feature(&features::SERVER_SEARCH),
    row(
        &DEFAULT_SERVERS.setting,
        features("Servers"),
        "Default servers",
        "The servers every new account joins. Guests start in the ones anyone can read.",
        &[],
        View::Link {
            to: "servers",
            action: "Edit in Servers",
        },
    ),
    feature(&features::FED),
    feature(&features::FED_ALLOWLIST),
    feature(&features::FED_INVITES),
    feature(&features::FED_PROFILES),
    feature(&features::FED_REPORTS),
    feature(&features::FED_DIRECTORY),
    row(
        &FEATURE_FED_SERVERS_IN.setting,
        under("Other instances", "fed"),
        "Accept members from other instances",
        "Server managers choose whether to accept members from the instances you allow.",
        &["federation", "remote"],
        federation_choices(),
    ),
    row(
        &FEATURE_FED_SERVERS_OUT.setting,
        under("Other instances", "fed"),
        "Let people join servers on other instances",
        "Members use their account here to read and post on those servers.",
        &["federation", "remote"],
        federation_choices(),
    ),
    row(
        &FEATURE_FED_SERVERS_HOLD.setting,
        under("Other instances", "fed"),
        "Share servers with other instances",
        "Lets this instance share copies of its servers and store copies of other instances' servers.",
        &["federation", "remote", "hold", "partners"],
        federation_choices(),
    ),
    feature(&features::ACTIVITYPUB),
    row(
        &PROFILE_VISIBILITY.setting,
        features("Privacy"),
        "Who can see profiles",
        "Description, banner and account age.",
        &[],
        View::Choice {
            options: &[
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: Some("Anyone who can use the app here sees every profile."),
                },
                Opt {
                    value: "public_servers",
                    label: "People in public servers",
                    line: Some(
                        "Profiles of people in a public server are open to all. Others show only to people who share a server with them.",
                    ),
                },
                Opt {
                    value: "shared",
                    label: "People who share a server",
                    line: Some(
                        "A profile shows only to people who share a server, a DM or a friendship with that person.",
                    ),
                },
            ],
            list: true,
            note: Some(
                "Names next to messages and in member lists always show where people can read them.",
            ),
        },
    ),
    row(
        &PROFILE_CHOICES.setting,
        features("Privacy"),
        "What accounts may choose",
        r#"For "Who can see your profile and find you by name" in their settings."#,
        &[],
        View::Choice {
            options: &[
                Opt {
                    value: "any",
                    label: "Anything",
                    line: Some("Friends only, people who share a server, or everyone."),
                },
                Opt {
                    value: "narrower",
                    label: "Only narrower",
                    line: Some(
                        "Only choices that show the profile to fewer people than the site does.",
                    ),
                },
                Opt {
                    value: "site",
                    label: "Nothing",
                    line: Some("Every account follows the site."),
                },
            ],
            list: true,
            note: None,
        },
    ),
    row(
        &DM_CREATION.setting,
        features("Messages and files"),
        "Direct messages",
        "Who can start a direct conversation. Existing ones keep working.",
        &["dm", "dms"],
        View::Choice {
            options: &[
                Opt {
                    value: "everyone",
                    label: "Everyone",
                    line: Some("Anyone can start a direct conversation."),
                },
                Opt {
                    value: "friends",
                    label: "Only between friends",
                    line: Some("Only friends can start a direct conversation."),
                },
                Opt {
                    value: "nobody",
                    label: "Nobody",
                    line: Some("Nobody can start a new direct conversation."),
                },
            ],
            list: false,
            note: None,
        },
    ),
    feature(&features::FRIEND_REQUESTS),
    feature(&features::ASSET_UPLOADS),
    row(
        &UPLOAD_EXPIRY_MAX_DAYS.setting,
        under("Messages and files", "asset_uploads"),
        "Longest file expiry",
        "Days a server may keep uploaded files, 1 to 365. 0: no limit, and servers may keep files until they are removed.",
        &[],
        View::Number { unit: "days" },
    ),
    feature(&features::P2P_ATTACHMENTS),
    feature(&features::POST_MEDIA),
    feature(&features::POST_VIDEO),
    feature(&features::POST_AUDIO),
    feature(&features::ASSET_PREVIEWS),
    feature(&features::OUTGOING_WEBHOOKS),
    feature(&features::INCOMING_WEBHOOKS),
    feature(&features::SERVER_ONBOARDING),
    feature(&features::AUTOMATIONS),
    feature(&features::WORKSPACE_APPS),
    feature(&features::APP_LINKS),
    feature(&features::APPS_REMOTE),
    feature(&features::ROOM_EVENTS),
    feature(&features::REMINDERS),
    feature(&features::FUN_EFFECTS),
    feature(&features::DEVICE_MOVE),
    feature(&features::FOLLOWING),
    row(
        &FOLLOW_PUBLISHES_PER_MINUTE.setting,
        under("Servers", "following"),
        "Publishes per minute",
        "How many messages one announcement channel with followers can publish each minute. Zero sets no limit.",
        &["following"],
        View::Number { unit: "messages" },
    ),
    row(
        &FOLLOWS_PER_SERVER.setting,
        under("Servers", "following"),
        "Followed channels per server",
        "How many sources one server can follow. Zero sets no limit.",
        &["following"],
        View::Number { unit: "channels" },
    ),
    row(
        &FOLLOWERS_PER_CHANNEL.setting,
        under("Servers", "following"),
        "Followers per channel",
        "How many channels may follow one announcement channel. Zero sets no limit.",
        &["following"],
        View::Number { unit: "followers" },
    ),
    row(
        &FOLLOW_DELIVERIES_PER_MINUTE.setting,
        under("Servers", "following"),
        "Follow deliveries per minute",
        "How many copies and edits arrive in one channel each minute. Zero sets no limit.",
        &["following"],
        View::Number { unit: "deliveries" },
    ),
    row(
        &FOLLOW_QUEUE_MAX.setting,
        under("Servers", "following"),
        "Waiting follow deliveries",
        "How many announcement deliveries may wait across this site. Zero sets no limit.",
        &["following"],
        View::Number { unit: "deliveries" },
    ),
    row(
        &FOLLOWS_PER_CHANNEL.setting,
        features("Servers"),
        "Followed channels per channel",
        "How many other channels one text channel can follow. Zero sets no site limit.",
        &["following"],
        View::Number { unit: "channels" },
    ),
    feature(&features::CALLS),
    feature(&features::SFU),
    feature(&features::P2P),
    feature(&features::P2P_LISTINGS),
    feature(&features::P2P_BACKUP),
    row(
        &PROFANITY_FILTER.setting,
        features("Safety"),
        "Profanity filter",
        "Blocks profanity in what people post.",
        &[],
        View::Switch { off: None },
    ),
    row(
        &PROFANITY_TARGETS.setting,
        under("Safety", "profanity_filter"),
        "Profanity filter applies to",
        "What the filter checks while it is on.",
        &[],
        View::Targets,
    ),
    row(
        &PROFANITY_STRICT_FILE_NAMES.setting,
        under("Safety", "profanity_filter"),
        "Strict file names",
        "Also checks file names and the paths of links like messages, extension included. Only while the filter checks file names.",
        &[],
        View::Switch { off: None },
    ),
    feature(&features::SERVER_REPORTS),
    feature(&features::INSTANCE_REPORTS),
    row(
        &REPORT_FORMS_FILE.setting,
        features("Safety"),
        "Report forms",
        "The report categories and their fields. The server config names a file that holds them.",
        &[],
        View::Info,
    ),
    feature(&features::POW),
    feature(&features::POW_PAGES),
    feature(&features::WIDGETS),
    feature(&features::WIDGET_CHAT),
    feature(&features::WIDGET_READ_LINKS),
    feature(&features::WIDGET_BRIDGE),
    feature(&features::E2EE),
    feature(&features::E2EE_COMPLIANCE),
    feature(&features::CLIENT_OTHER_INSTANCES),
    feature(&features::SERVER_PROFILES),
    feature(&features::DOCS),
    feature(&features::BULK),
    feature(&features::SCHEDULED_MESSAGES),
    feature(&features::INTERACTIVE_DOCS),
    feature(&features::MEMBER_LISTS),
    feature(&features::PROFILE_PICTURES),
    feature(&features::ANIMATED_PROFILE_PICTURES),
    feature(&features::GIFS),
    feature(&features::CUSTOM_EMBEDS),
    feature(&features::THREADS),
    feature(&features::DM_THREADS),
    feature(&features::REPLIES),
    feature(&features::FORWARDING),
    feature(&features::REACTIONS),
    feature(&features::PINS),
    feature(&features::POLLS),
    feature(&features::MENTION_EVERYONE),
    feature(&features::EDITS),
    feature(&features::TYPING),
    feature(&features::VIDEO),
    feature(&features::SCREEN_SHARE),
    feature(&features::MESSAGE_SEARCH),
    feature(&features::PUSH),
    row(
        &PUSH_PEER_WAKES.setting,
        under("Messages and files", "push"),
        "Peer wake notifications",
        "Allow opted-in devices to receive a generic alert from an accepted peer.",
        &["push"],
        View::Switch { off: None },
    ),
    row(
        &PUSH_PER_PEER_MINUTE.setting,
        under("Messages and files", "push"),
        "Wakes per peer per minute",
        "Limit signed wake requests from an accepted peer across recipient accounts.",
        &["push", "push_peer_wakes"],
        View::Number { unit: "requests" },
    ),
    row(
        &PUSH_ALLOW_PREVIEWS.setting,
        under("Messages and files", "push"),
        "Message previews",
        "Allow devices to request message text in a notification.",
        &["push"],
        View::Switch { off: None },
    ),
    row(
        &PUSH_SERVICES.setting,
        under("Messages and files", "push"),
        "Browser push services",
        "Allowed HTTPS relay origins, separated by commas. Leave empty to allow any public browser relay.",
        &["push"],
        View::Text { placeholder: None },
    ),
    row(
        &PUSH_MOBILE.setting,
        under("Messages and files", "push"),
        "Mobile push notifications",
        "Send notifications to opted-in mobile apps through the Apple or Google service configured by the operator.",
        &["push"],
        View::Switch { off: None },
    ),
    row(
        &PUSH_VAPID_SUBJECT.setting,
        under("Messages and files", "push"),
        "Push service contact",
        "A mailto or HTTPS contact address for push services.",
        &["push"],
        View::Text { placeholder: None },
    ),
    row(
        &PUSH_ALERT_TTL.setting,
        under("Messages and files", "push"),
        "Notification lifetime",
        "How long a relay may keep an alert for an offline device.",
        &["push"],
        View::Number { unit: "seconds" },
    ),
    row(
        &PUSH_RING_TTL.setting,
        under("Messages and files", "push"),
        "Call ring lifetime",
        "Zero delivers only while the device is reachable.",
        &["push"],
        View::Number { unit: "seconds" },
    ),
    row(
        &PUSH_DELIVERY_POLICIES.setting,
        under("Messages and files", "push"),
        "Delivery by kind",
        "JSON overrides for channel, dm, mention, reply, reaction, friend, call, p2p_wake or clear. Each accepts ttl in seconds and urgency of very-low, low, normal or high.",
        &["push"],
        View::Text {
            placeholder: Some(r#"{"dm":{"ttl":86400,"urgency":"high"}}"#),
        },
    ),
    row(
        &PUSH_PAYLOAD_BYTES.setting,
        under("Messages and files", "push"),
        "Push payload size",
        "The padded size of an encrypted notification.",
        &["push"],
        View::Number { unit: "bytes" },
    ),
    row(
        &PUSH_PER_ACCOUNT_MINUTE.setting,
        under("Messages and files", "push"),
        "Push rate per account",
        "Maximum notifications delivered per minute across one account’s devices.",
        &["push"],
        View::Number {
            unit: "notifications",
        },
    ),
    row(
        &PUSH_DEVICES_PER_ACCOUNT.setting,
        under("Messages and files", "push"),
        "Notification devices",
        "Maximum registered notification devices for one account.",
        &["push"],
        View::Number { unit: "devices" },
    ),
    row(
        &INSTANCE_NAME.setting,
        Place::Branding,
        "Instance name",
        "The name people see for the instance, here and in other apps.",
        &["site name", "title"],
        View::Text { placeholder: None },
    ),
    row(
        &BRAND_APP_NAME.setting,
        Place::Branding,
        "App name",
        "The name of the app served here: the page title and the installed app. Empty uses the instance name.",
        &["title", "white label"],
        View::Text { placeholder: None },
    ),
    row(
        &BRAND_SHORT_NAME.setting,
        Place::Branding,
        "Short name",
        "The name under the icon on a home screen. Empty uses the app name.",
        &["home screen", "install"],
        View::Text { placeholder: None },
    ),
    row(
        &BRAND_ABOUT.setting,
        Place::Branding,
        "About text",
        "Plain text shown where the app tells about itself.",
        &["description", "information"],
        View::Text { placeholder: None },
    ),
    row(
        &BRAND_LINKS.setting,
        Place::Branding,
        "Links",
        "Up to 4 links shown with the about text and under the sign-in form.",
        &["help", "terms", "privacy"],
        View::Links,
    ),
    row(
        &BRAND_LOGIN_NOTE.setting,
        Place::Branding,
        "Sign-in note",
        "Plain text under the sign-in form, for example how to get an account.",
        &["login", "log in"],
        View::Text { placeholder: None },
    ),
    row(
        &INSTANCE_SUGGESTIONS.setting,
        Place::Branding,
        "Instances the app suggests",
        "Up to 20 instances offered when someone adds an instance.",
        &["servers list", "default list", "other instances"],
        View::Suggestions,
    ),
    row(
        &POW_WHO.setting,
        Place::ProofOfWork,
        "Who solves",
        "Who needs a token for the API.",
        &["guests", "accounts"],
        View::Choice {
            options: &[
                Opt {
                    value: "both",
                    label: "Everyone",
                    line: Some("Everyone without an account and every account."),
                },
                Opt {
                    value: "guests",
                    label: "Without an account",
                    line: Some("Only people without an account."),
                },
                Opt {
                    value: "accounts",
                    label: "Accounts",
                    line: Some("Only accounts."),
                },
                Opt {
                    value: "none",
                    label: "Nobody",
                    line: Some("Nobody solves for the API."),
                },
            ],
            list: true,
            note: Some(
                "Older apps can't solve. They show 'This instance needs a newer version of the app'. To let them keep working, choose Nobody and turn off the sign-in check.",
            ),
        },
    ),
    row(
        &POW_SIGNIN.setting,
        Place::ProofOfWork,
        "Sign-in, sign-up and recovery",
        "A puzzle before each sign-in, sign-up and recovery.",
        &["login", "register"],
        View::Switch { off: None },
    ),
    row(
        &POW_WORK.setting,
        Place::ProofOfWork,
        "Strength",
        "Tries an account's puzzle takes on average.",
        &["work", "difficulty"],
        View::Number { unit: "tries" },
    ),
    row(
        &POW_WORK_SIGNIN.setting,
        Place::ProofOfWork,
        "Sign-in strength",
        "Tries a sign-in puzzle takes on average.",
        &["work", "difficulty"],
        View::Number { unit: "tries" },
    ),
    row(
        &POW_WORK_MAX.setting,
        Place::ProofOfWork,
        "Most work",
        "Past this, people are asked to wait.",
        &["cap"],
        View::Number { unit: "tries" },
    ),
    row(
        &POW_K.setting,
        Place::ProofOfWork,
        "Puzzle parts",
        "More parts make the solve time steadier.",
        &[],
        View::Number { unit: "parts" },
    ),
    row(
        &POW_GUEST_LIFE_SECS.setting,
        Place::ProofOfWork,
        "Token life without an account",
        "How long a token of someone without an account lasts.",
        &["lifetime"],
        View::Number { unit: "seconds" },
    ),
    row(
        &POW_GUEST_BUDGET.setting,
        Place::ProofOfWork,
        "Token budget without an account",
        "Units a token of someone without an account spends.",
        &[],
        View::Number { unit: "units" },
    ),
    row(
        &POW_ACCOUNT_LIFE_SECS.setting,
        Place::ProofOfWork,
        "Account token life",
        "How long an account's token lasts.",
        &["lifetime"],
        View::Number { unit: "seconds" },
    ),
    row(
        &POW_ACCOUNT_BUDGET.setting,
        Place::ProofOfWork,
        "Account token budget",
        "Units an account's token spends.",
        &[],
        View::Number { unit: "units" },
    ),
    row(
        &POW_SIGNIN_LIFE_SECS.setting,
        Place::ProofOfWork,
        "Sign-in token life",
        "How long a sign-in token lasts.",
        &["lifetime"],
        View::Number { unit: "seconds" },
    ),
    row(
        &POW_SIGNIN_ATTEMPTS.setting,
        Place::ProofOfWork,
        "Sign-in attempts",
        "Attempts one sign-in token pays for.",
        &[],
        View::Number { unit: "attempts" },
    ),
    row(
        &POW_CLASSES.setting,
        Place::ProofOfWork,
        "Action classes",
        "Who pays for each kind of request, and how much.",
        &["cost"],
        View::Text { placeholder: None },
    ),
    row(
        &POW_EXEMPT_RANGES.setting,
        Place::ProofOfWork,
        "Trusted networks",
        "Addresses and ranges that never solve.",
        &["exempt", "cidr"],
        View::Text {
            placeholder: Some("10.0.0.0/8, 192.0.2.10"),
        },
    ),
    row(
        &POW_EXEMPT_ACCOUNT_DAYS.setting,
        Place::ProofOfWork,
        "Accounts older than",
        "Accounts older than this never solve. 0: every account solves.",
        &["exempt"],
        View::Number { unit: "days" },
    ),
    row(
        &POW_EXEMPT_SSO.setting,
        Place::ProofOfWork,
        "Accounts from single sign-on",
        "Accounts from your sign-in provider never solve.",
        &["exempt", "sso"],
        View::Switch { off: None },
    ),
    row(
        &POW_SUSPECT_RANGES.setting,
        Place::ProofOfWork,
        "Suspect networks",
        "Addresses and ranges that get harder puzzles.",
        &["cidr"],
        View::Text {
            placeholder: Some("198.51.100.0/24"),
        },
    ),
    row(
        &POW_PAGE_DAYS.setting,
        Place::ProofOfWork,
        "Page check lasts",
        "Days before a browser solves the page check again.",
        &[],
        View::Number { unit: "days" },
    ),
    row(
        &POW_PAGE_BIND_ADDRESS.setting,
        Place::ProofOfWork,
        "Tie the page check to the address",
        "A changed network address solves the page check again.",
        &[],
        View::Switch { off: None },
    ),
];

fn js(text: &str) -> String {
    serde_json::to_string(text).expect("json")
}

fn object(fields: &[(&str, String)]) -> String {
    let body: Vec<String> = fields.iter().map(|(k, v)| format!("{k}: {v}")).collect();
    format!("{{ {} }}", body.join(", "))
}

fn row_ts(r: &Row) -> String {
    let s = r.setting;
    let key = s.key.expect("a row's setting is live");
    let mut f = vec![("key", js(key)), ("env", js(s.env))];
    if let Place::Features { group, under } = r.place {
        f.push(("group", js(group)));
        if let Some(under) = under {
            f.push(("under", js(under)));
        }
    }
    let kind = match r.view {
        View::Switch { off: _ } => "switch",
        View::Choice {
            options: _,
            list: _,
            note: _,
        } => "choice",
        View::Number { unit: _ } => "number",
        View::Targets => "targets",
        View::Names => "names",
        View::Link { to: _, action: _ } => "link",
        View::Info => "info",
        View::Text { placeholder: _ } => "text",
        View::Links => "links",
        View::Suggestions => "suggestions",
    };
    f.push(("kind", js(kind)));
    f.push(("label", js(r.label)));
    f.push(("line", js(r.line)));
    if !r.keywords.is_empty() {
        let words: Vec<String> = r.keywords.iter().map(|k| js(k)).collect();
        f.push(("keywords", format!("[{}]", words.join(", "))));
    }
    match (&r.view, s.kind) {
        (View::Switch { off }, _) => {
            if let Some(off) = off {
                f.push(("off", js(off)));
            }
        }
        (
            View::Choice {
                options,
                list,
                note,
            },
            _,
        ) => {
            let options: Vec<String> = options
                .iter()
                .map(|o| {
                    let mut of = vec![("value", js(o.value)), ("label", js(o.label))];
                    if let Some(line) = o.line {
                        of.push(("line", js(line)));
                    }
                    object(&of)
                })
                .collect();
            f.push(("options", format!("[{}]", options.join(", "))));
            if *list {
                f.push(("list", "true".to_string()));
            }
            if let Some(note) = note {
                f.push(("note", js(note)));
            }
        }
        (View::Number { unit }, crate::Kind::Number { min, max }) => {
            f.push(("min", min.to_string()));
            f.push(("max", max.to_string()));
            f.push(("unit", js(unit)));
        }
        (View::Text { placeholder }, crate::Kind::Text { min, max, lines }) => {
            f.push(("min", min.to_string()));
            f.push(("max", max.to_string()));
            f.push(("lines", lines.to_string()));
            if let Some(p) = placeholder {
                f.push(("placeholder", js(p)));
            }
        }
        (View::Link { to, action }, _) => {
            f.push(("to", js(to)));
            f.push(("action", js(action)));
        }
        (View::Number { unit: _ } | View::Text { placeholder: _ }, kind) => {
            panic!("{}: a {kind:?} setting", s.env)
        }
        (View::Targets | View::Names | View::Info | View::Links | View::Suggestions, _) => {}
    }
    object(&f)
}

/// `apps/web/app/lib/admin/rows.gen.ts`: the admin page's rows and the settings' number defaults.
pub fn rows_ts() -> String {
    let groups: Vec<String> = GROUPS.iter().map(|g| js(g)).collect();
    let features: Vec<String> = ROWS
        .iter()
        .filter(|r| matches!(r.place, Place::Features { group: _, under: _ }))
        .map(|r| format!("  {},\n", row_ts(r)))
        .collect();
    let branding: Vec<String> = ROWS
        .iter()
        .filter(|r| matches!(r.place, Place::Branding))
        .map(|r| format!("  {},\n", row_ts(r)))
        .collect();
    let pow: Vec<String> = ROWS
        .iter()
        .filter(|r| matches!(r.place, Place::ProofOfWork))
        .map(|r| format!("  {},\n", row_ts(r)))
        .collect();
    let kinds: Vec<String> = crate::ALL
        .iter()
        .filter_map(|s| {
            let kind = match s.kind {
                crate::Kind::Switch => "switch",
                crate::Kind::Choice(_) => "choice",
                crate::Kind::Number { min: _, max: _ } => "number",
                crate::Kind::Text {
                    min: _,
                    max: _,
                    lines: _,
                } => "text",
                crate::Kind::Targets => "targets",
                crate::Kind::Names => "names",
                crate::Kind::Forms => "forms",
                crate::Kind::Servers => "servers",
                crate::Kind::Links => "links",
                crate::Kind::Suggestions => "suggestions",
                crate::Kind::Numbers
                | crate::Kind::Pins
                | crate::Kind::Value
                | crate::Kind::Secret => return None,
            };
            Some(format!("  {}: {},\n", s.key?, js(kind)))
        })
        .collect();
    let defaults: Vec<String> = crate::ALL
        .iter()
        .filter_map(|s| match s.default {
            crate::Preset::Number(n) => Some(format!("  {}: {n},\n", s.env)),
            _ => None,
        })
        .collect();
    format!(
        "// Written by `UPDATE_FIXTURES=1 cargo test -p rchat-settings` from crates/settings: the site\n\
         // admin page's rows and the number settings' defaults.\n\n\
         import type {{ BrandRow }} from '../admin_brand'\n\
         import type {{ PowRow }} from '../admin_pow'\n\
         import type {{ AdminRow }} from '../admin_rows'\n\n\
         export const ADMIN_GROUPS = [{}] as const\n\n\
         export const ADMIN_ROWS: AdminRow[] = [\n{}]\n\n\
         export const BRAND_ROWS: BrandRow[] = [\n{}]\n\n\
         export const POW_ROWS: PowRow[] = [\n{}]\n\n\
         export const SETTING_DEFAULTS = {{\n{}}} as const\n\n\
         // How each control's value is written, by key.\n\
         export const CONTROL_KINDS: Record<string, string> = {{\n{}}}\n",
        groups.join(", "),
        features.concat(),
        branding.concat(),
        pow.concat(),
        defaults.concat(),
        kinds.concat()
    )
}
