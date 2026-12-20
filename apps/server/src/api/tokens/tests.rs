use super::*;
use crate::api::test_util::{
    each_db,
    identity::{app, call, ok_body, register},
};
use serde_json::{Value, json};
use std::sync::Arc;

const NOW: i64 = 1_800_000_000;
const LIST: &str = "/me/tokens";

#[test]
fn configured_expiries_and_presets() {
    for days in [1, 7, 30, 90, 365] {
        assert_eq!(
            expiration(NOW, Some(days), None, false).unwrap(),
            Some(NOW + 86400 * days)
        );
    }
    assert_eq!(expiration(NOW, None, None, true).unwrap(), None);
    assert_eq!(
        expiration(NOW, None, Some(NOW + 1), false).unwrap(),
        Some(NOW + 1)
    );
    assert!(expiration(NOW, None, Some(NOW), false).is_err());
    assert!(expiration(NOW, Some(30), None, true).is_err());
    assert!(expiration(NOW, Some(2), None, false).is_err());
    let read = permissions(TokenLevel::Read, None).unwrap();
    let write = permissions(TokenLevel::Write, None).unwrap();
    assert!(read.iter().all(|scope| write.contains(scope)));
    assert!(read.iter().any(|s| s == "messages.read"));
    assert!(!read.iter().any(|s| s == "messages.send"));
    assert!(write.iter().any(|s| s == "messages.send"));
    for scope in [
        "admin",
        "openid",
        "offline_access",
        "encrypted.read",
        "unknown",
    ] {
        assert!(permissions(TokenLevel::Write, Some(vec![scope.to_owned()])).is_err());
    }
    assert!(name_of("  ").is_err());
    assert!(name_of("h\u{202e}idden").is_err());
}

#[tokio::test]
async fn read_only_tokens_can_pay_for_reads_without_gaining_write_access() {
    use crate::api::trust::testing::{Who, general, get, send, serve, turn_on};

    for (state, temp) in each_db("token_proof").await {
        let app = app(&state);
        let session = register(&app, "alice").await;
        let issued = ok_body(
            &app,
            "POST",
            LIST,
            &session,
            json!({
                "name": "Reader", "level": "read", "scopes": ["account"],
                "servers": [], "never": true, "reauth": {"password": "pw"}
            }),
        )
        .await;
        turn_on(&state).await;
        let served = serve(&state).await;
        let reader = Who::account("203.0.113.51", issued["secret"].as_str().unwrap());
        let unpaid = get(&served, &reader, "/me").await;
        assert_eq!(unpaid.status, 429);
        assert_eq!(unpaid.header("x-trust-required"), Some("general"));
        let proof = general(&served, &reader).await;
        let paid = reader.with(&proof);
        let profile = get(&served, &paid, "/me").await;
        assert_eq!(profile.status, 200, "{}", profile.body);
        assert_eq!(profile.body["username"], "alice");
        let denied = send(&served, &paid, "PATCH", "/me", Some(json!({}))).await;
        assert_eq!(denied.status, 403);
        assert_eq!(denied.body["error"], "insufficient_scope");
        let owner = Who::account(reader.from, &session).with(&proof);
        assert_eq!(get(&served, &owner, "/me").await.status, 429);
        drop(served);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn session_creates_edits_rotates_and_revokes_own_tokens() {
    for (state, temp) in each_db("token_manager").await {
        let state = state.with_clock(crate::clock::Clock::fixed(NOW));
        let app = app(&state);
        let session = register(&app, "alice").await;
        let stranger = register(&app, "charles").await;
        let reauth = json!({"password":"pw"});
        let issued = ok_body(
            &app,
            "POST",
            LIST,
            &session,
            json!({"name":"Script","scopes":["account"],"servers":[],"never":true,"reauth":reauth}),
        )
        .await;
        let secret = issued["secret"].as_str().unwrap();
        assert!(secret.starts_with("rcp_"));
        assert!(issued["token"]["expires_at"].is_null());
        let id = issued["token"]["id"].as_i64().unwrap();
        let handle = format!("{LIST}/{id}");
        let path = format!("{handle}/rotate");
        let raw: String = sqlx::query_scalar("SELECT key FROM grant_tokens WHERE grant_id=$1")
            .bind(id)
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(raw, secret_key(secret));
        assert_ne!(raw, secret);
        assert_eq!(
            ok_body(&app, "GET", "/me", secret, Value::Null).await["username"],
            "alice"
        );
        let list = ok_body(&app, "GET", LIST, &session, Value::Null).await;
        assert!(!list.to_string().contains(secret));
        assert_eq!(list[0]["last_used_at"], NOW);
        assert_eq!(list[0]["last_address"], "203.0.113.51");
        let others = ok_body(&app, "GET", LIST, &stranger, Value::Null).await;
        assert_eq!(others, json!([]));
        assert_eq!(
            call(&app, "DELETE", &handle, &stranger, Value::Null)
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        for (method, path) in [
            ("GET", LIST),
            ("DELETE", LIST),
            ("POST", LIST),
            ("GET", "/me/sessions"),
            ("GET", "/admin/overview"),
            ("POST", "/auth/logout"),
            ("PATCH", "/me"),
        ] {
            let (status, body) = call(&app, method, path, secret, json!({})).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}: {body}");
            assert_eq!(body["error"], "insufficient_scope");
        }
        state.clock.advance(5);
        let update=ok_body(&app,"PATCH",&handle,&session,json!({"name":"New name","level":"write","scopes":["friends"],"all_servers":true,"reauth":reauth})).await;
        assert_eq!(update["name"], "New name");
        assert!(update["servers"].is_null());
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::FORBIDDEN
        );
        ok_body(&app, "GET", "/friends", secret, Value::Null).await;
        state.clock.advance(5);
        let replacement = ok_body(&app, "POST", &path, &session, json!({"reauth":reauth})).await;
        let fresh = replacement["secret"].as_str().unwrap();
        assert_ne!(fresh, secret);
        assert_eq!(replacement["token"]["id"], id);
        assert_eq!(
            call(&app, "GET", "/friends", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        ok_body(&app, "GET", "/friends", fresh, Value::Null).await;
        ok_body(&app, "DELETE", &handle, &session, Value::Null).await;
        assert_eq!(
            call(&app, "GET", "/friends", fresh, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            ok_body(&app, "GET", LIST, &session, Value::Null).await,
            json!([])
        );
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn token_controls_step_up_expiry_and_limit() {
    for (state, temp) in each_db("token_limits").await {
        let state = state
            .with_clock(crate::clock::Clock::fixed(NOW))
            .with_limits(Arc::new(crate::limits::Limits {
                personal_tokens_per_account: 1,
                ..Default::default()
            }));
        let app = app(&state);
        let session = register(&app, "alice").await;
        let request = json!({"name":"Test","days":1,"reauth":{"password":"pw"}});
        let mut wrong = request.clone();
        wrong["reauth"] = json!({"password":"wrong"});
        assert!(
            !call(&app, "POST", LIST, &session, wrong)
                .await
                .0
                .is_success()
        );
        state.clock.advance(5);
        let token = ok_body(&app, "POST", LIST, &session, request.clone()).await;
        assert_eq!(token["token"]["expires_at"], state.clock.unix() + 86400);
        let secret = token["secret"].as_str().unwrap();
        state.clock.advance(5);
        let (status, body) = call(&app, "POST", LIST, &session, request.clone()).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(body["reason"]["kind"], "limit");
        state.clock.advance(86400);
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        let token = ok_body(&app, "POST", LIST, &session, request).await;
        let secret = token["secret"].as_str().unwrap();
        sqlx::query("INSERT INTO settings(key,value) VALUES('personal_tokens','0') ON CONFLICT(key) DO UPDATE SET value='0'").execute(&state.db).await.unwrap();
        assert_eq!(
            call(&app, "GET", "/me", secret, Value::Null).await.0,
            StatusCode::UNAUTHORIZED
        );
        ok_body(&app, "DELETE", LIST, &session, Value::Null).await;
        assert_eq!(
            ok_body(&app, "GET", LIST, &session, Value::Null).await,
            json!([])
        );
        drop(app);
        temp.done(state).await;
    }
}
