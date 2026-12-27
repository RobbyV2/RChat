use std::collections::{BTreeMap, BTreeSet};

use rchat_settings::admin::GROUPS;
use rchat_settings::features::{
    ALL, Choice, Dms, FeatureSwitch, Levels, OffAt, P2p, State, Why, by_key, state,
};
use rchat_settings::{Kind, Preset, Scope};

fn plain(text: &str) -> bool {
    text.bytes().all(|b| (b' '..=b'~').contains(&b)) && !text.contains('!')
}

#[test]
fn every_item_keeps_the_rules_of_the_registry() {
    let mut keys = BTreeSet::new();
    let mut envs = BTreeSet::new();
    for f in ALL {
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
        assert!(keys.insert(key), "{key} twice");
        assert!(
            key.len() <= 32
                && key.starts_with(|c: char| c.is_ascii_lowercase())
                && key
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
            "{key}"
        );
        if let Some(site) = site {
            assert_eq!(
                site.setting.key,
                Some(key),
                "{key} is its site switch's key"
            );
            assert!(envs.insert(site.env()), "{key}");
        }
        let lower = server.exists() || channel.exists();
        assert!(
            !channel.exists() || server.exists(),
            "{key}: channel needs server"
        );
        assert_eq!(place_group.is_some(), lower, "{key}: place group");
        assert!(!lower || off_line.is_some(), "{key}: says what off means");
        assert!(
            !matches!(dms, Dms::Site) || site.is_some(),
            "{key}: DMs need a site level"
        );
        assert!(
            !text_only || channel.exists(),
            "{key}: text only needs a channel level"
        );
        if let Some(parent) = parent {
            assert!(by_key(parent.key).is_some(), "{key}: parent registered");
            assert!(parent.parent.is_none(), "{key}: one level of parents");
        }
        assert!(GROUPS.contains(&site_group), "{key}: {site_group}");
        let noun = match subject {
            rchat_settings::features::Subject::One(t)
            | rchat_settings::features::Subject::Many(t) => t,
        };
        for text in [label, line, noun]
            .into_iter()
            .chain(off_line)
            .chain(keywords.iter().copied())
        {
            assert!(!text.is_empty() && plain(text), "{key}: {text:?}");
        }
        assert!(
            !p2p_site || site.is_some(),
            "{key}: a P2P site rule needs a site switch"
        );
        if let P2p::Parts(parts) = p2p {
            assert!(!parts.is_empty(), "{key}");
        }
    }
}

/// The live on/off settings that are not features people use.
const NOT_FEATURES: &[&str] = &[
    "profanity_filter",
    "profanity_strict_file_names",
    "pow_exempt_sso",
    "pow_page_bind_address",
    "pow_signin",
    "push_allow_previews",
    "push_mobile",
    "push_peer_wakes",
    // Only the site operator can schedule tiers for IPFS files.
    "filecoin",
    // Transport admission for paired devices is private. Per-server access
    // is read from the mesh policy instead of the feature-row hierarchy.
    "mesh",
    "mesh_uplink",
];

#[test]
fn every_live_switch_is_a_feature() {
    let live: BTreeSet<&str> = rchat_settings::ALL
        .iter()
        .filter(|s| s.scope == Scope::Live && s.kind == Kind::Switch)
        .filter_map(|s| s.key)
        .filter(|k| !NOT_FEATURES.contains(k))
        .collect();
    let sited: BTreeSet<&str> = ALL
        .iter()
        .filter(|f| f.site.is_some())
        .map(|f| f.key)
        .collect();
    assert_eq!(live, sited);
}

#[test]
fn every_existing_switch_keeps_its_key_env_and_default() {
    let table: Vec<(&str, &str, bool)> = ALL
        .iter()
        .filter_map(|f| {
            let s = f.site?;
            let on = match s.setting.default {
                Preset::On => true,
                Preset::Off => false,
                other => panic!("{}: {other:?}", f.key),
            };
            Some((f.key, s.env(), on))
        })
        .collect();
    assert_eq!(
        table,
        [
            ("password_login", "AUTH_PASSWORD_LOGIN", true),
            ("vanity_links", "FEATURE_VANITY_LINKS", true),
            ("guests_enabled", "GUESTS_ENABLED", true),
            ("guest_chat_enabled", "GUEST_CHAT_ENABLED", false),
            ("guest_voice_enabled", "GUEST_VOICE_ENABLED", false),
            ("display_names", "FEATURE_DISPLAY_NAMES", true),
            ("onboarding", "FEATURE_ONBOARDING", true),
            ("backup_phrase", "FEATURE_BACKUP_PHRASE", true),
            ("two_factor", "FEATURE_TWO_FACTOR", true),
            ("oauth_provider", "FEATURE_OAUTH_PROVIDER", true),
            ("application_admin_scope", "APP_ADMIN_SCOPE", false),
            (
                "application_encrypted_access",
                "APP_ENCRYPTED_ACCESS",
                false
            ),
            (
                "application_metadata_documents",
                "APP_METADATA_DOCUMENTS",
                false
            ),
            ("personal_tokens", "FEATURE_PERSONAL_TOKENS", true),
            (
                "personal_tokens_never_expire",
                "PERSONAL_TOKENS_NEVER_EXPIRE",
                true
            ),
            ("public_reading", "PUBLIC_READING", true),
            ("server_search", "SERVER_SEARCH", true),
            ("friend_requests", "FEATURE_FRIEND_REQUESTS", true),
            ("asset_uploads", "FEATURE_FILE_UPLOADS", true),
            ("p2p_attachments", "P2P_ATTACHMENTS", true),
            ("asset_previews", "FEATURE_LINK_PREVIEWS", true),
            ("outgoing_webhooks", "OUTGOING_WEBHOOKS", false),
            ("incoming_webhooks", "FEATURE_INCOMING_WEBHOOKS", true),
            ("calls", "FEATURE_CALLS", true),
            ("sfu", "FEATURE_SFU", false),
            ("p2p", "FEATURE_P2P", true),
            ("p2p_listings", "FEATURE_P2P_LISTINGS", false),
            ("p2p_backup", "FEATURE_P2P_BACKUP", true),
            ("server_reports", "FEATURE_SERVER_REPORTS", true),
            ("instance_reports", "FEATURE_INSTANCE_REPORTS", true),
            ("widgets", "WIDGETS", true),
            ("widget_chat", "FEATURE_WIDGET_CHAT", true),
            ("widget_read_links", "FEATURE_WIDGET_READ_LINKS", true),
            ("widget_bridge", "WIDGET_BRIDGE", false),
            ("e2ee", "E2EE", false),
            ("e2ee_compliance", "E2EE_COMPLIANCE", false),
            (
                "client_other_instances",
                "FEATURE_CLIENT_OTHER_INSTANCES",
                true
            ),
            ("server_profiles", "FEATURE_SERVER_PROFILES", true),
            ("docs", "FEATURE_DOCS", true),
            ("bulk", "FEATURE_BULK", true),
            ("scheduled_messages", "FEATURE_SCHEDULED_MESSAGES", true),
            ("interactive_docs", "FEATURE_INTERACTIVE_DOCS", true),
            ("member_lists", "FEATURE_MEMBER_LISTS", true),
            ("profile_pictures", "FEATURE_PROFILE_PICTURES", true),
            (
                "animated_profile_pictures",
                "FEATURE_ANIMATED_PROFILE_PICTURES",
                true
            ),
            ("gifs", "FEATURE_GIFS", false),
            ("custom_embeds", "FEATURE_CUSTOM_EMBEDS", true),
            ("threads", "FEATURE_THREADS", true),
            ("dm_threads", "FEATURE_DM_THREADS", true),
            ("replies", "FEATURE_REPLIES", true),
            ("forwarding", "FEATURE_FORWARDING", true),
            ("reactions", "FEATURE_REACTIONS", true),
            ("pins", "FEATURE_PINS", true),
            ("polls", "FEATURE_POLLS", true),
            ("mention_everyone", "FEATURE_MENTION_EVERYONE", true),
            ("edits", "FEATURE_EDITS", true),
            ("typing", "FEATURE_TYPING", true),
            ("video", "FEATURE_VIDEO", true),
            ("screen_share", "FEATURE_SCREEN_SHARE", true),
            ("message_search", "FEATURE_MESSAGE_SEARCH", true),
            ("push", "FEATURE_PUSH", true),
            ("following", "FEATURE_FOLLOWING", true),
            ("server_onboarding", "FEATURE_SERVER_ONBOARDING", true),
            ("automations", "FEATURE_AUTOMATIONS", true),
            ("workspace_apps", "FEATURE_WORKSPACE_APPS", true),
            ("app_links", "FEATURE_APP_LINKS", false),
            ("apps_remote", "FEATURE_APPS_REMOTE", false),
            ("room_events", "FEATURE_ROOM_EVENTS", true),
            ("reminders", "FEATURE_REMINDERS", true),
            ("fun_effects", "FEATURE_FUN_EFFECTS", true),
            ("device_move", "FEATURE_DEVICE_MOVE", true),
            ("pow", "FEATURE_POW", true),
            ("pow_pages", "FEATURE_POW_PAGES", false),
            ("fed", "FEATURE_FED", true),
            ("fed_allowlist", "FEATURE_FED_ALLOWLIST", false),
            ("fed_invites", "FEATURE_FED_INVITES", true),
            ("fed_profiles", "FEATURE_FED_PROFILES", true),
            ("fed_reports", "FEATURE_FED_REPORTS", true),
            ("fed_directory", "FEATURE_FED_DIRECTORY", true),
            ("profile_posts", "FEATURE_PROFILE_POSTS", true),
            ("guest_posts", "FEATURE_GUEST_POSTS", true),
            ("public_posts", "FEATURE_PUBLIC_POSTS", true),
            ("post_media", "FEATURE_POST_MEDIA", true),
            ("post_rss", "FEATURE_POST_RSS", true),
            ("post_follows", "FEATURE_POST_FOLLOWS", true),
            ("post_replies", "FEATURE_POST_REPLIES", true),
            ("post_boosts", "FEATURE_POST_BOOSTS", true),
            ("post_favorites", "FEATURE_POST_FAVORITES", true),
            ("social_feed", "FEATURE_SOCIAL_FEED", true),
            ("social_ranking", "FEATURE_SOCIAL_RANKING", true),
            ("recommendations", "FEATURE_RECOMMENDATIONS", true),
            ("activitypub", "FEATURE_ACTIVITYPUB", false),
            ("post_video", "FEATURE_POST_VIDEO", true),
            ("post_audio", "FEATURE_POST_AUDIO", true),
            ("post_tags", "FEATURE_POST_TAGS", true),
            ("post_search", "FEATURE_POST_SEARCH", true),
            ("post_polls", "FEATURE_POST_POLLS", true),
            ("post_notices", "FEATURE_POST_NOTICES", true),
            ("post_bookmarks", "FEATURE_POST_BOOKMARKS", true),
        ]
    );
}

#[test]
fn hosted_social_features_need_site_approval_and_keep_their_own_choices() {
    use rchat_settings::admin::{Place, ROWS, View};
    use rchat_settings::features::{self as f, Switch};

    let allow = vec![Choice::On; ALL.len()];
    let posts = Some(&f::PROFILE_POSTS);
    let feed = Some(&f::SOCIAL_FEED);
    let media = Some(&f::POST_MEDIA);
    for (feature, parent) in [
        (f::ProfilePosts::ITEM, None),
        (f::GuestPosts::ITEM, Some(&f::GUESTS)),
        (f::PublicPosts::ITEM, posts),
        (f::PostMedia::ITEM, None),
        (f::PostRss::ITEM, posts),
        (f::PostFollows::ITEM, posts),
        (f::PostReplies::ITEM, posts),
        (f::PostBoosts::ITEM, posts),
        (f::PostFavorites::ITEM, posts),
        (f::SocialFeed::ITEM, None),
        (f::SocialRanking::ITEM, feed),
        (f::Recommendations::ITEM, feed),
        (f::Activitypub::ITEM, None),
        (f::PostVideo::ITEM, media),
        (f::PostAudio::ITEM, media),
        (f::PostTags::ITEM, posts),
        (f::PostSearch::ITEM, posts),
        (f::PostPolls::ITEM, posts),
        (f::PostNotices::ITEM, posts),
        (f::PostBookmarks::ITEM, posts),
    ] {
        let key = feature.key;
        let setting = &feature.site.expect("site control").setting;
        assert_eq!(setting.scope, Scope::Live, "{key}");
        assert!(setting.public, "{key}");
        assert_eq!(feature.parent, parent, "{key}");
        assert!(
            !feature.server.exists() && !feature.channel.exists(),
            "{key}"
        );
        assert_eq!(feature.dms, Dms::No, "{key}");
        assert_eq!(feature.p2p, P2p::No, "{key}");
        assert!(!feature.p2p_site, "{key}");
        // Older instances already offered profile posts, images, RSS and a
        // following timeline. Never assume they support the new interactions.
        assert_eq!(
            feature.before,
            matches!(
                key,
                "profile_posts"
                    | "guest_posts"
                    | "public_posts"
                    | "post_media"
                    | "post_rss"
                    | "post_follows"
                    | "social_feed"
            ),
            "{key}"
        );
        let row = ROWS
            .iter()
            .find(|row| row.setting == setting)
            .expect("admin row");
        assert!(matches!(row.view, View::Switch { .. }), "{key}");
        assert!(
            matches!(row.place, Place::Features { group, under }
            if group == feature.site_group && under == parent.map(|p| p.key)),
            "{key}"
        );

        // Even explicit approvals below the site cannot lift a site restriction.
        let decide = |site: &[Choice]| {
            state(
                feature,
                &Levels {
                    site,
                    server: Some(&allow),
                    channel: Some(&allow),
                    text_only: false,
                },
            )
        };
        assert_eq!(decide(&[]).is_on(), key != "activitypub", "{key}");
        let mut site = allow.clone();
        site[feature.ordinal()] = Choice::Off;
        assert_eq!(
            decide(&site),
            State::Off {
                at: OffAt::Site,
                why: Why::Switch
            },
            "{key}"
        );
        site[feature.ordinal()] = Choice::On;
        if let Some(parent) = parent {
            site[parent.ordinal()] = Choice::Off;
            assert_eq!(
                decide(&site),
                State::Off {
                    at: OffAt::Site,
                    why: Why::Parent(parent)
                },
                "{key}"
            );
            site[parent.ordinal()] = Choice::On;
        }
        assert_eq!(decide(&site), State::On, "{key}");
    }
}

#[test]
fn social_consent_and_feed_preferences_are_never_site_controls() {
    for key in [
        "activitypub_publish",
        "activitypub_receive",
        "recommend_posts",
        "chronological",
    ] {
        assert!(by_key(key).is_none(), "{key}");
        assert!(
            rchat_settings::ALL.iter().all(|s| s.key != Some(key)),
            "{key}"
        );
    }
}

#[test]
fn the_instance_protocol_gates_each_service_without_changing_its_choice() {
    let mut site = vec![Choice::Unset; ALL.len()];
    let protocol = by_key("fed").expect("instance protocol");
    let reports = by_key("fed_reports").expect("incoming reports");
    site[reports.ordinal()] = Choice::Off;
    for enabled in [true, false, true] {
        site[protocol.ordinal()] = Choice::of(enabled);
        let levels = Levels {
            site: &site,
            server: None,
            channel: None,
            text_only: false,
        };
        for key in ["fed_invites", "fed_profiles", "fed_directory"] {
            let service = by_key(key).expect("service");
            assert_eq!(state(service, &levels).is_on(), enabled, "{key}");
        }
        assert!(!state(reports, &levels).is_on());
    }
}

const CASES: &str = "../../assets/feature_cases.json";

fn choices(sent: &serde_json::Value) -> Option<Vec<Choice>> {
    let sent = sent.as_object()?;
    let mut out = vec![Choice::Unset; ALL.len()];
    for (key, on) in sent {
        if let Some(f) = by_key(key) {
            out[f.ordinal()] = Choice::of(on.as_bool().expect("a boolean"));
        }
    }
    Some(out)
}

/// A state as the cases write it: `on`, or `off <site|server|channel> <switch|parent|text_only>`.
fn written(s: State) -> String {
    match s {
        State::On => "on".to_string(),
        State::Off { at, why } => {
            let at = match at {
                OffAt::Site => "site",
                OffAt::Server => "server",
                OffAt::Channel => "channel",
            };
            let why = match why {
                Why::Switch => "switch",
                Why::Parent(_) => "parent",
                Why::TextOnly => "text_only",
            };
            format!("off {at} {why}")
        }
    }
}

#[test]
fn the_feature_cases_hold() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(CASES);
    let cases: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("read cases")).expect("json");
    let cases = cases.as_array().expect("a list");
    assert!(cases.len() >= 6);
    let mut names = BTreeSet::new();
    for c in cases {
        let name = c["name"].as_str().expect("name");
        assert!(names.insert(name), "{name} twice");
        let site = choices(&c["site"]).expect("site choices");
        let server = choices(&c["server"]);
        let channel = choices(&c["channel"]);
        let levels = Levels {
            site: &site,
            server: server.as_deref(),
            channel: channel.as_deref(),
            text_only: c["text_only"].as_bool().unwrap_or(false),
        };
        let want: BTreeMap<&str, &str> = c["want"]
            .as_object()
            .expect("want")
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().expect("a state")))
            .collect();
        assert!(!want.is_empty(), "{name}");
        for (key, state_text) in want {
            let f = by_key(key).unwrap_or_else(|| panic!("{name}: {key}"));
            assert_eq!(
                (name, key, written(state(f, &levels))),
                (name, key, state_text.to_string())
            );
        }
    }
}
