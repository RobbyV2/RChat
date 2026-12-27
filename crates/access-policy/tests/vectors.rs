use rchat_access_policy::admins::grants_admin;
use rchat_access_policy::decide::{Action, Join, JoinCause, List, Refusal, Relationship};
use rchat_access_policy::resolve::{Exceptions, Servers};
use rchat_access_policy::{Effective, Profile, Rows, Site, Switch};
use rchat_identity::protections::Account;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn account(uid: i64) -> Account {
    Account {
        uid,
        is_site_admin: false,
        totp_on: false,
        phrase_set: false,
        temp: None,
        passwordless: false,
        sso: None,
    }
}

fn decode<T: DeserializeOwned>(v: &Value) -> T {
    serde_json::from_value(v.clone()).unwrap()
}

fn vectors() -> Value {
    serde_json::from_str(include_str!("vectors.json")).unwrap()
}

// The shared access vectors predate hosted social controls. Keep their
// original inputs and assert the additional settings and defaults here.
const SOCIAL_CAPS: &[(Switch, &str, bool)] = &[
    (Switch::ProfilePosts, "profile_posts", true),
    (Switch::GuestPosts, "guest_posts", true),
    (Switch::PublicPosts, "public_posts", true),
    (Switch::PostMedia, "post_media", true),
    (Switch::PostRss, "post_rss", true),
    (Switch::PostFollows, "post_follows", true),
    (Switch::PostReplies, "post_replies", true),
    (Switch::PostBoosts, "post_boosts", true),
    (Switch::PostFavorites, "post_favorites", true),
    (Switch::SocialFeed, "social_feed", true),
    (Switch::SocialRanking, "social_ranking", true),
    (Switch::Recommendations, "recommendations", true),
    (Switch::Activitypub, "activitypub", false),
    (Switch::PostVideo, "post_video", true),
    (Switch::PostAudio, "post_audio", true),
    (Switch::PostTags, "post_tags", true),
    (Switch::PostSearch, "post_search", true),
    (Switch::PostPolls, "post_polls", true),
    (Switch::PostNotices, "post_notices", true),
    (Switch::PostBookmarks, "post_bookmarks", true),
];

fn site(v: &Value) -> Site {
    let mut limits: Rows = decode(&v["instance"]["limits"]);
    // The shared cases use explicit high ceilings for the remaining limits.
    limits.extend(decode::<Rows>(&json!({
        "RELAY_USER_KIB_PER_SEC": 10485760,
        "SFU_USER_KIB_PER_SEC": 1048576,
        "P2P_BACKUP_MAX_MIB": 512,
        "REPORT_TARGETS_PER_DAY": 1000,
        "REPORT_MAX_PER_WEEK": 1000,
        "REPORT_FEEDBACK_PER_WEEK": 1000,
        "LOOKUP_LIST_PER_MINUTE": 10000,
        "LOOKUP_TYPEAHEAD_PER_MINUTE": 10000,
        "LOOKUP_SEARCH_PER_MINUTE": 1000,
        "LOOKUP_PROFILE_PER_MINUTE": 10000,
        "PLUGIN_SYNC_TOTAL_KIB": 1048576,
        "LETTER_STORAGE_MIB": 0
    })));
    Site {
        settings: decode(&v["instance"]["settings"]),
        limits,
        ..Site::default()
    }
}

fn policy(site: &Site, case: &Value, uid: i64) -> Effective {
    let profile: Option<Rows> = decode(&case["profile"]);
    let exceptions: Option<Rows> = decode(&case["exceptions"]);
    site.resolve(
        &account(uid),
        profile.as_ref().map_or(Profile::Default, Profile::Named),
        exceptions.as_ref().map(|values| Exceptions { uid, values }),
    )
}

#[test]
fn every_resolved_option_source_and_cap() {
    let v = vectors();
    let site = site(&v);
    for case in v["policies"].as_array().unwrap() {
        let p = policy(&site, case, 1);
        let mut actual = p.values();
        for (name, list) in [
            ("servers_auto_join", List::AutoJoin),
            ("servers_listed", List::Listed),
        ] {
            actual.insert(
                name.into(),
                json!(p.page(list, None, |_| Some((true, false))).items),
            );
        }
        let mut expected: Rows = decode(&v["baseline"]);
        let mut capped: std::collections::BTreeSet<String> = decode(&case["capped"]);
        for &(_, key, default) in SOCIAL_CAPS {
            expected.insert(key.into(), default.into());
            if !default {
                capped.insert(key.into());
            }
        }
        expected.extend(decode::<Rows>(&case["changed"]));
        assert_eq!(actual, expected, "{}", case["name"]);
        for key in expected.keys() {
            let origin = p.origin(key).unwrap();
            let source = case["sources"][key].as_str().unwrap_or("default");
            assert_eq!(json!(origin.source), source, "{key}");
            assert_eq!(origin.capped, capped.contains(key), "{key}");
        }
        assert_eq!(json!(p.warnings().len()), case["warnings"]);
    }
}

#[test]
fn join_matrix_and_both_sides_of_a_conversation() {
    let v = vectors();
    let site = site(&v);
    let a = policy(&site, &v["policies"][0], 1);
    let b = policy(&site, &v["policies"][1], 2);
    for case in v["join"].as_array().unwrap() {
        let target = Join {
            server: case["server"].as_str().unwrap(),
            cause: decode::<JoinCause>(&case["how"]),
            banned: case["banned"].as_bool().unwrap(),
            memberships: 0,
            members: 0,
            server_max: 0,
        };
        let outcome = match b.join(target) {
            Ok(_) => Value::Null,
            Err(Refusal::Banned) => json!("banned"),
            Err(Refusal::Hidden) => json!("hidden"),
            Err(Refusal::Denied(_)) => json!("no_joining"),
            Err(other) => panic!("{other:?}"),
        };
        assert_eq!(outcome, case["expect"]);
    }
    for case in v["read"].as_array().unwrap() {
        assert_eq!(
            b.can_read(
                case["server"].as_str().unwrap(),
                case["member"].as_bool().unwrap()
            ),
            case["expect"].is_null()
        );
    }
    for case in v["create"].as_array().unwrap() {
        let p = if case["values"] == "default" { &a } else { &b };
        assert_eq!(p.create(false, 0).is_ok(), case["expect"].is_null());
    }
    for (i, (caller, other)) in [(&b, &a), (&a, &b)].into_iter().enumerate() {
        let pair = Relationship {
            friends: false,
            shared_server: true,
        };
        for (name, action) in [("open", Action::OpenDm(pair)), ("write", Action::WriteDm)] {
            let refusal = caller.between(other, action).unwrap_err();
            assert_eq!(refusal.reason().is_some(), v["dm"][i][name] == "you");
        }
    }
    let members = Servers::from(["rchat".into(), "b-lobby".into(), "own".into()]);
    let plan = b.changes(
        &members,
        &Servers::new(),
        &Servers::from(["own".into()]),
        false,
    );
    assert_eq!(json!(plan.join), v["apply"]["join"]);
    assert_eq!(json!(plan.leave), v["apply"]["leave"]);
    assert_eq!(json!(plan.held), v["apply"]["held"]);
}

#[test]
fn only_host_access_bootstraps_a_closed_instance() {
    for case in vectors()["firstAdmin"].as_array().unwrap() {
        let actual = grants_admin(
            decode(&case["mode"]),
            decode(&case["path"]),
            decode(&case["before"]),
        );
        assert_eq!(json!(actual), case["expect"]);
    }
}

#[test]
fn malformed_rows_do_not_grant_access_shorten_sessions_or_remove_memberships() {
    use rchat_access_policy::Limit;
    let site = Site {
        limits: decode(&json!({"SESSION_IDLE_SECS": 999, "UPLOAD_BUDGET_MIB": 50})),
        ..Site::default()
    };
    let rows = decode(&json!({
        "servers_scope": "listed", "servers_listed": ["forbidden/key"],
        "server_creation": {"everyone": null}, "password_login": "true",
        "session_idle_secs": 100, "upload_budget_mib": "broken"
    }));
    let p = site.resolve(&account(1), Profile::Named(&rows), None);
    assert!(!p.enabled(Switch::PasswordLogin));
    assert_eq!(p.password_login().unwrap_err().reason(), None);
    assert!(p.create(true, 0).is_err());
    assert_eq!(p.limit(Limit::UploadBudget), 1);
    assert_eq!(p.limit(Limit::SessionIdle), 999);
    let current = Servers::from(["existing".into()]);
    let changes = p.changes(&current, &Servers::new(), &Servers::new(), false);
    assert!(changes.held && changes.leave.is_empty());
    let bad = site.resolve(
        &account(1),
        Profile::Default,
        Some(Exceptions {
            uid: 2,
            values: &rows,
        }),
    );
    assert!(!bad.can_read("existing", true));
    assert!(!bad.enabled(Switch::PasswordLogin));
    assert!(
        site.resolve(&account(1), Profile::Missing, None)
            .create(true, 0)
            .is_err()
    );
}

#[test]
fn hidden_servers_are_not_even_counted_and_the_site_cap_always_wins() {
    use rchat_access_policy::decide::Reason;
    let site = Site {
        settings: decode(&json!({"calls":false})),
        ..Site::default()
    };
    let row =
        decode(&json!({"calls":true,"servers_scope":"listed","servers_listed":["class","secret"]}));
    let p = site.resolve(&account(1), Profile::Named(&row), None);
    let page = p.page(List::Listed, None, |s| Some((s == "class", true)));
    assert_eq!(page.count, 1);
    assert_eq!(page.items, vec!["class"]);
    assert_eq!(
        p.require(Switch::Calls).unwrap_err().reason(),
        Some(Reason::OffSite { control: "calls" })
    );
    assert!(p.between(&p, Action::WriteDm).is_ok());
}

#[test]
fn social_controls_are_site_caps_and_cannot_set_personal_consent() {
    use rchat_access_policy::catalog::{Class, validate};
    use rchat_access_policy::decide::Reason;

    let who = account(7);
    let baseline = Site::default().resolve(&who, Profile::Default, None);
    for &(flag, key, default) in SOCIAL_CAPS {
        let spec = flag.spec();
        assert_eq!(spec.key, key);
        assert_eq!(spec.control, key);
        assert_eq!(spec.class, Class::Cap, "{key}");
        assert_eq!(baseline.enabled(flag), default, "{key}");
        assert_eq!(validate(key, &json!(true)), Some(Class::Cap));
        assert_eq!(validate(key, &json!("true")), None);
        let allow = Rows::from([(key.into(), json!(true))]);
        let deny = Rows::from([(key.into(), json!(false))]);
        let mut site = Site {
            settings: deny.clone(),
            defaults: allow.clone(),
            ..Site::default()
        };
        let disabled = site.resolve(
            &who,
            Profile::Named(&allow),
            Some(Exceptions {
                uid: who.uid,
                values: &allow,
            }),
        );
        assert!(!disabled.enabled(flag), "{key}");
        assert_eq!(
            disabled.require(flag).unwrap_err().reason(),
            Some(Reason::OffSite { control: key })
        );
        site.settings = allow.clone();
        let restricted = site.resolve(&who, Profile::Named(&deny), None);
        assert_eq!(
            restricted.require(flag).unwrap_err().reason(),
            Some(Reason::OffAccount { control: key })
        );
        let personal = site.resolve(
            &who,
            Profile::Named(&allow),
            Some(Exceptions {
                uid: who.uid,
                values: &deny,
            }),
        );
        assert!(!personal.enabled(flag), "{key}");
        assert!(site.resolve(&who, Profile::Default, None).enabled(flag));
        assert!(!site.resolve(&who, Profile::Missing, None).enabled(flag));
    }
    for key in [
        "activitypub_publish",
        "activitypub_receive",
        "recommend_posts",
        "chronological",
    ] {
        assert_eq!(validate(key, &json!(true)), None, "{key}");
    }
}

#[test]
fn protections_are_per_account_and_admin_changes_reread_the_target_and_actor() {
    use rchat_access_policy::admins::*;
    use rchat_identity::protections::Key;
    let site = Site {
        settings: decode(&json!({"protection_totp":"admins"})),
        ..Site::default()
    };
    let mut admin = account(1);
    admin.is_site_admin = true;
    let ordinary = account(2);
    let a = site.resolve(&admin, Profile::Default, None);
    let b = site.resolve(&ordinary, Profile::Default, None);
    assert!(a.required_protections().contains(&Key::Totp));
    assert!(!b.required_protections().contains(&Key::Totp));
    let principal = Principal {
        account: &admin,
        policy: &a,
        suspended: false,
        purging: false,
        has_password: true,
        sso_link: false,
        file_locked: false,
    };
    assert!(!principal.usable());
    let people = [principal];
    let locked = Locked {
        primary: &people,
        minimum: Minimum::One,
        exclusive: false,
    };
    assert!(matches!(
        locked.authorize(2, 1, Change::Grant, false, |_, _| unreachable!()),
        Err(Refused::Hidden)
    ));
    assert!(matches!(
        locked.authorize(1, 1, Change::Revoke, false, |_, _| false),
        Err(Refused::Reauthenticate)
    ));
    assert!(matches!(
        locked.authorize(1, 1, Change::Revoke, true, |_, _| true),
        Err(Refused::LastUsable)
    ));
}

#[test]
fn a_bulk_cursor_is_stable_and_each_cause_honors_room_limits() {
    use rchat_access_policy::decide::{Reason, bulk_steps};
    let accounts: Vec<i64> = (1..=201).collect();
    let servers = Servers::from(["class".into(), "lobby".into()]);
    let steps = bulk_steps(&accounts, &servers, 0).unwrap();
    assert_eq!(
        (steps.len(), steps[0].accounts.len(), steps[1].next),
        (2, 200, Some(200))
    );
    let rest = bulk_steps(&accounts, &servers, 200).unwrap();
    assert_eq!(rest[0].accounts, &[201]);
    let effective = Site::default().resolve(&account(1), Profile::Default, None);
    for case in vectors()["join"].as_array().unwrap() {
        let mut target = Join {
            server: "lobby",
            cause: decode(&case["how"]),
            banned: false,
            memberships: 1000,
            members: 10,
            server_max: 10,
        };
        assert!(matches!(
            effective.join(target),
            Err(Refusal::Denied(Reason::Limit { .. }))
        ));
        target.memberships = 0;
        assert!(matches!(
            effective.join(target),
            Err(Refusal::Denied(Reason::Capacity { .. }))
        ));
    }
}

#[test]
fn signon_keeps_an_existing_account_on_group_overflow() {
    use rchat_access_policy::signon::*;
    let rules = Rules {
        groups: vec![("class".into(), 2), ("staff".into(), 1)],
        unmatched: None,
    };
    let claim = Servers::from(["staff".into(), "class".into()]);
    assert_eq!(
        rules.reconcile(None, Claim::Complete(&claim), false, None),
        Decision::Assign {
            profile: 2,
            source: Source::SsoRule
        }
    );
    assert_eq!(
        rules.reconcile(Some(Source::Unassigned), Claim::Overage, false, None),
        Decision::KeepAndWarn
    );
    assert_eq!(
        rules.reconcile(None, Claim::Missing, false, None),
        Decision::Refuse
    );
    assert_eq!(
        rules.reconcile(Some(Source::Site), Claim::Missing, true, Some(Ok(1))),
        Decision::Pinned
    );
}

#[test]
fn the_catalog_validates_the_values_it_presents() {
    use rchat_access_policy::catalog::{Class, FLOORS, WORDS, validate};
    let effective = Site::default().resolve(&account(1), Profile::Default, None);
    for (key, value) in effective.values() {
        assert!(validate(&key, &value).is_some(), "{key} = {value}");
        assert_eq!(validate(&key, &Value::Null), None);
    }
    for key in FLOORS {
        assert_eq!(validate(key, &json!(true)), Some(Class::Floor));
    }
    for word in WORDS {
        for value in word.choices {
            assert_eq!(validate(word.key, &json!(value)), Some(word.class));
        }
        assert_eq!(validate(word.key, &json!("unknown")), None);
    }
    assert_eq!(validate("session_idle_secs", &json!(1)), None);
    assert_eq!(validate("upload_mib", &json!(-1)), None);
    assert_eq!(validate("password_login", &json!("true")), None);
    assert_eq!(validate("is_site_admin", &json!(true)), None);
}

#[test]
fn single_limit_paths_match_the_policy_and_zero_cannot_lift_a_report_cap() {
    use rchat_access_policy::Limit;
    for id in Limit::ALL {
        let spec = id.spec();
        for raw in [
            "null",
            "true",
            "-1",
            "0",
            "1",
            "299",
            "300",
            "1000",
            "3000000000",
        ] {
            let rows = Rows::from([(spec.key.into(), serde_json::from_str(raw).unwrap())]);
            let full = Site::default().resolve(&account(1), Profile::Named(&rows), None);
            assert_eq!(
                full.limit(*id),
                spec.for_account(Some(raw), spec.default),
                "{} = {raw}",
                spec.key
            );
        }
    }
    for id in [Limit::ReportTargets, Limit::ReportWeek, Limit::Feedback] {
        assert_eq!(id.spec().for_account(Some("0"), 10), 10);
        assert_eq!(id.spec().for_account(Some("3"), 0), 3);
        assert_eq!(id.spec().for_account(Some("not a number"), 10), 1);
    }
}

#[test]
fn name_joined_server_keys_survive_profile_and_exception_resolution() {
    let long = "é".repeat(100);
    let rows = decode(&json!({
        "servers_scope":"listed",
        "servers_listed":["class 7b", "a.b", long],
        "servers_auto_join":["class 7b"]
    }));
    let extra = decode(&json!({"servers_listed":["東京"]}));
    let policy = Site::default().resolve(
        &account(1),
        Profile::Named(&rows),
        Some(Exceptions {
            uid: 1,
            values: &extra,
        }),
    );
    assert!(policy.warnings().is_empty());
    for key in ["class 7b", "a.b", &long, "東京"] {
        assert!(policy.listed(key));
    }
    assert!(policy.auto_join().contains("class 7b"));
    for bad in [
        "",
        ".",
        "..",
        " room",
        "some/path",
        "line\nbreak",
        &"é".repeat(101),
    ] {
        assert!(!rchat_access_policy::resolve::valid_key(bad));
    }
}

#[test]
fn lowering_the_list_write_limit_does_not_grant_unlisted_server_access() {
    let servers = (0..201).map(|i| format!("class-{i}")).collect::<Vec<_>>();
    let rows = decode(
        &json!({"servers_scope":"listed","servers_listed":servers,"servers_auto_join":servers}),
    );
    let accepted = Site {
        limits: decode(&json!({"PROFILE_SERVERS_MAX":5000})),
        ..Site::default()
    }
    .resolve(&account(1), Profile::Named(&rows), None);
    assert!(accepted.listed("class-200"));
    assert!(!accepted.listed("unrelated"));
    assert_eq!(accepted.auto_join().len(), 201);
    let reduced = Site::default().resolve(&account(1), Profile::Named(&rows), None);
    assert!(!reduced.listed("unrelated"));
    assert!(!reduced.warnings().is_empty());
    assert!(
        reduced
            .changes(
                &Servers::from(["class-200".into()]),
                &Servers::new(),
                &Servers::new(),
                false
            )
            .held
    );
}
