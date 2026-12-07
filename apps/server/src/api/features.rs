use rchat_settings::features::{self as fs, FeatureSwitch};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// A site-wide feature switch: a `Settings` field of the same name and a control
/// (`controls::Control`) with its env name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    ServerReports,
    InstanceReports,
    Widgets,
    WidgetChat,
    VanityLinks,
    GuestChat,
    GuestVoice,
    WidgetReadLinks,
    WidgetBridge,
    E2ee,
    E2eeCompliance,
    BackupPhrase,
    P2pBackup,
    P2pListings,
    DisplayNames,
    Onboarding,
    PasswordLogin,
    Sfu,
    P2p,
    ClientOtherInstances,
    ServerProfiles,
    Docs,
    ScheduledMessages,
    InteractiveDocs,
    MemberLists,
    ProfilePictures,
    AnimatedProfilePictures,
    Gifs,
    CustomEmbeds,
    Threads,
    DmThreads,
    Replies,
    Forwarding,
    Following,
    ServerOnboarding,
    Automations,
    Reminders,
    DeviceMove,
    Reactions,
    Pins,
    Polls,
    MentionEveryone,
    Edits,
    Typing,
    Video,
    ScreenShare,
    MessageSearch,
    Push,
}

impl Feature {
    pub const ALL: [Feature; 48] = [
        Feature::ServerReports,
        Feature::InstanceReports,
        Feature::Widgets,
        Feature::WidgetChat,
        Feature::VanityLinks,
        Feature::GuestChat,
        Feature::GuestVoice,
        Feature::WidgetReadLinks,
        Feature::WidgetBridge,
        Feature::E2ee,
        Feature::E2eeCompliance,
        Feature::BackupPhrase,
        Feature::P2pBackup,
        Feature::P2pListings,
        Feature::DisplayNames,
        Feature::Onboarding,
        Feature::PasswordLogin,
        Feature::Sfu,
        Feature::P2p,
        Feature::ClientOtherInstances,
        Feature::ServerProfiles,
        Feature::Docs,
        Feature::ScheduledMessages,
        Feature::InteractiveDocs,
        Feature::MemberLists,
        Feature::ProfilePictures,
        Feature::AnimatedProfilePictures,
        Feature::Gifs,
        Feature::CustomEmbeds,
        Feature::Threads,
        Feature::DmThreads,
        Feature::Replies,
        Feature::Forwarding,
        Feature::Following,
        Feature::ServerOnboarding,
        Feature::Automations,
        Feature::Reminders,
        Feature::DeviceMove,
        Feature::Reactions,
        Feature::Pins,
        Feature::Polls,
        Feature::MentionEveryone,
        Feature::Edits,
        Feature::Typing,
        Feature::Video,
        Feature::ScreenShare,
        Feature::MessageSearch,
        Feature::Push,
    ];

    /// Its feature switch in the registry.
    pub fn switch(self) -> &'static FeatureSwitch {
        match self {
            Feature::ServerReports => &fs::SERVER_REPORTS,
            Feature::InstanceReports => &fs::INSTANCE_REPORTS,
            Feature::Widgets => &fs::WIDGETS,
            Feature::WidgetChat => &fs::WIDGET_CHAT,
            Feature::VanityLinks => &fs::VANITY_LINKS,
            Feature::GuestChat => &fs::GUEST_CHAT,
            Feature::GuestVoice => &fs::GUEST_VOICE,
            Feature::WidgetReadLinks => &fs::WIDGET_READ_LINKS,
            Feature::WidgetBridge => &fs::WIDGET_BRIDGE,
            Feature::E2ee => &fs::E2EE,
            Feature::E2eeCompliance => &fs::E2EE_COMPLIANCE,
            Feature::BackupPhrase => &fs::BACKUP_PHRASE,
            Feature::P2pBackup => &fs::P2P_BACKUP,
            Feature::P2pListings => &fs::P2P_LISTINGS,
            Feature::DisplayNames => &fs::DISPLAY_NAMES,
            Feature::Onboarding => &fs::ONBOARDING,
            Feature::PasswordLogin => &fs::PASSWORD_LOGIN,
            Feature::Sfu => &fs::SFU,
            Feature::P2p => &fs::P2P,
            Feature::ClientOtherInstances => &fs::CLIENT_OTHER_INSTANCES,
            Feature::ServerProfiles => &fs::SERVER_PROFILES,
            Feature::Docs => &fs::DOCS,
            Feature::ScheduledMessages => &fs::SCHEDULED_MESSAGES,
            Feature::InteractiveDocs => &fs::INTERACTIVE_DOCS,
            Feature::MemberLists => &fs::MEMBER_LISTS,
            Feature::ProfilePictures => &fs::PROFILE_PICTURES,
            Feature::AnimatedProfilePictures => &fs::ANIMATED_PROFILE_PICTURES,
            Feature::Gifs => &fs::GIFS,
            Feature::CustomEmbeds => &fs::CUSTOM_EMBEDS,
            Feature::Threads => &fs::THREADS,
            Feature::DmThreads => &fs::DM_THREADS,
            Feature::Replies => &fs::REPLIES,
            Feature::Forwarding => &fs::FORWARDING,
            Feature::Following => &fs::FOLLOWING,
            Feature::ServerOnboarding => &fs::SERVER_ONBOARDING,
            Feature::Automations => &fs::AUTOMATIONS,
            Feature::Reminders => &fs::REMINDERS,
            Feature::DeviceMove => &fs::DEVICE_MOVE,
            Feature::Reactions => &fs::REACTIONS,
            Feature::Pins => &fs::PINS,
            Feature::Polls => &fs::POLLS,
            Feature::MentionEveryone => &fs::MENTION_EVERYONE,
            Feature::Edits => &fs::EDITS,
            Feature::Typing => &fs::TYPING,
            Feature::Video => &fs::VIDEO,
            Feature::ScreenShare => &fs::SCREEN_SHARE,
            Feature::Push => &fs::PUSH,
            Feature::MessageSearch => &fs::MESSAGE_SEARCH,
        }
    }

    /// Its site switch: the env name, the key and the value when nothing sets it.
    pub fn item(self) -> &'static rchat_settings::Switch {
        self.switch().site.expect("a site feature switch")
    }

    /// The `Settings` field and the key in the `settings` table.
    pub fn key(self) -> &'static str {
        self.item().key()
    }

    /// Its env name.
    pub fn env(self) -> &'static str {
        self.item().env()
    }

    /// Its value when the env leaves it unset.
    pub fn default_on(self) -> bool {
        self.item().default()
    }
}

/// Who may create an account with a password: anyone (`open`), nobody because accounts come
/// from single sign-on (`sso`), or nobody (`closed`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Registration {
    #[default]
    Open,
    Sso,
    Closed,
}

impl Registration {
    pub const KEY: &str = "registration";
    pub const ENV: &str = "AUTH_REGISTRATION";

    pub fn as_str(self) -> &'static str {
        match self {
            Registration::Open => "open",
            Registration::Sso => "sso",
            Registration::Closed => "closed",
        }
    }

    pub fn parse(value: &str) -> Option<Registration> {
        match value.trim().to_ascii_lowercase().as_str() {
            "open" => Some(Registration::Open),
            "sso" => Some(Registration::Sso),
            "closed" => Some(Registration::Closed),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Feature, Registration};

    #[test]
    fn every_switch_is_a_site_feature_of_the_registry() {
        let mut keys: Vec<&str> = Feature::ALL.into_iter().map(Feature::key).collect();
        for f in Feature::ALL {
            assert_eq!(f.switch().site.map(|s| s.env()), Some(f.env()));
            assert_eq!(f.switch().key, f.key());
        }
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Feature::ALL.len());
    }

    #[test]
    fn registration_words() {
        assert_eq!(
            (Registration::KEY, Registration::ENV),
            ("registration", "AUTH_REGISTRATION")
        );
        for (r, word) in [
            (Registration::Open, "open"),
            (Registration::Sso, "sso"),
            (Registration::Closed, "closed"),
        ] {
            assert_eq!(r.as_str(), word);
            assert_eq!(Registration::parse(word), Some(r));
            assert_eq!(
                serde_json::to_value(r).expect("json"),
                serde_json::json!(word)
            );
        }
        assert_eq!(Registration::parse(" SSO "), Some(Registration::Sso));
        assert_eq!(Registration::parse("invite"), None);
        assert_eq!(Registration::default(), Registration::Open);
    }
}
