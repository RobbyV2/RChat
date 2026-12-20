use super::*;
use crate::api::{
    oauth::authorize::tests::{
        SITE, URI, VERIFIER, fields, json_response, parameter, pin, request_path, send, setup,
    },
    test_util::{
        each_db_one_connection,
        identity::{call, ok_body, register},
    },
};
use axum::{
    Router,
    http::{StatusCode, header},
};
use serde_json::{Value, json};
use url::{Url, form_urlencoded};

const RETURN: &str = "https://reader.example/signed-out?lang=en";

async fn login(state: &AppState) -> (Router, String, String, String) {
    keys::initialize(state, None, None).await.unwrap();
    let (http, session, id, secret) = setup(state, false).await;
    sqlx::query("UPDATE applications SET post_logout_uris=$1,backchannel_uri='https://reader.example/logout' WHERE id=$2")
        .bind(json!([RETURN]).to_string()).bind(&id).execute(&state.db).await.unwrap();
    let path = request_path(&send(&http, "/oauth/authorize", Some(&fields(&id)), None).await);
    let answer = ok_body(
        &http,
        "POST",
        &format!("{path}/decision"),
        &session,
        json!({"approve":true,"scopes":["openid","profile"]}),
    )
    .await;
    let address = Url::parse(answer["redirect_to"].as_str().unwrap()).unwrap();
    let code = parameter(&address, "code");
    let data = form_urlencoded::Serializer::new(String::new())
        .extend_pairs([
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("code_verifier", VERIFIER),
            ("redirect_uri", URI),
        ])
        .finish();
    let tokens =
        json_response(send(&http, "/oauth/token", Some(&data), Some((&id, &secret))).await).await;
    (
        http,
        session,
        id,
        tokens["id_token"].as_str().unwrap().to_owned(),
    )
}

async fn count(state: &AppState, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(&state.db).await.unwrap()
}

#[tokio::test]
async fn confirmation_is_bound_to_the_browser_and_preserves_the_site_session() {
    for (state, temp) in each_db_one_connection("oauth_end_session").await {
        let state = pin(state);
        let (http, session, id, hint) = login(&state).await;
        let other = register(&http, "bob").await;
        let form = form_urlencoded::Serializer::new(String::new())
            .extend_pairs([
                ("client_id", id.as_str()),
                ("id_token_hint", hint.as_str()),
                ("post_logout_redirect_uri", RETURN),
                ("state", "one & two"),
            ])
            .finish();
        let reply = send(&http, "/oauth/logout", Some(&form), None).await;
        assert_eq!(reply.status(), StatusCode::SEE_OTHER);
        let link = reply.headers()[header::LOCATION].to_str().unwrap();
        let path = format!(
            "/oauth/logout/{}",
            link.strip_prefix(&format!("{SITE}/logout/"))
                .unwrap()
                .trim_end_matches('/')
        );
        let own = ok_body(&http, "GET", &path, &session, Value::Null).await;
        assert_eq!(
            own,
            json!({"name":"Reading list","hinted":true,"matches":true})
        );
        assert_eq!(
            ok_body(&http, "GET", &path, &other, Value::Null).await["matches"],
            false
        );
        let decision = format!("{path}/decision");
        let choose = json!({"also_site":false});
        assert_eq!(
            call(&http, "POST", &decision, &other, choose.clone())
                .await
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            count(&state, "SELECT COUNT(*) FROM logout_deliveries").await,
            0
        );
        let answer = ok_body(&http, "POST", &decision, &session, choose.clone()).await;
        assert_eq!(answer["redirect_to"], format!("{RETURN}&state=one+%26+two"));
        assert_eq!(
            call(&http, "POST", &decision, &session, choose).await.0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM grant_tokens WHERE revoked_at IS NULL"
            )
            .await,
            0
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM logout_deliveries WHERE sid IS NOT NULL"
            )
            .await,
            1
        );
        let log = ok_body(
            &http,
            "GET",
            &format!("/applications/{id}/deliveries"),
            &session,
            Value::Null,
        )
        .await;
        let first = &log[0];
        assert_eq!(first["status"], "pending");
        for field in ["subject", "sid", "target", "token"] {
            assert!(first.get(field).is_none());
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn an_unregistered_return_path_never_redirects_and_a_hint_is_optional() {
    for (state, temp) in each_db_one_connection("oauth_logout_uri").await {
        let state = pin(state);
        let (http, session, id, hint) = login(&state).await;
        for form in [
            format!("client_id={id}&post_logout_redirect_uri={RETURN}/other"),
            format!("client_id=other&id_token_hint={hint}"),
            format!("post_logout_redirect_uri={RETURN}"),
        ] {
            let reply = send(&http, "/oauth/logout", Some(&form), None).await;
            assert_eq!(reply.status(), StatusCode::BAD_REQUEST);
            assert!(!reply.headers().contains_key(header::LOCATION));
        }
        let reply = send(&http, &format!("/oauth/logout?client_id={id}"), None, None).await;
        let href = reply.headers()[header::LOCATION].to_str().unwrap();
        let path = format!(
            "/oauth{}/decision",
            Url::parse(href).unwrap().path().trim_end_matches('/')
        );
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM grant_sessions WHERE ended_at IS NULL"
            )
            .await,
            1
        );
        ok_body(&http, "POST", &path, &session, json!({"also_site":true})).await;
        assert_eq!(
            count(&state, "SELECT COUNT(*) FROM tokens WHERE username='alice'").await,
            0
        );
        backchannel::collect(&state, state.clock.unix())
            .await
            .unwrap();
        assert_eq!(
            count(&state, "SELECT COUNT(*) FROM logout_deliveries").await,
            1
        );
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn provider_end_then_grant_removal_sends_one_sid_and_the_optional_subject_notice() {
    for (state, temp) in each_db_one_connection("oauth_logout_watches").await {
        let state = pin(state);
        let (http, _, _, _) = login(&state).await;
        let grant = count(&state, "SELECT grant_id FROM logout_grants").await;
        sqlx::query("DELETE FROM tokens WHERE username='alice'")
            .execute(&state.db)
            .await
            .unwrap();
        let now = state.clock.unix();
        for _ in 0..2 {
            backchannel::collect(&state, now).await.unwrap();
        }
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM logout_deliveries WHERE sid IS NOT NULL"
            )
            .await,
            1
        );
        let mut tx = db::begin_write(&state.db).await.unwrap();
        backchannel::end(&mut tx, grant, None, true, now)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            count(
                &state,
                "SELECT COUNT(*) FROM logout_deliveries WHERE sid IS NULL"
            )
            .await,
            1
        );
        drop(http);
        temp.done(state).await;
    }
}
