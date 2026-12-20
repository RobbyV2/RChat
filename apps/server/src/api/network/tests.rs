use std::sync::Arc;

use axum::extract::ConnectInfo;
use axum::http::HeaderValue;
use serde_json::json;

use super::*;
use crate::api::test_util::{done, temp_state};
use crate::api::trust::testing::{AT, DEVICE_A, Who, get, serve, sign_up, turn_on};
use crate::server::client_ip::ProxyTrust;
use crate::server::proxy_protocol::Connection;

fn proxy(public: bool) -> Arc<Instance> {
    let mut instance = Instance::ephemeral();
    let site = Arc::get_mut(&mut instance).unwrap();
    site.proxy_trust = ProxyTrust::from_config(false, Some("127.0.0.1")).unwrap();
    site.proxy_trust.network_self_public = public;
    instance
}

#[tokio::test]
async fn public_check_has_only_the_callers_address_and_a_separate_rate_limit() {
    let (state, path) = temp_state("network_self").await;
    let state = state
        .with_instance(proxy(false))
        .with_clock(crate::clock::Clock::fixed(AT));
    let app = serve(&state).await;
    let guest = Who::guest("2001:db8:333::77", DEVICE_A);
    let answer = get(&app, &guest, "/network/self").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(
        answer.body,
        json!({
            "client_address": guest.from,
            "family": "ipv6",
            "via": "trusted_proxy",
            "scheme": "http",
            "host": app.addr.to_string(),
        })
    );
    for _ in 1..30 {
        assert_eq!(get(&app, &guest, "/network/self").await.status, 200);
    }
    assert_eq!(get(&app, &guest, "/network/self").await.status, 429);
    turn_on(&state).await;
    let other = Who::guest("192.0.2.11", DEVICE_A);
    assert_eq!(get(&app, &other, "/network/self").await.status, 200);
    assert_eq!(get(&app, &guest, "/pow/status").await.status, 200);
    drop(app);
    done(state, path).await;
}

#[tokio::test]
async fn full_details_are_private_until_explicitly_exposed_for_setup() {
    let (state, path) = temp_state("network_admin").await;
    let state = state.with_instance(proxy(false));
    let app = serve(&state).await;
    let guest = Who::guest("192.0.2.12", DEVICE_A);
    let owner = Who::account("2001:db8::88", &sign_up(&app, "192.0.2.1", "root").await);
    let member = Who::account("192.0.2.13", &sign_up(&app, "192.0.2.13", "oak").await);
    for who in [&guest, &member] {
        assert_eq!(get(&app, who, "/admin/network").await.status, 404);
    }
    let answer = get(&app, &owner, "/admin/network").await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.body["client_address"], owner.from);
    assert_eq!(answer.body["address_group"], "2001:db8::");
    assert_eq!(answer.body["peer_address"], "127.0.0.1");
    assert_eq!(answer.body["source"], "x-forwarded-for");
    assert_eq!(answer.body["peer_trusted"], true);
    assert_eq!(answer.body["trust"]["enabled"], false);
    drop(app);
    let state = state.with_instance(proxy(true));
    let app = serve(&state).await;
    let answer = get(&app, &guest, "/admin/network").await;
    assert_eq!(answer.status, 200);
    assert!(
        answer.body["hints"]
            .to_string()
            .contains("NETWORK_SELF_PUBLIC")
    );
    assert!(
        get(&app, &guest, "/network/self")
            .await
            .body
            .get("peer_address")
            .is_none()
    );
    drop(app);
    done(state, path).await;
}

#[test]
fn hints_distinguish_untrusted_headers_and_missing_balancer_headers() {
    let peer = "127.0.0.1:1122".parse().unwrap();
    let mut ext = Extensions::new();
    ext.insert(ConnectInfo(Connection { peer, source: None }));
    let mut headers = HeaderMap::new();
    headers.insert("x-forwarded-for", HeaderValue::from_static("192.0.2.4"));
    let direct = diagnostics(&Instance::ephemeral(), &ext, &headers, false, false).unwrap();
    assert_eq!(direct.source, "peer");
    assert_eq!(direct.request.via, "direct");
    assert!(direct.hints.iter().any(|h| h.contains("TRUSTED_PROXIES")));
    let mut site = proxy(false);
    let checked = diagnostics(&site, &ext, &headers, false, false).unwrap();
    assert_eq!(checked.source, "x-forwarded-for");
    assert!(
        checked
            .hints
            .iter()
            .any(|h| h.contains("X-Forwarded-Proto"))
    );
    headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
    assert!(
        diagnostics(&site, &ext, &headers, false, false)
            .unwrap()
            .hints
            .is_empty()
    );
    Arc::get_mut(&mut site).unwrap().proxy_trust.protocol = Mode::Optional;
    ext.insert(ConnectInfo(Connection {
        peer,
        source: Some(ProxySource::Missing(peer.ip())),
    }));
    let missing = diagnostics(&site, &ext, &headers, false, false).unwrap();
    assert_eq!(missing.request.client_address, "127.0.0.1");
    assert_eq!(missing.proxy_protocol, "optional");
    assert_eq!(missing.request.scheme, "http");
    for check in ["matches the proxy", "no PROXY header", "optional"] {
        assert!(missing.hints.iter().any(|h| h.contains(check)));
    }
}
