use rchat_settings::features::{self as fs, FeatureSwitch};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// The site-wide feature switches, each with its item in the registry: a `Settings` field of
/// the same name and a control (`controls::Control`) with its env name.
macro_rules! site_features {
    ($($variant:ident => $item:ident),+ $(,)?) => {
        /// A site-wide feature switch.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Feature {
            $($variant),+
        }

        impl Feature {
            pub const ALL: [Feature; [$(Feature::$variant),+].len()] = [$(Feature::$variant),+];

            /// Its feature switch in the registry.
            pub fn switch(self) -> &'static FeatureSwitch {
                match self {
                    $(Feature::$variant => &fs::$item),+
                }
            }
        }
    };
}

site_features! {
    ServerReports => SERVER_REPORTS,
    InstanceReports => INSTANCE_REPORTS,
    Widgets => WIDGETS,
    WidgetChat => WIDGET_CHAT,
    VanityLinks => VANITY_LINKS,
    GuestChat => GUEST_CHAT,
    GuestVoice => GUEST_VOICE,
    WidgetReadLinks => WIDGET_READ_LINKS,
    WidgetBridge => WIDGET_BRIDGE,
    E2ee => E2EE,
    E2eeCompliance => E2EE_COMPLIANCE,
    BackupPhrase => BACKUP_PHRASE,
    TwoFactor => TWO_FACTOR,
    OAuthProvider => OAUTH_PROVIDER,
    ApplicationAdminScope => APPLICATION_ADMIN_SCOPE,
    ApplicationMetadataDocuments => APPLICATION_METADATA_DOCUMENTS,
    PersonalTokens => PERSONAL_TOKENS,
    PersonalTokensNeverExpire => PERSONAL_TOKENS_NEVER_EXPIRE,
    P2pBackup => P2P_BACKUP,
    P2pListings => P2P_LISTINGS,
    DisplayNames => DISPLAY_NAMES,
    Onboarding => ONBOARDING,
    PasswordLogin => PASSWORD_LOGIN,
    Sfu => SFU,
    P2p => P2P,
    ClientOtherInstances => CLIENT_OTHER_INSTANCES,
    ServerProfiles => SERVER_PROFILES,
    Docs => DOCS,
    ScheduledMessages => SCHEDULED_MESSAGES,
    InteractiveDocs => INTERACTIVE_DOCS,
    MemberLists => MEMBER_LISTS,
    ProfilePictures => PROFILE_PICTURES,
    AnimatedProfilePictures => ANIMATED_PROFILE_PICTURES,
    Gifs => GIFS,
    CustomEmbeds => CUSTOM_EMBEDS,
    Threads => THREADS,
    DmThreads => DM_THREADS,
    Replies => REPLIES,
    Forwarding => FORWARDING,
    Following => FOLLOWING,
    ServerOnboarding => SERVER_ONBOARDING,
    Automations => AUTOMATIONS,
    Reminders => REMINDERS,
    FunEffects => FUN_EFFECTS,
    DeviceMove => DEVICE_MOVE,
    Pow => POW,
    PowPages => POW_PAGES,
    Reactions => REACTIONS,
    Pins => PINS,
    Polls => POLLS,
    MentionEveryone => MENTION_EVERYONE,
    Edits => EDITS,
    Typing => TYPING,
    Video => VIDEO,
    ScreenShare => SCREEN_SHARE,
    MessageSearch => MESSAGE_SEARCH,
    Push => PUSH,
}

impl Feature {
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
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema, clap::ValueEnum,
)]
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
