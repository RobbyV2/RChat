use super::*;
use crate::{
    api::{
        oauth::requests::Code,
        test_util::{
            each_db, each_db_one_connection,
            identity::{app, call, ok_body, register},
        },
    },
    clock::Clock,
    instance::Instance,
    server::client_ip::{ClientIp, ProxyTrust},
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::Request,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{net::SocketAddr, sync::Arc};
use tower_service::Service;
use url::{Url, form_urlencoded};

const NOW: i64 = 1_800_000_000;
pub(in crate::api::oauth) const SITE: &str = "https://chat.example";
pub(in crate::api::oauth) const URI: &str = "https://reader.example/private/callback?keep=first";
pub(in crate::api::oauth) const VERIFIER: &str =
    "abcdefghijklmnopqrstuvwxyz123456789abcdefghijklmnopqrstuvwxyz";

pub(in crate::api::oauth) fn pin(state: AppState) -> AppState {
    let mut instance = Instance::ephemeral();
    Arc::get_mut(&mut instance).unwrap().public_url = Some(SITE.parse().unwrap());
    state.with_instance(instance).with_clock(Clock::fixed(NOW))
}

pub(in crate::api::oauth) async fn setup(
    state: &AppState,
    pushed: bool,
) -> (Router, String, String, String) {
    let http = app(state).merge(
        crate::api::instance::oauth_routes(state, ClientIp(ProxyTrust::default()))
            .with_state(state.clone()),
    );
    let session = register(&http, "alice").await;
    let made=ok_body(&http,"POST","/applications",&session,json!({"kind":"oauth","name":"Reading list","redirect_uris":[URI],
        "scopes":["openid","profile","friends","offline_access"],"optional_scopes":["friends"],"require_par":pushed})).await;
    (
        http,
        session,
        made["client_id"].as_str().unwrap().to_owned(),
        made["client_secret"].as_str().unwrap().to_owned(),
    )
}

pub(in crate::api::oauth) fn fields(id: &str) -> String {
    let mut data = form_urlencoded::Serializer::new(String::new());
    data.extend_pairs([
        ("client_id", id),
        ("redirect_uri", URI),
        ("response_type", "code"),
        ("scope", "openid friends email phone address"),
        ("code_challenge_method", "S256"),
        (
            "code_challenge",
            &rchat_identity::pkce::challenge_of(VERIFIER),
        ),
        ("state", "round trip & equals="),
        ("nonce", "one-time nonce"),
    ]);
    data.finish()
}

pub(in crate::api::oauth) async fn send(
    http: &Router,
    path: &str,
    form: Option<&str>,
    basic: Option<(&str, &str)>,
) -> Response {
    let mut req = Request::builder()
        .uri(path)
        .header(header::HOST, "ignored.example")
        .extension(ConnectInfo(
            "203.0.113.5:8080".parse::<SocketAddr>().unwrap(),
        ));
    if let Some((id, secret)) = basic {
        req = req.header(
            header::AUTHORIZATION,
            format!("Basic {}", STANDARD.encode(format!("{id}:{secret}"))),
        );
    }
    let body = if let Some(data) = form {
        req = req
            .method("POST")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        Body::from(data.to_owned())
    } else {
        Body::empty()
    };
    http.clone().call(req.body(body).unwrap()).await.unwrap()
}

pub(in crate::api::oauth) async fn json_response(res: Response) -> Value {
    serde_json::from_slice(&to_bytes(res.into_body(), 65536).await.unwrap()).unwrap()
}

fn location(response: &Response) -> Url {
    assert_eq!(response.status(), StatusCode::SEE_OTHER);
    assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
    response.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

pub(in crate::api::oauth) fn request_path(response: &Response) -> String {
    let address = location(response);
    assert_eq!(address.origin().ascii_serialization(), SITE);
    let handle = address
        .path()
        .strip_prefix("/authorize/")
        .unwrap()
        .strip_suffix('/')
        .unwrap();
    format!("/oauth/requests/{handle}")
}

pub(in crate::api::oauth) fn parameter(url: &Url, name: &str) -> String {
    url.query_pairs()
        .find(|(k, _)| k == name)
        .unwrap()
        .1
        .into_owned()
}

#[tokio::test]
async fn verified_redirect_pkce_and_scope_errors_never_echo_untrusted_text() {
    for (state, temp) in each_db("oauth_authorization_check").await {
        let state = pin(state);
        let (http, _, id, _) = setup(&state, false).await;
        let data = fields(&id);
        for query in [
            fields("unknown"),
            data.replace("reader.example", "unknown.example"),
            format!("{data}&client_id={id}"),
        ] {
            let response = send(&http, "/oauth/authorize", Some(&query), None).await;
            assert_eq!(response.status(), StatusCode::BAD_REQUEST);
            assert!(!response.headers().contains_key(header::LOCATION));
        }
        for (query, error) in [
            (
                data.replace("method=S256", "method=plain"),
                "invalid_request",
            ),
            (
                data.replace("response_type=code", "response_type=token"),
                "unsupported_response_type",
            ),
            (data.replace("scope=openid", "scope=other"), "invalid_scope"),
            (data.replace("friends", "secret-value"), "invalid_scope"),
            (data.replace("friends", "secret-value%22"), "invalid_scope"),
            (format!("{data}&prompt=none+login"), "invalid_request"),
            (format!("{data}&max_age=-1"), "invalid_request"),
            (
                format!("{data}&request=secret-value"),
                "request_not_supported",
            ),
        ] {
            let redirect =
                location(&send(&http, &format!("/oauth/authorize?{query}"), None, None).await);
            assert_eq!(parameter(&redirect, "iss"), SITE);
            assert_eq!(parameter(&redirect, "state"), "round trip & equals=");
            assert_eq!(parameter(&redirect, "keep"), "first");
            assert_eq!(parameter(&redirect, "error"), error);
            let explanation = parameter(&redirect, "error_description");
            assert!(explanation.is_ascii() && !explanation.contains("secret-value"));
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn approval_is_single_use_narrowed_to_the_chosen_permissions_and_sealed() {
    for (state, temp) in each_db_one_connection("oauth_approval").await {
        let state = pin(state);
        let (http, token, id, _) = setup(&state, false).await;
        let request =
            request_path(&send(&http, "/oauth/authorize", Some(&fields(&id)), None).await);
        let display = ok_body(&http, "GET", &request, "", Value::Null).await;
        assert_eq!(display["redirect_host"], "reader.example");
        assert_eq!(display["scopes"], json!(["openid", "friends", "profile"]));
        for hidden in [
            "private/callback",
            "round trip",
            "one-time nonce",
            "code_challenge",
        ] {
            assert!(!display.to_string().contains(hidden));
        }
        let path = format!("{request}/decision");
        let body = json!({"approve":true,"scopes":["openid","profile"]});
        assert_eq!(
            call(&http, "POST", &path, "", body.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        for scopes in [json!(["openid"]), json!(["openid", "profile", "admin"])] {
            assert_eq!(
                call(
                    &http,
                    "POST",
                    &path,
                    &token,
                    json!({"approve":true,"scopes":scopes})
                )
                .await
                .0,
                StatusCode::BAD_REQUEST
            );
        }
        let result = ok_body(&http, "POST", &path, &token, body.clone()).await;
        let redirect: Url = result["redirect_to"].as_str().unwrap().parse().unwrap();
        let code = parameter(&redirect, "code");
        assert_eq!(parameter(&redirect, "state"), "round trip & equals=");
        assert_eq!(parameter(&redirect, "iss"), SITE);
        assert_eq!(
            call(&http, "POST", &path, &token, body).await.0,
            StatusCode::BAD_REQUEST
        );
        let (stored, uid, record, expires): (String, i64, Vec<u8>, i64) = sqlx::query_as(
            "SELECT id,uid,data_sealed,expires_at FROM auth_pending WHERE kind='code'",
        )
        .fetch_one(&state.db)
        .await
        .unwrap();
        assert_eq!(stored, db::secret_key(&code));
        assert!(!String::from_utf8_lossy(&record).contains("one-time nonce"));
        assert_eq!(expires, NOW + 60);
        let mut conn = state.db.acquire().await.unwrap();
        let taken = pending::take(&mut conn, &state.crypt, Kind::Code, uid, &code, NOW)
            .await
            .unwrap();
        let grant: Code = serde_json::from_str(&taken.data).unwrap();
        assert_eq!(grant.scopes, vec!["openid", "profile"]);
        assert_eq!(grant.redirect, URI);
        assert_eq!(grant.nonce.as_deref(), Some("one-time nonce"));
        assert!(rchat_identity::pkce::verifier_ok(
            VERIFIER,
            &grant.challenge
        ));
        drop(conn);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn pushed_request_requires_authentication_is_bound_to_the_client_and_expires() {
    for (state, temp) in each_db("oauth_par").await {
        let state = pin(state);
        let (http, token, id, secret) = setup(&state, true).await;
        let fields = fields(&id);
        let direct = send(&http, "/oauth/authorize", Some(&fields), None).await;
        assert_eq!(parameter(&location(&direct), "error"), "invalid_request");
        assert_eq!(
            send(&http, "/oauth/par", Some(&fields), None)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let other = ok_body(
            &http,
            "POST",
            "/applications",
            &token,
            json!({"kind":"oauth","name":"Second reader","redirect_uris":[URI]}),
        )
        .await;
        let other = other["client_id"].as_str().unwrap();
        for expiry in [false, true] {
            let pushed = send(&http, "/oauth/par", Some(&fields), Some((&id, &secret))).await;
            assert_eq!(pushed.status(), StatusCode::CREATED);
            let data = json_response(pushed).await;
            assert_eq!(data["expires_in"], 60);
            let uri = data["request_uri"].as_str().unwrap();
            let authorize =
                |client: &str| format!("/oauth/authorize?client_id={client}&request_uri={uri}");
            assert_eq!(
                send(&http, &authorize(other), None, None).await.status(),
                StatusCode::BAD_REQUEST
            );
            if expiry {
                state.clock.advance(60);
            }
            let res = send(&http, &authorize(&id), None, None).await;
            if expiry {
                assert_eq!(res.status(), StatusCode::BAD_REQUEST)
            } else {
                request_path(&res);
            }
            assert_eq!(
                send(&http, &authorize(&id), None, None).await.status(),
                StatusCode::BAD_REQUEST
            );
        }
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn silent_requests_require_a_live_covering_grant_on_this_return_host() {
    for (state, temp) in each_db("oauth_silent").await {
        let state = pin(state);
        let (http, token, id, _) = setup(&state, false).await;
        let data = fields(&id);
        let approve = json!({"approve":true,"scopes":["openid","profile","friends"]});
        for (query, account, expected) in [
            ("&prompt=none", "", "login_required"),
            ("&prompt=none", &*token, "consent_required"),
            ("", &*token, "code"),
            ("&prompt=none", &*token, "code"),
            ("&prompt=none&max_age=0", &*token, "login_required"),
        ] {
            let request = request_path(
                &send(
                    &http,
                    &format!("/oauth/authorize?{data}{query}"),
                    None,
                    None,
                )
                .await,
            );
            let result = ok_body(
                &http,
                "POST",
                &format!("{request}/decision"),
                account,
                approve.clone(),
            )
            .await;
            let redirect: Url = result["redirect_to"].as_str().unwrap().parse().unwrap();
            if expected == "code" {
                assert!(!parameter(&redirect, "code").is_empty())
            } else {
                assert_eq!(parameter(&redirect, "error"), expected);
            }
        }
        let request = request_path(
            &send(
                &http,
                &format!("/oauth/authorize?{data}&prompt=login"),
                None,
                None,
            )
            .await,
        );
        let path = format!("{request}/decision");
        assert_eq!(
            call(&http, "POST", &path, &token, approve.clone()).await.0,
            StatusCode::UNAUTHORIZED
        );
        state.clock.advance(30);
        let mut with_password = approve.clone();
        with_password["reauth"] = json!({"password":"pw"});
        ok_body(&http, "POST", &path, &token, with_password).await;
        let signed_in: i64 = sqlx::query_scalar("SELECT auth_time FROM tokens WHERE token=$1")
            .bind(db::secret_key(&token))
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(signed_in, NOW + 30);
        drop(http);
        temp.done(state).await;
    }
}

#[tokio::test]
async fn deny_expiry_and_application_changes_cannot_create_grants() {
    for (state, temp) in each_db("oauth_expired").await {
        let state = pin(state);
        let (http, token, id, _) = setup(&state, false).await;
        let data = fields(&id);
        let url = format!("/oauth/authorize?{data}");
        let request = request_path(&send(&http, &url, None, None).await);
        let path = format!("{request}/decision");
        let result = ok_body(&http, "POST", &path, &token, json!({"approve":false})).await;
        let redirect: Url = result["redirect_to"].as_str().unwrap().parse().unwrap();
        assert_eq!(parameter(&redirect, "error"), "access_denied");
        assert_eq!(parameter(&redirect, "iss"), SITE);
        let approve = json!({"approve":true,"scopes":["openid","profile"]});
        assert_eq!(
            call(&http, "POST", &path, &token, approve.clone()).await.0,
            StatusCode::BAD_REQUEST
        );
        let request = request_path(&send(&http, &url, None, None).await);
        state.clock.advance(600);
        assert_eq!(
            call(&http, "GET", &request, &token, Value::Null).await.0,
            StatusCode::BAD_REQUEST
        );
        let request = request_path(&send(&http, &url, None, None).await);
        ok_body(
            &http,
            "PATCH",
            &format!("/applications/{id}"),
            &token,
            json!({"change":"pause"}),
        )
        .await;
        assert_eq!(
            call(
                &http,
                "POST",
                &format!("{request}/decision"),
                &token,
                approve
            )
            .await
            .0,
            StatusCode::BAD_REQUEST
        );
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM grants")
            .fetch_one(&state.db)
            .await
            .unwrap();
        assert_eq!(n, 0);
        drop(http);
        temp.done(state).await;
    }
}
