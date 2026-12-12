use rchat_access_policy::admins::grants_admin;
use rchat_access_policy::decide::{Action, Join, JoinCause, List, Refusal, Relationship};
use rchat_access_policy::resolve::{Exceptions, Servers};
use rchat_access_policy::{Effective, Profile, Rows, Site};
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
        expected.extend(decode::<Rows>(&case["changed"]));
        assert_eq!(actual, expected, "{}", case["name"]);
        for key in expected.keys() {
            let origin = p.origin(key).unwrap();
            let source = case["sources"][key].as_str().unwrap_or("default");
            assert_eq!(json!(origin.source), source, "{key}");
            assert_eq!(
                origin.capped,
                case["capped"].as_array().unwrap().contains(&json!(key)),
                "{key}"
            );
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
    use rchat_access_policy::{Limit, Switch};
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
    use rchat_access_policy::{Switch, decide::Reason};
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
