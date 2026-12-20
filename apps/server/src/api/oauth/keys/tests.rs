use super::*;
use crate::api::test_util::{
    each_db, each_db_one_connection,
    identity::{app, ok_body, register},
};
use crate::clock::Clock;
use rchat_identity::subject::subject_of;

const DAY: i64 = 86400;
const NOW: i64 = 1_800_000_000;

#[tokio::test]
async fn provider_keys_generated_once_sealed_and_rotated_on_schedule() {
    for (state, temp) in each_db_one_connection("provider_key_rotation").await {
        let state = state.with_clock(Clock::fixed(NOW));
        initialize(&state, None, None).await.unwrap();
        let first = current(&state).await.unwrap();
        assert_eq!(first.public.keys.len(), 2);
        for alg in [Alg::Rs256, Alg::Es256] {
            let key = first.signing(alg).unwrap();
            assert_eq!(first.public.find(key.kid()), Some(key.public_jwk()));
        }
        let records: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT private_sealed FROM oauth_keys UNION ALL SELECT key_sealed FROM pairwise_keys",
        )
        .fetch_all(&state.db)
        .await
        .unwrap();
        assert_eq!(records.len(), 3);
        assert!(
            records
                .iter()
                .all(|r| crate::crypt::secrets::account::key_id(r).is_some())
        );
        initialize(&state, None, None).await.unwrap();
        assert_eq!(first.public, current(&state).await.unwrap().public);
        state.clock.advance(90 * DAY - 1);
        assert!(!turn(&state, Turn::Due(90), None).await.unwrap());
        state.clock.advance(1);
        assert!(turn(&state, Turn::Due(90), None).await.unwrap());
        assert!(!turn(&state, Turn::Due(90), None).await.unwrap());
        let staged = current(&state).await.unwrap();
        assert_eq!(staged.public.keys.len(), 4);
        assert_eq!(
            staged.signing(Alg::Es256).unwrap().kid(),
            first.signing(Alg::Es256).unwrap().kid()
        );
        state.clock.advance(7 * DAY - 1);
        let last = current(&state).await.unwrap();
        assert_eq!(
            last.signing(Alg::Es256).unwrap().kid(),
            first.signing(Alg::Es256).unwrap().kid()
        );
        state.clock.advance(1);
        let next = current(&state).await.unwrap();
        assert_ne!(
            next.signing(Alg::Es256).unwrap().kid(),
            first.signing(Alg::Es256).unwrap().kid()
        );
        assert_eq!(next.public.keys.len(), 4);
        state.clock.advance(30 * DAY);
        assert_eq!(current(&state).await.unwrap().public.keys.len(), 2);
        turn(&state, Turn::Due(90), None).await.unwrap();
        let retired:i64=sqlx::query_scalar("SELECT COUNT(*) FROM oauth_keys WHERE private_sealed IS NULL AND retired_at IS NOT NULL")
            .fetch_one(&state.db).await.unwrap();
        assert_eq!(retired, 2);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn stop_old_key_evicts_local_cache_and_other_copies_expire_after_a_minute() {
    for (state, temp) in each_db("provider_keys_stop_old").await {
        let bus = crate::hub::tests::MemBus::new();
        let mut state = state.with_clock(Clock::fixed(NOW));
        state.hub = bus.join();
        let mut second = state.clone();
        second.hub = bus.join();
        second.oauth_keys = Arc::default();
        initialize(&state, None, None).await.unwrap();
        state.hub.flush().await;
        let old = current(&second).await.unwrap();
        let generation = state.hub.oauth_generation();
        assert!(turn(&state, Turn::StopOld, Some("alice")).await.unwrap());
        assert!(state.hub.oauth_generation() > generation);
        let new = current(&state).await.unwrap();
        assert!(
            old.signers
                .iter()
                .all(|key| new.public.find(key.kid()).is_none())
        );
        state.hub.flush().await;
        assert_eq!(current(&second).await.unwrap().public, new.public);
        second.hub = crate::ws::Hub::new();
        let before = current(&second).await.unwrap();
        turn(&state, Turn::StopOld, Some("alice")).await.unwrap();
        state.clock.advance(59);
        assert_eq!(current(&second).await.unwrap().public, before.public);
        state.clock.advance(1);
        assert_eq!(
            current(&second).await.unwrap().public,
            current(&state).await.unwrap().public
        );
        drop(second);
        temp.done(state).await;
    }
}

fn pem(key: &SigningKey) -> Zeroizing<String> {
    let data = key.to_pkcs8().unwrap();
    let mut text = Zeroizing::new(String::from("-----BEGIN PRIVATE KEY-----\n"));
    base64::engine::general_purpose::STANDARD.encode_string(data.bytes(), &mut text);
    text.push_str("\n-----END PRIVATE KEY-----\n");
    text
}

#[tokio::test]
async fn env_keys_reorder_and_removed_keys_keep_a_month_of_publication() {
    for (state, temp) in each_db("provider_keys_env").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let a = SigningKey::generate(Alg::Es256).unwrap();
        let b = SigningKey::generate(Alg::Es256).unwrap();
        for (first, second) in [(&a, &b), (&b, &a)] {
            let mut value = pem(first);
            value.push_str(&pem(second));
            initialize(&state, Some(&value), None).await.unwrap();
            let active = current(&state).await.unwrap();
            assert_eq!(active.public.keys.len(), 3);
            assert_eq!(active.signing(Alg::Es256).unwrap().kid(), first.kid());
            assert_eq!(active.public.find(second.kid()), Some(second.public_jwk()));
        }
        initialize(&state, Some(&pem(&a)), None).await.unwrap();
        assert!(
            current(&state)
                .await
                .unwrap()
                .public
                .find(b.kid())
                .is_some()
        );
        state.clock.advance(30 * DAY);
        assert!(
            current(&state)
                .await
                .unwrap()
                .public
                .find(b.kid())
                .is_none()
        );
        let err = turn(&state, Turn::StopOld, Some("alice"))
            .await
            .unwrap_err();
        assert_eq!(err.status(), StatusCode::CONFLICT);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pairwise_versions_only_append_and_applications_keep_their_version() {
    for (state, temp) in each_db("provider_pairwise").await {
        let state = state.with_clock(Clock::fixed(NOW));
        let http = app(&state);
        let session = register(&http, "alice").await;
        let one = URL_SAFE_NO_PAD.encode([11; 32]);
        let two = URL_SAFE_NO_PAD.encode([22; 32]);
        initialize(&state, None, Some(&format!("1:{one}")))
            .await
            .unwrap();
        let first = current(&state).await.unwrap();
        let subject = subject_of(&first.pairwise, 1, "app_first", 13);
        assert!(subject.is_some());
        ok_body(
            &http,
            "POST",
            "/applications",
            &session,
            json!({"kind":"oauth","name":"Reader"}),
        )
        .await;
        initialize(&state, None, Some(&format!("2:{two}")))
            .await
            .unwrap();
        let second = current(&state).await.unwrap();
        assert_eq!(subject_of(&second.pairwise, 1, "app_first", 13), subject);
        assert_ne!(subject_of(&second.pairwise, 2, "app_first", 13), subject);
        ok_body(
            &http,
            "POST",
            "/applications",
            &session,
            json!({"kind":"oauth","name":"Writer"}),
        )
        .await;
        let versions: Vec<i64> =
            sqlx::query_scalar("SELECT subject_key_v FROM applications ORDER BY name")
                .fetch_all(&state.db)
                .await
                .unwrap();
        assert_eq!(versions, vec![1, 2]);
        let err = initialize(&state, None, Some(&format!("1:{two}")))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("version 1"));
        assert!(!err.to_string().contains(&two));
        let exported = pairwise::export(&state.db).await.unwrap();
        assert!(exported == format!("PAIRWISE_KEY=1:{one},2:{two}"));
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn public_key_set_requires_a_pinned_site_and_only_publishes_public_material() {
    use crate::instance::Instance;
    use axum::{
        body::{Body, to_bytes},
        http::Request,
    };
    use tower_service::Service;
    for (state, temp) in each_db("provider_public_keys").await {
        let fetch = |state| async move {
            crate::api::instance::well_known_routes()
                .with_state(state)
                .call(Request::get("/oauth/jwks").body(Body::empty()).unwrap())
                .await
                .unwrap()
        };
        assert_eq!(fetch(state.clone()).await.status(), StatusCode::NOT_FOUND);
        let mut instance = Instance::ephemeral();
        Arc::get_mut(&mut instance).unwrap().public_url =
            Some("https://chat.example/".parse().unwrap());
        let state = state.with_instance(instance);
        initialize(&state, None, None).await.unwrap();
        for n in [2, 4] {
            if n == 4 {
                assert!(turn(&state, Turn::Schedule, Some("alice")).await.unwrap());
            }
            let response = fetch(state.clone()).await;
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()[header::CACHE_CONTROL],
                "public, max-age=3600"
            );
            let body = to_bytes(response.into_body(), 32 * 1024).await.unwrap();
            let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(value["keys"].as_array().unwrap().len(), n);
            for key in value["keys"].as_array().unwrap() {
                for private in ["d", "p", "q", "dp", "dq", "qi", "k"] {
                    assert!(key.get(private).is_none());
                }
            }
            assert_eq!(value, json!(current(&state).await.unwrap().public));
        }
        temp.done(state).await;
    }
}
