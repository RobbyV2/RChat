use crate::api::SettingsExt as _;
use serde_json::json;

use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{
    AT, Answer, DEVICE_A, Served, Who, general, get, post, send, serve, sign_up, solved, turn_on,
};
use crate::state::AppState;

async fn started(tag: &str) -> (AppState, std::path::PathBuf, Served, Who, Who) {
    let (state, path) = temp_state(tag).await;
    let state = state.with_clock(crate::clock::Clock::fixed(AT));
    let served = serve(&state).await;
    let admin = Who::account("192.0.2.1", &sign_up(&served, "192.0.2.1", "root").await);
    let other = Who::account("192.0.2.2", &sign_up(&served, "192.0.2.2", "oak").await);
    (state, path, served, admin, other)
}

async fn patch(served: &Served, who: &Who, body: serde_json::Value) -> Answer {
    send(served, who, "PATCH", "/admin/pow", Some(body)).await
}

async fn audit(state: &AppState, action: &str) -> Vec<serde_json::Value> {
    use sqlx::Row;
    sqlx::query("SELECT detail FROM instance_audit WHERE action = $1 ORDER BY id")
        .bind(action)
        .fetch_all(&state.db)
        .await
        .expect("audit")
        .iter()
        .map(|r| serde_json::from_str(&r.get::<String, _>(0)).expect("json"))
        .collect()
}

#[tokio::test]
async fn only_the_site_admin_sees_or_changes_proof_of_work() {
    let (state, path, served, admin, other) = started("pow_admin_hidden").await;
    for (method, route, body) in [
        ("GET", "/admin/pow", None),
        ("PATCH", "/admin/pow", Some(json!({"pow_k": "8"}))),
        ("POST", "/admin/pow/rotate", None),
        ("GET", "/admin/pow/stats", None),
    ] {
        let answer = send(&served, &other, method, route, body.clone()).await;
        assert_eq!(
            (answer.status, answer.error()),
            (404, "Not found"),
            "{method} {route}"
        );
        let guest = Who::guest("192.0.2.3", DEVICE_A);
        assert_ne!(send(&served, &guest, method, route, body).await.status, 200);
    }
    let seen = get(&served, &admin, "/admin/pow").await;
    assert_eq!(seen.status, 200, "{}", seen.body);
    let values = &seen.body["values"];
    assert_eq!(
        (
            &values["pow"],
            &values["pow_who"],
            &values["pow_work_general"]
        ),
        (&json!("off"), &json!("both"), &json!("1048576"))
    );
    assert_eq!(values.as_object().expect("values").len(), 21);
    assert_eq!(seen.body["start"]["ceiling"], json!(1u64 << 30));
    assert_eq!(seen.body["keys"][0]["sealing"], json!(true));
    let key = seen.body["keys"][0].as_object().expect("key");
    let mut fields: Vec<&String> = key.keys().collect();
    fields.sort();
    assert_eq!(fields, ["created_at", "kid", "sealing"], "no key is shown");
    done(state, path).await;
}

#[test]
fn every_proof_of_work_setting_is_a_security_control_for_application_tokens() {
    for key in super::KEYS {
        assert!(
            !rchat_identity::scopes::admin_patch_allowed(&[key]),
            "{key}"
        );
    }
}

#[tokio::test]
async fn a_change_is_checked_stored_audited_and_told_to_clients() {
    let (state, path, served, admin, _) = started("pow_admin_patch").await;
    let mut events = state.hub.subscribe();
    let changed = patch(
        &served,
        &admin,
        json!({"pow": "on", "pow_who": "guests", "pow_work_general": "4096", "pow_exempt_ranges": "10.0.0.0/8, 192.0.2.10"}),
    )
    .await;
    assert_eq!(changed.status, 200, "{}", changed.body);
    assert_eq!(changed.body["values"]["pow_who"], "guests");
    assert_eq!(
        changed.body["values"]["pow_exempt_ranges"],
        "10.0.0.0/8,192.0.2.10"
    );
    let s = crate::api::Settings::load(&state.db).await;
    assert!(s.pow);
    assert_eq!(s.pow_who, crate::api::policy::PowWho::Guests);
    let told = std::iter::from_fn(|| events.try_recv().ok())
        .any(|ev| matches!(ev, crate::ws::WsEvent::SettingsChanged { settings } if settings.pow));
    assert!(told, "settings_changed carries the public switch");
    let rows = audit(&state, "pow_policy").await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["keys"].as_array().expect("keys").len(), 4);
    assert!(
        !rows[0].to_string().contains("10.0.0.0"),
        "audit names keys, never values"
    );

    for (body, said, field) in [
        (json!({"pow_k": "65"}), "pow_k: expected 1 to 64", "pow_k"),
        (
            json!({"pow_work_max": "2048"}),
            "pow_work_max: expected 4096 to 1099511627776",
            "pow_work_max",
        ),
        (
            json!({"pow_work_max": "8192", "pow_work_signin": "16384"}),
            "pow_work_signin: expected 1024 to 8192",
            "pow_work_signin",
        ),
        (
            json!({"pow_work_max": "2147483648"}),
            "pow_work_max: expected 4096 to 1073741824",
            "pow_work_max",
        ),
        (
            json!({"pow_who": "everyone"}),
            "pow_who: expected both, guests, accounts or none",
            "pow_who",
        ),
        (
            json!({"pow_classes": "{\"reads\":{}}"}),
            "pow_classes: unknown class reads",
            "pow_classes",
        ),
        (
            json!({"instance_name": "x"}),
            "instance_name: not a proof-of-work setting",
            "instance_name",
        ),
    ] {
        let refused = patch(&served, &admin, body.clone()).await;
        assert_eq!((refused.status, refused.error()), (400, said), "{body}");
        assert_eq!(refused.body["reason"]["field"], json!(field));
    }
    assert_eq!(
        crate::api::Settings::load(&state.db).await.pow_who,
        crate::api::policy::PowWho::Guests,
        "a refused change stores nothing"
    );
    assert_eq!(audit(&state, "pow_policy").await.len(), 1);
    done(state, path).await;
}

#[tokio::test]
async fn ending_every_token_makes_apps_solve_again() {
    let (state, path, served, admin, _) = started("pow_admin_rotate").await;
    turn_on(&state).await;
    let guest = Who::guest("192.0.2.5", DEVICE_A);
    let held = guest.with(&general(&served, &guest).await);
    assert_ne!(get(&served, &held, "/servers/lobby").await.status, 429);
    let before = get(
        &served,
        &admin.with(&general(&served, &admin).await),
        "/admin/pow",
    )
    .await;
    let kid = before.body["keys"][0]["kid"].clone();
    let rotated = send(
        &served,
        &admin.with(&general(&served, &admin).await),
        "POST",
        "/admin/pow/rotate",
        None,
    )
    .await;
    assert_eq!(rotated.status, 204, "{}", rotated.body);
    assert_eq!(get(&served, &held, "/servers/lobby").await.status, 429);
    let fresh = guest.with(&general(&served, &guest).await);
    assert_ne!(get(&served, &fresh, "/servers/lobby").await.status, 429);
    let after = get(
        &served,
        &admin.with(&general(&served, &admin).await),
        "/admin/pow",
    )
    .await;
    let keys = after.body["keys"].as_array().expect("keys");
    assert_eq!(keys.len(), 1);
    assert_ne!(keys[0]["kid"], kid);
    assert_eq!(keys[0]["sealing"], json!(true));
    assert_eq!(audit(&state, "pow_keys_rotated").await.len(), 1);
    done(state, path).await;
}

#[tokio::test]
async fn the_stats_count_the_last_hour_on_this_copy() {
    let (state, path, served, admin, _) = started("pow_admin_stats").await;
    turn_on(&state).await;
    let guest = Who::guest("192.0.2.5", DEVICE_A);
    general(&served, &guest).await;
    let mut bad = solved(&served, &guest, json!({})).await;
    bad["nonces"] = json!("0".repeat(64));
    assert_eq!(post(&served, &guest, "/pow/token", bad).await.status, 400);
    assert_eq!(get(&served, &guest, "/servers/lobby").await.status, 429);
    let held = admin.with(&general(&served, &admin).await);
    let stats = get(&served, &held, "/admin/pow/stats").await;
    assert_eq!(stats.status, 200, "{}", stats.body);
    assert_eq!(stats.body["scope"], "copy");
    let minutes = stats.body["minutes"].as_array().expect("minutes");
    assert_eq!(minutes.len(), 60);
    let now = &minutes[59];
    assert_eq!(now["minute"], json!(AT / 60 * 60));
    assert_eq!(
        (
            &now["challenges"],
            &now["tokens"],
            &now["failed"],
            &now["refused"]
        ),
        (&json!(3), &json!(2), &json!(1), &json!(1))
    );
    state.clock.advance(3600);
    let later = get(
        &served,
        &admin.with(&general(&served, &admin).await),
        "/admin/pow/stats",
    )
    .await;
    let minutes = later.body["minutes"].as_array().expect("minutes");
    assert!(
        minutes[..59].iter().all(|m| m["tokens"] == json!(0)),
        "the hour moved on"
    );
    done(state, path).await;
}
