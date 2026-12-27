use rchat_settings::features::{self as fs, FeatureSwitch};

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
    ApplicationEncryptedAccess => APPLICATION_ENCRYPTED_ACCESS,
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
    Fed => FED,
    FedAllowlist => FED_ALLOWLIST,
    FedInvites => FED_INVITES,
    FedProfiles => FED_PROFILES,
    FedReports => FED_REPORTS,
    FedDirectory => FED_DIRECTORY,
    ServerProfiles => SERVER_PROFILES,
    Docs => DOCS,
    Bulk => BULK,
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
    WorkspaceApps => WORKSPACE_APPS,
    AppLinks => APP_LINKS,
    AppsRemote => APPS_REMOTE,
    RoomEvents => ROOM_EVENTS,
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
    ProfilePosts => PROFILE_POSTS,
    GuestPosts => GUEST_POSTS,
    PublicPosts => PUBLIC_POSTS,
    PostMedia => POST_MEDIA,
    PostRss => POST_RSS,
    PostFollows => POST_FOLLOWS,
    PostReplies => POST_REPLIES,
    PostBoosts => POST_BOOSTS,
    PostFavorites => POST_FAVORITES,
    SocialFeed => SOCIAL_FEED,
    SocialRanking => SOCIAL_RANKING,
    Recommendations => RECOMMENDATIONS,
    Activitypub => ACTIVITYPUB,
    PostVideo => POST_VIDEO,
    PostAudio => POST_AUDIO,
    PostTags => POST_TAGS,
    PostSearch => POST_SEARCH,
    PostPolls => POST_POLLS,
    PostNotices => POST_NOTICES,
    PostBookmarks => POST_BOOKMARKS,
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

pub use rchat_wire::Registration;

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

    #[tokio::test]
    async fn social_switches_round_trip_independently_of_personal_consent() {
        use crate::api::{
            PublicSettings, PublicSettingsExt as _, Settings, SettingsExt as _,
            test_util::{done, temp_state_env},
        };

        let (state, path) = temp_state_env(
            "social_site_switches",
            &[
                ("FEATURE_GUEST_POSTS", "off"),
                ("FEATURE_POST_VIDEO", "off"),
                ("FEATURE_RECOMMENDATIONS", "off"),
                ("FEATURE_ACTIVITYPUB", "on"),
            ],
        )
        .await;
        let public = PublicSettings::load(&state.db).await;
        assert!(public.profile_posts && public.public_posts && !public.guest_posts);
        assert!(public.post_media && public.post_audio && !public.post_video);
        assert!(public.social_feed && public.social_ranking && !public.recommendations);
        assert!(public.activitypub);

        let mut wire = serde_json::to_value(&public).unwrap();
        for key in [
            "activitypub_publish",
            "activitypub_receive",
            "recommend_posts",
            "chronological",
        ] {
            assert!(wire.get(key).is_none(), "{key} belongs to the account");
        }
        let received: PublicSettings = serde_json::from_value(wire.clone()).unwrap();
        for feature in Feature::ALL {
            assert_eq!(
                received.on(feature),
                public.settings.on(feature),
                "{feature:?}"
            );
        }
        // Missing keys in a legacy frame follow the compatibility defaults.
        // Settings::DENY, used on an initial read failure, grants nothing.
        let fields = wire.as_object_mut().unwrap();
        fields.remove("guest_posts");
        fields.remove("activitypub");
        let legacy: PublicSettings = serde_json::from_value(wire).unwrap();
        assert!(legacy.guest_posts && !legacy.activitypub);
        assert!(!Settings::DENY.on(Feature::GuestPosts));
        assert!(!Settings::DENY.on(Feature::Activitypub));
        done(state, path).await;
    }

    #[test]
    fn registration_words() {
        assert_eq!(
            (Registration::KEY, Registration::ENV),
            ("registration", "AUTH_REGISTRATION")
        );
        for (r, word) in [
            (Registration::Open, "open"),
            (Registration::Codes, "codes"),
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

    #[test]
    fn registration_modes_choose_the_account_creation_paths() {
        use crate::api::Settings;
        for word in rchat_settings::items::AUTH_REGISTRATION.words() {
            let mode = Registration::parse(word).expect("registered mode");
            assert_eq!(mode.provider_signup(), matches!(*word, "open" | "sso"));
            for password_login in [false, true] {
                let settings = Settings {
                    registration: mode,
                    password_login,
                    ..Settings::DENY
                };
                assert_eq!(
                    settings.password_signup(),
                    password_login && matches!(*word, "open" | "codes")
                );
            }
        }
    }
}
