use super::*;
use crate::api::{
    oauth::{
        authorize::tests::{SITE, pin},
        client::Client,
    },
    test_util::{
        each_db,
        identity::{app, call, ok_body, register},
        site_sets,
    },
};
use axum::http::StatusCode;
use rchat_identity::jose::{Alg, SigningKey, sign_compact};
use serde_json::{Value, json};

const CLIENT: &str = "https://reader.example/client.json";
fn document(method: &str, keys: Option<&JwkSet>) -> Document {
    serde_json::from_value(json!({
        "client_id":CLIENT,"client_name":"Published Reader",
        "redirect_uris":["https://reader.example/callback"],
        "token_endpoint_auth_method":method,"jwks":keys
    }))
    .unwrap()
}

#[tokio::test]
async fn metadata_fetches_share_public_address_and_size_rules() {
    for policy in [cimd::DOCUMENT, cimd::JWKS, cimd::LOGO] {
        assert_eq!(policy.timeout_ms, 3000);
        assert!(!policy.redirects);
        for url in [
            "http://example.org/key",
            "https://127.0.0.1/key",
            "https://[::1]/logo",
            "https://169.254.169.254/description",
            "https://user@service.example/key",
        ] {
            assert!(fetch(url, policy).await.is_err());
        }
    }
    assert!(document("none", None).settings(CLIENT).is_ok());
    assert!(
        document("none", None)
            .settings("https://another.example/client")
            .is_err()
    );
    assert!(document("private_key_jwt", None).settings(CLIENT).is_err());
    assert!(
        document("client_secret_post", None)
            .settings(CLIENT)
            .is_err()
    );
}

#[tokio::test]
async fn metadata_adoption_requires_local_ownership_and_assertions_are_single_use() {
    for (state, temp) in each_db("oauth_metadata").await {
        let state = pin(state);
        let http = app(&state);
        let owner = register(&http, "alice").await;
        let now = state.clock.unix();
        let key = SigningKey::generate(Alg::Es256).unwrap();
        let set = JwkSet::of(&[&key]);
        let draft = MetadataPreview {
            url: CLIENT.into(),
            fetched_at: now,
            settings: document("private_key_jwt", Some(&set))
                .settings(CLIENT)
                .unwrap(),
        };
        assert!(cache(&state, &draft, Some(&set), None).await.is_err());
        site_sets(&state, json!({"application_metadata_documents":true})).await;
        cache(&state, &draft, Some(&set), None).await.unwrap();
        assert!(
            Client::find(&mut state.db.acquire().await.unwrap(), CLIENT)
                .await
                .unwrap()
                .is_none()
        );
        let preview = ok_body(
            &http,
            "POST",
            "/applications/metadata",
            &owner,
            json!({"url":CLIENT}),
        )
        .await;
        assert_eq!(preview["settings"]["name"], "Published Reader");
        let adopt = "/applications/metadata/adopt";
        let choice = json!({"url":CLIENT,"fetched_at":now});
        site_sets(&state, json!({"application_registration":"nobody"})).await;
        assert_eq!(
            call(&http, "POST", adopt, &owner, choice.clone()).await.0,
            StatusCode::NOT_FOUND
        );
        site_sets(&state, json!({"application_registration":"everyone"})).await;
        let made = ok_body(&http, "POST", adopt, &owner, choice.clone()).await;
        assert_eq!(made["client_id"], CLIENT);
        assert_eq!(made["client_secret"], Value::Null);
        assert_eq!(made["application"]["application"]["role"], "owner");
        assert!(
            call(&http, "POST", adopt, &owner, choice)
                .await
                .0
                .is_client_error()
        );
        let mut conn = state.db.acquire().await.unwrap();
        assert!(Client::find(&mut conn, CLIENT).await.unwrap().is_some());
        for (aud, expected) in [
            ("https://other.example/oauth/token".to_string(), false),
            (format!("{SITE}/oauth/token"), true),
            (format!("{SITE}/oauth/token"), false),
        ] {
            let claims = json!({"iss":CLIENT,"sub":CLIENT,"aud":aud,"iat":now,"exp":now+60,"jti":"one-time"});
            let jwt = sign_compact(&key, "JWT", claims.to_string().as_bytes()).unwrap();
            let form = Fields::parse(
                format!("client_assertion_type={ASSERTION_TYPE}&client_assertion={jwt}").as_bytes(),
            )
            .unwrap();
            assert_eq!(
                assertion(&state, &mut conn, CLIENT, &form).await.unwrap(),
                expected
            );
        }
        drop(conn);
        site_sets(&state, json!({"application_metadata_documents":false})).await;
        assert!(
            Client::find(&mut state.db.acquire().await.unwrap(), CLIENT)
                .await
                .unwrap()
                .is_none()
        );
        state.clock.advance(90 * 86400);
        applications::proposals::sweep(&state).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cimd_documents")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(count, 0);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn cache_expires_and_evicts_oldest_descriptions() {
    for (state, temp) in each_db("oauth_documents").await {
        let state = pin(state);
        site_sets(&state, json!({"application_metadata_documents":true})).await;
        let now = state.clock.unix();
        let mut tx = db::begin_write(&state.db).await.unwrap();
        for i in 0..=cimd::CACHE_MAX {
            let fetched = if i == 0 {
                now - cimd::CACHE_SECS
            } else {
                now - i as i64
            };
            sqlx::query("INSERT INTO cimd_documents(url,fetched_at,settings) VALUES($1,$2,'{}')")
                .bind(format!("https://example.org/{i}"))
                .bind(fetched)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        let draft = MetadataPreview {
            url: CLIENT.into(),
            fetched_at: now,
            settings: document("none", None).settings(CLIENT).unwrap(),
        };
        cache(&state, &draft, None, None).await.unwrap();
        let rows: Vec<String> = sqlx::query_scalar("SELECT url FROM cimd_documents")
            .fetch_all(&state.db)
            .await
            .unwrap();
        assert_eq!(rows.len(), cimd::CACHE_MAX);
        assert!(
            !rows
                .iter()
                .any(|u| u.ends_with("/0") || u.ends_with("/1000"))
        );
        temp.done(state).await;
    }
}
