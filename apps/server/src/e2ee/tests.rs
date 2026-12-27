use crate::api::PublicSettingsExt as _;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde_json::{Value, json};

use super::*;
use crate::api::ApiError;
use crate::api::instance::{Peer, instance};
use crate::api::test_util::each_db;
use crate::crypt::secrets::sealed_name;
use crate::state::AppState;

async fn document(state: &AppState) -> Value {
    let res = instance(State(state.clone()), Peer(None), HeaderMap::new()).await;
    let body = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .expect("body");
    serde_json::from_slice(&body).expect("json")
}

async fn rows(db: &Db, which: OnUse) -> Vec<String> {
    sqlx::query_scalar("SELECT key FROM settings WHERE key = $1 OR key = $2 ORDER BY key")
        .bind(which.key())
        .bind(sealed_name(which.key()))
        .fetch_all(db)
        .await
        .expect("rows")
}

#[tokio::test]
async fn delivery_keys_are_made_once_across_copies_and_published() {
    for (state, temp) in each_db("e2ee_ds_keys").await {
        let other = crate::db::open_started(Some(&temp.url()))
            .await
            .expect("another copy");
        assert_eq!(ds_public(&state.db).await, None);
        assert_eq!(ds_public(&other).await, None, "reading makes nothing");
        assert_eq!(document(&state).await["e2ee_ds_key"], Value::Null);
        for which in OnUse::ALL {
            assert!(rows(&state.db, which).await.is_empty(), "{which:?}");
        }

        let (a, b) = tokio::join!(ds_keys(&state.db), ds_keys(&other));
        let (a, b) = (a.expect("one copy"), b.expect("the other"));
        assert_eq!(a.signer.public(), b.signer.public());
        assert_eq!(a.commit_secret, b.commit_secret);
        assert_ne!(a.commit_secret, [0; 32]);
        let public = URL_SAFE_NO_PAD.encode(a.signer.public());
        assert_eq!(ds_public(&other).await.as_deref(), Some(public.as_str()));
        assert_eq!(document(&state).await["e2ee_ds_key"], json!(public));
        let sealer = crate::crypt::secrets::Sealer::of(&state.db)
            .await
            .expect("sealer");
        assert!(rows(&state.db, OnUse::WakuKem).await.is_empty());
        for which in [OnUse::E2eeDsKey, OnUse::E2eeCommitSecret] {
            let stored = match sealer.seals() {
                true => sealed_name(which.key()),
                false => which.key().to_owned(),
            };
            assert_eq!(rows(&state.db, which).await, [stored], "{which:?}");
        }
        crate::db::close(&other).await;

        let next = crate::db::open_started(Some(&temp.url()))
            .await
            .expect("a later start");
        let again = ds_keys(&next).await.expect("read again");
        assert_eq!(again.signer.public(), a.signer.public());
        assert_eq!(again.commit_secret, a.commit_secret);
        crate::db::close(&next).await;
        temp.done(state).await;
    }
}

#[tokio::test]
async fn the_switches_gate_and_name_their_audit_actions() {
    let (state, path) = crate::api::test_util::temp_state("e2ee_switch_gate").await;
    assert!(!on(&state.db).await);
    let refused = require_on(&state.db).await.expect_err("off");
    assert!(
        matches!(refused, ApiError(StatusCode::NOT_FOUND, ref m, None) if m == "Not found"),
        "{refused}"
    );
    sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee', '1') ON CONFLICT(key) DO UPDATE SET value = '1'")
        .execute(&state.db)
        .await
        .expect("on");
    Settings::forget(&state.db);
    assert!(on(&state.db).await);
    require_on(&state.db).await.expect("on");

    let settings = PublicSettings::load(&state.db).await;
    assert_eq!(compliance_key(&settings), None);
    sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee_compliance_key', 'pk')")
        .execute(&state.db)
        .await
        .expect("registered");
    let settings = PublicSettings::load(&state.db).await;
    assert_eq!(compliance_key(&settings), Some("pk"));
    let wire = serde_json::to_value(&settings).expect("json");
    assert_eq!(wire["e2ee_compliance_key"], json!("pk"));

    for (key, on, action) in [
        ("e2ee", true, Some("e2ee_switch_on")),
        ("e2ee", false, Some("e2ee_switch_off")),
        ("e2ee_compliance", true, Some("e2ee_compliance_on")),
        ("e2ee_compliance", false, Some("e2ee_compliance_off")),
        ("p2p", true, None),
    ] {
        assert_eq!(switch_action(key, on), action, "{key} {on}");
    }
    crate::api::test_util::done(state, path).await;
}

#[tokio::test]
async fn a_start_with_encryption_on_makes_the_delivery_keys() {
    let (state, path) = crate::api::test_util::temp_state("e2ee_started").await;
    started(&state.db).await;
    assert_eq!(ds_public(&state.db).await, None, "off: nothing is made");
    sqlx::query("INSERT INTO settings(key, value) VALUES('e2ee', '1') ON CONFLICT(key) DO UPDATE SET value = '1'")
        .execute(&state.db)
        .await
        .expect("on");
    Settings::forget(&state.db);
    started(&state.db).await;
    let public = ds_public(&state.db).await.expect("made");
    let keys = ds_keys(&state.db).await.expect("keys");
    assert_eq!(public, URL_SAFE_NO_PAD.encode(keys.signer.public()));
    crate::api::test_util::done(state, path).await;
}
