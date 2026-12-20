use std::sync::Arc;

use super::*;
use crate::api::test_util::{
    each_db,
    identity::{app, call, ok_body, register},
    site_sets,
};

const LIST: &str = "/applications";
const NOW: i64 = 1_800_000_000;

fn example(name: &str) -> Value {
    json!({"kind":"oauth","name":name,"redirect_uris":["https://client.example/return"]})
}

#[test]
fn invalid_redirects_names_and_kinds_are_refused() {
    let brand = crate::api::brand::Stored {
        instance_name: "Town Square".into(),
        app_name: "North Dock".into(),
        ..Default::default()
    };
    for bad in [
        "",
        "x",
        "my RChat",
        "TOWN SQUARE team",
        "North Dock tools",
        "Suppоrt",
        "Systｅm",
        "Tool\u{200B}box",
        "Staff member",
        "ADMin",
        "security team",
        "Q\nR",
    ] {
        assert!(names::clean(bad, &brand).is_err(), "{bad}");
    }
    assert_eq!(
        names::clean("   Recent    posts ", &brand).unwrap(),
        "Recent posts"
    );
    let mut metadata: CreateApplication = serde_json::from_value(example("Good reader")).unwrap();
    assert!(metadata.settings.validate().is_ok());
    for uri in [
        "http://site.example/cb",
        "https://site.example/*",
        "https://user@site.example/",
        "http://127.0.0.1:2233/cb",
    ] {
        metadata.settings.redirect_uris = vec![uri.into()];
        assert!(metadata.settings.validate().is_err(), "{uri}");
    }
    metadata.settings.client_type = "public".into();
    assert!(metadata.settings.validate().is_ok());
    metadata.settings.scopes = vec!["admin".into()];
    assert!(metadata.settings.validate().is_err());
    let id = "app_example";
    assert_eq!(
        crate::api::reauth::Purpose::ApplicationSecret { id: id.to_owned() }.context(),
        id
    );
}

#[tokio::test]
async fn application_registration_modes_and_limits() {
    for (state, temp) in each_db("application_registration").await {
        let state = state
            .with_clock(crate::clock::Clock::fixed(NOW))
            .with_limits(Arc::new(crate::limits::Limits {
                applications_per_account: 1,
                ..Default::default()
            }));
        let app = app(&state);
        let session = register(&app, "alice").await;
        let bob = register(&app, "bob").await;
        let request = example("Daily notes");
        for (settings, kind) in [
            (json!({"application_registration":"nobody"}), "off_site"),
            (
                json!({"application_registration":"some","application_registrants":["bob"]}),
                "off_account",
            ),
        ] {
            site_sets(&state, settings).await;
            let (code, body) = call(&app, "POST", LIST, &session, request.clone()).await;
            assert_eq!(code, StatusCode::NOT_FOUND, "{body}");
            assert_eq!(body["reason"]["control"], "application_registration");
            assert_eq!(body["reason"]["kind"], kind);
        }
        for kind in ["bot", "proxy"] {
            let (code, _) = call(
                &app,
                "POST",
                LIST,
                &bob,
                json!({"kind":kind,"name":"Tools"}),
            )
            .await;
            assert_eq!(code, StatusCode::BAD_REQUEST);
        }
        let made = ok_body(
            &app,
            "POST",
            LIST,
            &bob,
            json!({"kind":"oauth","client_type":"public","name":"Notes"}),
        )
        .await;
        assert!(made["client_secret"].is_null());
        let (code, err) = call(&app, "POST", LIST, &bob, request.clone()).await;
        assert_eq!(code, StatusCode::FORBIDDEN);
        assert_eq!(err["reason"]["kind"], "limit");
        site_sets(&state, json!({"application_registration":"everyone"})).await;
        let (code, _) = call(&app, "POST", LIST, &session, example("Nоtes")).await;
        assert_eq!(code, StatusCode::CONFLICT);
        site_sets(&state, json!({"oauth_provider":false})).await;
        let (code, err) = call(&app, "POST", LIST, &session, request).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        assert_eq!(err["reason"]["control"], "oauth_provider");
        drop(app);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn application_secrets_only_on_issue_and_audit_never_contains_credentials() {
    for (state, temp) in each_db("application_secrets").await {
        let state = state.with_clock(crate::clock::Clock::fixed(NOW));
        let app = app(&state);
        let alice = register(&app, "alice").await;
        let other = register(&app, "other").await;
        let created = ok_body(&app, "POST", LIST, &alice, example("Reading list")).await;
        let id = created["client_id"].as_str().unwrap();
        assert!(id.starts_with("app_") && id.len() == 26);
        let secret = created["client_secret"].as_str().unwrap();
        assert!(secret.starts_with("rck_"));
        let stored: String =
            sqlx::query_scalar("SELECT key FROM application_secrets WHERE app_id=$1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(stored, db::secret_key(secret));
        let path = format!("{LIST}/{id}");
        let detail = ok_body(&app, "GET", &path, &alice, Value::Null).await;
        assert_eq!(detail["application"]["role"], "owner");
        assert_eq!(detail["secrets"].as_array().unwrap().len(), 1);
        assert!(!detail.to_string().contains(secret));
        assert_eq!(
            call(&app, "GET", &path, &other, Value::Null).await.0,
            StatusCode::NOT_FOUND
        );
        let card = ok_body(&app, "GET", &format!("{path}/public"), "", Value::Null).await;
        assert_eq!(card["name"], "Reading list");
        assert!(card.get("secrets").is_none() && card.get("redirect_uris").is_none());
        let proofs = json!({"reauth":{"password":"pw"}});
        let secrets = format!("{path}/secrets");
        let rotated = ok_body(&app, "POST", &secrets, &alice, proofs.clone()).await;
        assert!(rotated["secret"].as_str().unwrap() != secret);
        state.clock.advance(5);
        assert_eq!(
            call(&app, "POST", &secrets, &alice, proofs.clone()).await.0,
            StatusCode::CONFLICT
        );
        state.clock.advance(5);
        let key = detail["secrets"][0]["id"].as_str().unwrap();
        ok_body(&app, "DELETE", &format!("{secrets}/{key}"), &alice, proofs).await;
        let audit = ok_body(&app, "GET", &format!("{path}/audit"), &alice, Value::Null).await;
        assert_eq!(audit[0]["action"], "secret.revoked");
        assert_eq!(audit[3]["action"], "create");
        assert!(!audit.to_string().contains("rck_"));
        assert_eq!(
            ok_body(&app, "GET", LIST, &other, Value::Null).await,
            json!([])
        );
        drop(app);
        temp.done(state).await;
    }
}
