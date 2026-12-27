use super::*;
use crate::{
    api::{
        access_profiles,
        test_util::{done, temp_state_env},
    },
    clock::Clock,
    infrastructure::domains::{self, Domains},
    instance::Instance,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    routing::get,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use tower::ServiceExt;

const PRIMARY: &str = "https://chat.example";
const FILE: &str = r#"
version = 1
[settings]
profile_visibility = "everyone"
[profiles.ceiling]
name = "Ceiling"
calls = false
e2ee = false
guest_posts = false
post_video = false
activitypub = true
profile_visibility = "shared"
letters_remote = "listed"
message_chars = 123
servers_per_account = 1
session_idle_secs = 300
[domains.students]
host = "students.example"
cap_profile = "ceiling"
sso_providers = []
"#;

async fn fixture(tag: &str) -> (AppState, std::path::PathBuf) {
    let (mut state, path) =
        temp_state_env(tag, &[("PUBLIC_URL", PRIMARY), ("RCHAT_CONFIG_TOML", FILE)]).await;
    state.clock = Clock::fixed(db::now());
    state.instance = Instance::ephemeral_at(PRIMARY);
    state.domains = Domains::load(&state, None).await.unwrap();
    db::NewUser::plain("alice").add(&state.db).await;
    db::NewUser::plain("bob").add(&state.db).await;
    for (raw, host) in [("capped", "students.example"), ("regular", "chat.example")] {
        let key = db::secret_key(raw);
        sqlx::query(
            "INSERT INTO tokens(token,username,created_at,session_id) VALUES($1,'alice',$2,$3)",
        )
        .bind(&key)
        .bind(state.clock.unix())
        .bind(format!("handle-{raw}"))
        .execute(&state.db)
        .await
        .unwrap();
        sqlx::query("INSERT INTO domain_sessions(token,domain_id) SELECT $1,id FROM site_domains WHERE host=$2")
            .bind(&key).bind(host).execute(&state.db).await.unwrap();
    }
    (state, path)
}

async fn get_json(app: &Router, host: &str, path: &str, token: Option<&str>) -> Value {
    let mut req = Request::builder().uri(path).header("host", host);
    if let Some(raw) = token {
        req = req.header("authorization", format!("Bearer {raw}"));
    }
    let res = app
        .clone()
        .oneshot(req.body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    serde_json::from_slice(&to_bytes(res.into_body(), 1_000_000).await.unwrap()).unwrap()
}

#[tokio::test]
async fn caps_follow_the_issued_session_and_do_not_pollute_other_views() {
    let (state, path) = fixture("domain_cap_http").await;
    let app = Router::new()
        .route("/api/v1/me/policy", get(access_profiles::account_policy))
        .route("/api/v1/settings", get(api::admin::get_settings))
        .with_state(state.clone())
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            domains::bind,
        ));
    let policy = "/api/v1/me/policy";
    let settings = "/api/v1/settings";
    let (capped, primary) = tokio::join!(
        get_json(&app, "chat.example", policy, Some("capped")),
        get_json(&app, "students.example", policy, Some("regular")),
    );
    assert_eq!(capped["values"]["calls"], false);
    assert_eq!(capped["values"]["guest_posts"], false);
    assert_eq!(capped["values"]["post_video"], false);
    assert_eq!(capped["values"]["activitypub"], false);
    assert_eq!(capped["values"]["message_chars"], 123);
    assert_eq!(capped["values"]["profile_visibility"], "shared");
    assert_eq!(capped["values"]["session_idle_secs"], 300);
    assert_eq!(primary["values"]["calls"], true);
    assert_eq!(primary["values"]["guest_posts"], true);
    assert_eq!(primary["values"]["post_video"], true);
    assert_eq!(primary["values"]["profile_visibility"], "everyone");
    assert_ne!(primary["values"]["message_chars"], 123);
    let local = get_json(&app, "chat.example", settings, Some("capped")).await;
    assert_eq!(local["calls"], false);
    assert_eq!(local["guest_posts"], false);
    assert_eq!(local["post_video"], false);
    assert_eq!(local["activitypub"], false);
    let anonymous = get_json(&app, "students.example", settings, None).await;
    assert_eq!(anonymous["calls"], true);
    assert_eq!(anonymous["guest_posts"], true);
    assert_eq!(
        get_json(&app, "chat.example", settings, Some("regular")).await["calls"],
        true
    );
    assert!(!bound());
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn live_social_caps_restrict_the_session_without_changing_another_author() {
    let (state, path) = fixture("domain_social_policy").await;
    socket(async {
        let alice = api::user_for_token(&state, "capped").await.unwrap().unwrap();
        let mut settings = Settings {
            profile_posts: true,
            guests_enabled: true,
            guest_posts: true,
            public_posts: true,
            post_video: true,
            post_media: true,
            post_polls: true,
            ..Settings::DENY
        };
        let mut tx = db::begin_write(&state.db).await.unwrap();
        sqlx::query(
            "INSERT INTO user_policy(uid,key,value,set_at) VALUES
                 ($1,'guest_posts','true',1),($1,'activitypub','true',1),($1,'post_polls','false',1)",
        )
        .bind(alice.uid)
        .execute(&mut *tx)
        .await
        .unwrap();
        let viewer = access_profiles::policy_in(&mut tx, "alice", &settings, None)
            .await
            .unwrap();
        let author = access_profiles::policy_in(&mut tx, "bob", &settings, None)
            .await
            .unwrap();
        for flag in [Switch::GuestPosts, Switch::PostVideo, Switch::PostPolls] {
            assert!(!viewer.enabled(flag));
            assert!(author.enabled(flag));
            assert!(
                !access_profiles::enabled_in(&mut tx, "alice", flag, true)
                    .await
                    .unwrap()
            );
        }
        assert!(viewer.enabled(Switch::ProfilePosts));
        assert!(viewer.enabled(Switch::PostMedia));
        assert!(!viewer.enabled(Switch::Activitypub));
        assert!(!author.enabled(Switch::Activitypub));
        // The existing transaction sees changes without a new session, cache
        // refresh or a second connection. Consent remains a separate decision.
        sqlx::query(
            "UPDATE profile_values SET value=CASE key WHEN 'guest_posts' THEN 'true' ELSE 'false' END
             WHERE key IN ('guest_posts','activitypub') AND profile_id=(
                SELECT cap_profile_id FROM site_domains WHERE host='students.example')",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        settings.activitypub = true;
        let next = access_profiles::policy_in(&mut tx, "alice", &settings, None)
            .await
            .unwrap();
        assert!(next.enabled(Switch::GuestPosts));
        assert!(!next.enabled(Switch::PostVideo));
        assert!(!next.enabled(Switch::PostPolls));
        assert!(!next.enabled(Switch::Activitypub));
        tx.rollback().await.unwrap();
    })
    .await;
    done(state, path).await;
}

#[test]
fn every_public_cap_projects_its_own_switch_without_reopening_a_site_denial() {
    for &flag in Switch::ALL {
        let spec = flag.spec();
        let mut values = json!(Settings::DENY);
        if spec.class != Class::Cap || values.get(spec.key).is_none() {
            continue;
        }
        let mut rules = Rules::default();
        rules.read(spec.key, "true").unwrap();
        let mut denied = Settings::DENY;
        rules.public(&mut denied);
        assert_eq!(json!(denied)[spec.key], false, "{}", spec.key);
        values[spec.key] = json!(true);
        let mut open: Settings = serde_json::from_value(values).unwrap();
        rules.public(&mut open);
        assert_eq!(json!(open)[spec.key], true, "{}", spec.key);
        rules.read(spec.key, "false").unwrap();
        rules.public(&mut open);
        assert_eq!(json!(open)[spec.key], false, "{}", spec.key);
    }
}

#[tokio::test]
async fn hidden_profile_and_unknown_name_get_the_same_response_for_a_capped_session() {
    use api::access::{Caller, Proof, resolve_user, seen_among};
    let (state, path) = fixture("domain_cap_visibility").await;
    for (token, visible) in [("capped", false), ("regular", true)] {
        socket(async {
            let alice = api::user_for_token(&state, token).await.unwrap().unwrap();
            let caller = Caller {
                user: Some(&alice),
                proof: &Proof::none(),
                server: None,
                badge: None,
            };
            let names = ["alice".into(), "bob".into(), "absent".into()];
            let seen = seen_among(&state, &caller, &names).await.unwrap();
            assert!(seen.contains_key("alice"));
            assert_eq!(seen.contains_key("bob"), visible);
            assert!(!seen.contains_key("absent"));
            for name in ["bob", "absent"] {
                let result = resolve_user(&state, &caller, name).await;
                if visible && name == "bob" {
                    assert!(result.is_ok());
                } else {
                    let refusal = result.err().unwrap();
                    assert_eq!(refusal.status(), StatusCode::NOT_FOUND);
                    assert_eq!(refusal.error(), api::access::NOT_FOUND);
                    assert!(refusal.reason().is_none());
                }
            }
        })
        .await;
    }
    done(state, path).await;
}

#[tokio::test]
async fn socket_rules_are_live_and_only_constrain_the_authenticated_owner() {
    let (state, path) = fixture("domain_cap_socket").await;
    socket(check_socket(&state)).await;
    assert!(!bound());
    done(state, path).await;
}

async fn check_socket(state: &AppState) {
    let db = &state.db;
    let alice = api::user_for_token(state, "capped").await.unwrap().unwrap();
    let flag = Switch::Calls;
    let denied = access_profiles::for_caller(
        db,
        "alice",
        flag,
        true,
        &rchat_settings::items::FEATURE_CALLS,
    )
    .await
    .unwrap_err();
    assert_eq!(
        denied.error(),
        "Turned off for accounts on students.example."
    );
    assert_eq!(denied.status(), StatusCode::NOT_FOUND);
    assert!(
        access_profiles::enabled(db, "bob", flag, true)
            .await
            .unwrap()
    );
    assert!(message(flag.spec().key).is_none());
    assert_eq!(visibility(db, Some(&alice)).await.unwrap(), Level::Shared);
    assert_eq!(visibility(db, None).await.unwrap(), Level::Everyone);
    assert!(encryption(db, "alice").await.is_err());
    for (site, expected) in [(200, 123), (40, 40)] {
        let mut conn = db.acquire().await.unwrap();
        let n = access_profiles::account_limit(&mut conn, "alice", Limit::Message, site)
            .await
            .unwrap();
        assert_eq!(n, expected);
    }
    sqlx::query(
        "UPDATE profile_values SET value='true' WHERE key='calls'
        AND profile_id=(SELECT cap_profile_id FROM site_domains WHERE host='students.example')",
    )
    .execute(db)
    .await
    .unwrap();
    assert!(
        access_profiles::enabled(db, "alice", flag, true)
            .await
            .unwrap()
    );
    assert!(
        !access_profiles::enabled(db, "alice", flag, false)
            .await
            .unwrap()
    );
    state.clock.advance(300);
    let capped = db::secret_key("capped");
    assert!(api::session_domain(state, &capped).await.unwrap().is_some());
    state.clock.advance(1);
    assert!(api::session_domain(state, &capped).await.unwrap().is_none());
    assert!(
        api::session_domain(state, &db::secret_key("regular"))
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn unrelated_lookup_cannot_bind_a_bearer_and_a_handle_uses_its_own_domain() {
    let (state, path) = fixture("domain_cap_handles").await;
    let expected = Credential::Bearer(db::secret_key("regular"));
    ACTIVE
        .scope(Context::new(expected), async {
            let capped = api::session_domain(&state, &db::secret_key("capped"))
                .await
                .unwrap();
            assert!(capped.is_some());
            assert!(!bound());
            assert!(message("calls").is_none());
            let primary = api::session_domain(&state, &db::secret_key("regular"))
                .await
                .unwrap();
            assert_ne!(capped, primary);
            assert_eq!(domain_of("alice"), primary);
        })
        .await;
    for credential in [Credential::Media, Credential::Socket] {
        ACTIVE
            .scope(Context::new(credential), async {
                let user = api::user_for_handle(&state, "handle-capped")
                    .await
                    .unwrap()
                    .unwrap();
                let allowed =
                    access_profiles::enabled(&state.db, &user.username, Switch::Calls, true)
                        .await
                        .unwrap();
                assert!(!allowed);
            })
            .await;
    }
    done(state, path).await;
}

#[tokio::test]
async fn cap_round_trips_by_key_and_invalid_references_fail_closed() {
    #[derive(serde::Deserialize)]
    struct Export {
        domains: BTreeMap<String, domains::DomainConfig>,
    }
    let (state, path) = fixture("domain_cap_file").await;
    let mut conn = state.db.acquire().await.unwrap();
    let (domain, cap): (i64, i64) =
        sqlx::query_as("SELECT id,cap_profile_id FROM site_domains WHERE host='students.example'")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
    let mut raw = String::new();
    domains::export_file(
        &mut conn,
        &BTreeMap::from([(cap, "ceiling".into())]),
        &mut raw,
    )
    .await
    .unwrap();
    let export: Export = toml::from_str(&raw).unwrap();
    assert_eq!(
        export.domains["students"].cap_profile.as_deref(),
        Some("ceiling")
    );
    let ids = BTreeMap::from([("ceiling".into(), cap)]);
    let now = state.clock.unix();
    assert!(
        retained(&mut conn, Some("chat.example"))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        retained(&mut conn, Some("students.example")).await.unwrap(),
        BTreeSet::from([cap])
    );
    assert!(
        !domains::apply_file(&mut conn, &export.domains, &ids, now, Some("chat.example"))
            .await
            .unwrap()
    );
    assert!(
        domains::apply_file(
            &mut conn,
            &export.domains,
            &BTreeMap::new(),
            now,
            Some("chat.example")
        )
        .await
        .is_err()
    );
    ACTIVE
        .scope(Context::new(Credential::Media), async {
            registering(Some(domain));
            let mut initial = vec!["first".into(), "second".into()];
            limit_initial_joins(&mut conn, &mut initial).await.unwrap();
            assert_eq!(initial, ["first"]);
            assert!(!bound());
        })
        .await;
    assert!(in_use(&mut conn, cap).await.unwrap());
    let mut cleared: Export = toml::from_str(&raw).unwrap();
    cleared.domains.get_mut("students").unwrap().cap_profile = None;
    assert!(
        domains::apply_file(&mut conn, &cleared.domains, &ids, now, Some("chat.example"))
            .await
            .unwrap()
    );
    assert!(!in_use(&mut conn, cap).await.unwrap());
    assert!(!load(&mut conn, domain).await.unwrap().closes(Switch::Calls));
    assert!(
        domains::apply_file(&mut conn, &export.domains, &ids, now, Some("chat.example"))
            .await
            .unwrap()
    );
    assert!(load(&mut conn, domain).await.unwrap().closes(Switch::Calls));
    sqlx::query("UPDATE profiles SET archived_at=$1 WHERE id=$2")
        .bind(now)
        .bind(cap)
        .execute(&mut *conn)
        .await
        .unwrap();
    assert!(
        domains::apply_file(&mut conn, &export.domains, &ids, now, Some("chat.example"))
            .await
            .is_err()
    );
    assert!(load(&mut conn, domain).await.is_err());
    drop(conn);
    assert!(
        api::session_domain(&state, &db::secret_key("capped"))
            .await
            .unwrap()
            .is_none()
    );
    done(state, path).await;
}

#[test]
fn cap_cannot_widen_account_rules_or_edit_exceptions() {
    let mut cap = Rules::default();
    cap.read(Switch::Calls.spec().key, "false").unwrap();
    cap.read(Switch::P2p.spec().key, "true").unwrap();
    cap.read("profile_visibility", r#""shared""#).unwrap();
    cap.read("letters_remote", r#""listed""#).unwrap();
    cap.read("servers_per_account", "7").unwrap();
    let profile = Rows::from([
        (Switch::P2p.spec().key.into(), json!(false)),
        ("profile_visibility".into(), json!("everyone")),
        ("servers_per_account".into(), json!(2)),
    ]);
    let exceptions = Rows::from([
        (Switch::Calls.spec().key.into(), json!(true)),
        ("letters_remote".into(), json!("off")),
    ]);
    let layer = cap.combine(&Rows::new(), &profile, &exceptions).unwrap();
    assert_eq!(layer[Switch::Calls.spec().key], false);
    assert_eq!(exceptions[Switch::Calls.spec().key], true);
    assert!(!layer.contains_key(Switch::P2p.spec().key));
    assert_eq!(layer["letters_remote"], "off");
    assert_eq!(layer["profile_visibility"], "shared");
    assert_eq!(layer["servers_per_account"], 2);
    assert_eq!(cap.limit(Limit::Memberships, 0), 7);
    assert_eq!(cap.limit(Limit::Memberships, 1), 1);
}

#[test]
fn only_catalog_caps_can_close_switches_and_zero_keeps_its_field_semantics() {
    let mut cap = Rules::default();
    for &flag in Switch::ALL {
        cap.read(flag.spec().key, "false").unwrap();
        assert_eq!(
            cap.closes(flag),
            flag.spec().class == Class::Cap,
            "{flag:?}"
        );
    }
    cap.read("plugin_sync_kib", "0").unwrap();
    cap.read("letter_storage_mib", "0").unwrap();
    assert_eq!(cap.limit(Limit::PluginSync, 128), 0);
    assert_eq!(cap.limit(Limit::Letters, 128), 128);
    let mut settings = Settings {
        calls: true,
        e2ee: true,
        e2ee_compliance: true,
        two_factor: true,
        profile_visibility: Level::Friends,
        ..Settings::DENY
    };
    Rules::deny().public(&mut settings);
    assert!(!settings.calls && !settings.e2ee);
    assert!(settings.e2ee_compliance && settings.two_factor);
    assert!(!settings.guests_enabled && !settings.password_login && !settings.public_reading);
    assert_eq!(settings.profile_visibility, Level::Friends);
}

#[test]
fn ignores_account_controls_and_security_floors_but_rejects_invalid_caps() {
    let mut cap = Rules::default();
    for (key, value) in [
        (Switch::Uploads.spec().key, "false"),
        (Switch::PasswordLogin.spec().key, "true"),
        ("servers_scope", r#""listed""#),
        ("require_totp", "false"),
        ("session_idle_secs", "0"),
        ("servers_per_account", "0"),
    ] {
        cap.read(key, value).unwrap();
    }
    let empty = Rows::new();
    assert!(cap.combine(&empty, &empty, &empty).is_none());
    assert_eq!(cap.limit(Limit::SessionIdle, 600), 600);
    assert!(cap.read("session_idle_secs", "299").is_err());
    assert!(cap.read("profile_visibility", r#""invalid""#).is_err());
    assert!(cap.read(Switch::E2ee.spec().key, "1").is_err());
    assert!(cap.read("message_chars", "-1").is_err());
}
