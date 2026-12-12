//! The account portion of the settings registry. The setting handles carry
//! their own keys, environment names, bounds and defaults.

use rchat_settings::{Number, items};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Account,
    Cap,
    ProfileOnly,
    Floor,
    Limit,
}

#[derive(Clone, Copy)]
pub struct Toggle {
    pub key: &'static str,
    pub control: &'static str,
    pub class: Class,
    pub default: bool,
    pub deny: bool,
}

const fn flag(source: &rchat_settings::Switch, class: Class) -> Toggle {
    Toggle {
        key: source.key(),
        control: source.key(),
        class,
        default: source.default(),
        deny: false,
    }
}

const fn toggle(key: &'static str, class: Class, default: bool) -> Toggle {
    Toggle {
        key,
        control: key,
        class,
        default,
        deny: false,
    }
}

macro_rules! switches {
    ($($key:ident = $spec:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Switch { $($key,)* }

        impl Switch {
            pub const ALL: &'static [Self] = &[$(Self::$key,)*];

            pub const fn spec(self) -> Toggle {
                match self { $(Self::$key => $spec,)* }
            }
        }
    };
}

use Class::{Account, Cap, ProfileOnly};

switches! {
    ServerSearch = flag(&items::SERVER_SEARCH, Account);
    FriendRequests = flag(&items::FEATURE_FRIEND_REQUESTS, Account);
    DisplayNames = flag(&items::FEATURE_DISPLAY_NAMES, Account);
    Uploads = flag(&items::FEATURE_FILE_UPLOADS, Account);
    Previews = flag(&items::FEATURE_LINK_PREVIEWS, Account);
    ProfanityFilter = Toggle { deny: true, ..flag(&items::PROFANITY_FILTER, Account) };
    ServerReports = flag(&items::FEATURE_SERVER_REPORTS, Account);
    InstanceReports = flag(&items::FEATURE_INSTANCE_REPORTS, Account);
    Reminders = flag(&items::FEATURE_REMINDERS, Account);
    PasswordLogin = flag(&items::AUTH_PASSWORD_LOGIN, Account);
    BackupPhrase = flag(&items::FEATURE_BACKUP_PHRASE, Account);
    Onboarding = flag(&items::FEATURE_ONBOARDING, Account);
    OtherInstances = flag(&items::FEATURE_CLIENT_OTHER_INSTANCES, Account);
    FunEffects = toggle("fun_effects", Account, false);
    Plugins = toggle("plugins", Account, false);
    PluginRepos = toggle("plugin_repos", Account, false);
    PluginFullAccess = toggle("plugin_full_access", Account, false);
    PluginSignals = toggle("plugin_signals", Account, false);
    PluginSync = toggle("plugin_sync", Account, false);
    Bulk = toggle("bulk", Account, false);
    Letters = toggle("letters", Account, false);
    ProofOfWork = Toggle { key: "pow_required", control: "pow_who", class: Account, default: true, deny: true };
    P2p = flag(&items::FEATURE_P2P, Cap);
    P2pAttachments = flag(&items::P2P_ATTACHMENTS, Cap);
    P2pBackup = flag(&items::FEATURE_P2P_BACKUP, Cap);
    Calls = flag(&items::FEATURE_CALLS, Cap);
    IncomingWebhooks = flag(&items::FEATURE_INCOMING_WEBHOOKS, Cap);
    OutgoingWebhooks = flag(&items::OUTGOING_WEBHOOKS, Cap);
    E2ee = flag(&items::E2EE, Cap);
    WidgetCreate = Toggle { key: "widget_create", ..flag(&items::WIDGETS, Cap) };
    LetterFiles = toggle("letters_files", Cap, false);
    FedDirectory = toggle("fed_directory", Cap, false);
    Leave = toggle("server_leave", ProfileOnly, true);
    DmWrites = toggle("dm_writes", ProfileOnly, true);
    ProfileEdits = toggle("profile_edits", ProfileOnly, true);
}

#[derive(Clone, Copy)]
pub struct Range {
    pub key: &'static str,
    pub env: &'static str,
    pub minimum: u32,
    pub maximum: u32,
    pub default: u32,
    pub zero_unlimited: bool,
    pub session: bool,
}

const fn limit<T>(key: &'static str, item: &Number<T>, zero_unlimited: bool) -> Range {
    Range {
        key,
        env: item.env(),
        minimum: item.min() as u32,
        maximum: item.max() as u32,
        default: item.default() as u32,
        zero_unlimited,
        session: false,
    }
}

impl Range {
    pub fn valid(self, n: u32, profile: bool) -> bool {
        (self.minimum..=self.maximum).contains(&n)
            && (!profile || !self.session || n == 0 || n >= 300)
    }

    pub fn lower(self, account: u32, site: u32) -> u32 {
        match (self.zero_unlimited, account, site) {
            (true, 0, _) => site,
            (true, _, 0) => account,
            _ => account.min(site),
        }
    }

    /// A zero that means unlimited cannot serve as a denial. Session
    /// mistakes never shorten existing sessions.
    pub(crate) fn denied(self, site: u32) -> u32 {
        if self.session {
            site
        } else if self.zero_unlimited {
            self.minimum.max(1)
        } else {
            self.minimum
        }
    }
}

macro_rules! limits {
    ($($key:ident = $spec:expr;)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
        pub enum Limit { $($key,)* }

        impl Limit {
            pub const ALL: &'static [Self] = &[$(Self::$key,)*];

            pub const fn spec(self) -> Range {
                match self { $(Self::$key => $spec,)* }
            }
        }
    };
}

limits! {
    Memberships = limit("servers_per_account", &items::SERVERS_PER_ACCOUNT, true);
    Upload = limit("upload_mib", &items::UPLOAD_MAX_MIB, false);
    UploadBudget = limit("upload_budget_mib", &items::UPLOAD_BUDGET_MIB, true);
    Message = limit("message_chars", &items::MESSAGE_MAX_CHARS, false);
    Relay = limit("relay_kib_per_sec", &items::RELAY_USER_KIB_PER_SEC, false);
    Sfu = limit("sfu_kib_per_sec", &items::SFU_USER_KIB_PER_SEC, false);
    Backup = limit("p2p_backup_mib", &items::P2P_BACKUP_MAX_MIB, false);
    SessionAge = Range { session: true, ..limit("session_max_age_secs", &items::SESSION_MAX_AGE_SECS, true) };
    SessionIdle = Range { session: true, ..limit("session_idle_secs", &items::SESSION_IDLE_SECS, true) };
    ReportTargets = limit("report_targets_per_day", &items::REPORT_TARGETS_PER_DAY, false);
    ReportWeek = limit("report_max_per_week", &items::REPORT_MAX_PER_WEEK, false);
    Feedback = limit("report_feedback_per_week", &items::REPORT_FEEDBACK_PER_WEEK, false);
    LookupList = limit("lookup_list_per_minute", &items::LOOKUP_LIST_PER_MINUTE, false);
    LookupTypeahead = limit("lookup_typeahead_per_minute", &items::LOOKUP_TYPEAHEAD_PER_MINUTE, false);
    LookupSearch = limit("lookup_search_per_minute", &items::LOOKUP_SEARCH_PER_MINUTE, false);
    LookupProfile = limit("lookup_profile_per_minute", &items::LOOKUP_PROFILE_PER_MINUTE, false);
    PluginSync = Range {
        key: "plugin_sync_kib", env: "PLUGIN_SYNC_TOTAL_KIB", minimum: 0, maximum: 1_048_576,
        default: 0, zero_unlimited: false, session: false,
    };
    Letters = Range {
        key: "letter_storage_mib", env: "LETTER_STORAGE_MIB", minimum: 0, maximum: 1_048_576,
        default: 0, zero_unlimited: true, session: false,
    };
}

macro_rules! words {
    ($($name:ident { $($word:ident),+ })*) => {$(
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub enum $name { $($word),+ }
    )*};
}

// Increasing order is more restrictive for the two capped word controls.
words! {
    Creation { Everyone, Some, Nobody }
    Joining { Everyone, Invites, Nobody }
    Direct { Everyone, Servers, Friends, Nobody }
    Visibility { Everyone, PublicServers, Shared }
    Remote { Open, Listed, Off }
    Scope { Any, Listed }
    Registration { Open, Codes, Sso, Closed }
}
