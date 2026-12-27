use std::collections::BTreeMap;

use axum::http::Method;
use serde_json::{Value, json};

use super::{Class, Why, classify};
use crate::api::openapi::tests::registered_routes;

fn class(method: &str, path: &str) -> Class {
    classify(&method.parse::<Method>().expect("method"), path)
}

/// Every route under the API root as (METHOD, path under the root).
fn routes() -> Vec<(String, String)> {
    registered_routes()
        .into_iter()
        .filter_map(|(method, path)| {
            Some((
                method.to_uppercase(),
                path.strip_prefix("/api/v1")?.to_string(),
            ))
        })
        .collect()
}

#[test]
fn a_route_without_a_line_is_a_read_or_a_write_by_its_method() {
    for (method, want) in [
        ("GET", Class::Read),
        ("HEAD", Class::Read),
        ("POST", Class::Write),
        ("PUT", Class::Write),
        ("PATCH", Class::Write),
        ("DELETE", Class::Write),
        ("OPTIONS", Class::Write),
    ] {
        assert_eq!(
            class(method, "/a/route/of/a/later/release"),
            want,
            "{method}"
        );
        assert_eq!(class(method, "/me"), want, "{method} /me");
    }
    for (method, path, want) in [
        ("POST", "/instance", Class::Write),
        ("POST", "/settings", Class::Write),
        ("DELETE", "/auth/words/alice", Class::Write),
        ("GET", "/auth/login", Class::Read),
        ("GET", "/servers", Class::Read),
        ("POST", "/servers/lobby", Class::Write),
        ("POST", "/servers/lobby/channels/more", Class::Write),
        ("PATCH", "/servers/lobby/webhooks/7", Class::Write),
        ("GET", "/media", Class::Read),
        ("POST", "/media/7", Class::Write),
        ("POST", "/ws", Class::Write),
        ("POST", "/search", Class::Write),
        ("POST", "/p2p/hooks/7/token", Class::Create),
        ("GET", "/p2p/hooks/7/posts", Class::Read),
        ("POST", "/p2p/hooks/7/posts/ack", Class::Write),
        ("POST", "/auth/oidc/authentik/start", Class::Write),
        ("GET", "/webhooks/7", Class::Read),
        ("POST", "/webhooks/7/abc/extra", Class::Write),
    ] {
        assert_eq!(class(method, path), want, "{method} {path}");
    }
    assert_eq!(class("GET", "//health/"), Class::Exempt(Why::Bootstrap));
}

#[test]
fn the_listed_routes_have_their_classes() {
    for (word, method, paths) in [
        (
            "create",
            "POST",
            &[
                "/applications",
                "/me/tokens",
                "/servers",
                "/servers/x/channels",
                "/servers/x/apps",
                "/dms/5/apps",
                "/servers/x/categories",
                "/servers/x/separators",
                "/servers/x/roles",
                "/servers/x/passwords",
                "/servers/x/webhooks",
                "/servers/x/outgoing_webhooks",
                "/servers/x/widgets",
                "/servers/x/automations",
                "/servers/x/join",
                "/dms",
                "/friends/requests",
                "/config_shares",
                "/reports",
                "/messages/bulk_delete",
                "/bridge/join",
                "/servers/x/webhooks/1/token",
                "/servers/x/outgoing_webhooks/1/secret",
                "/servers/x/outgoing_webhooks/1/test",
                "/p2p/hooks",
                "/p2p/out_hooks",
                "/p2p/hooks/1/token",
                "/p2p/out_hooks/1/secret",
                "/p2p/out_hooks/1/test",
            ][..],
        ),
        (
            "search",
            "GET",
            &[
                "/search",
                "/server_search",
                "/servers/x/available",
                "/servers/x/members/search",
                "/users/search",
                "/gifs/search",
                "/p2p/listing_search",
            ][..],
        ),
        (
            "upload",
            "POST",
            &[
                "/media",
                "/remote/peer.example/media",
                "/apps/7/sheets/book/import",
            ][..],
        ),
        (
            "upload",
            "PUT",
            &[
                "/applications/x/icon",
                "/me/p2p_backup/k",
                "/me/avatar",
                "/servers/x/icon",
                "/servers/x/profile/avatar",
            ][..],
        ),
        (
            "media",
            "GET",
            &[
                "/media/1",
                "/remote/peer.example/media/1",
                "/users/alice/posts/42/media",
                "/messages/1/embeds/0/image",
                "/link_previews/image",
                "/gifs/file",
            ][..],
        ),
        ("read", "POST", &["/apps/7/query"][..]),
        (
            "write",
            "POST",
            &[
                "/apps/7/write",
                "/apps/7/import",
                "/apps/7/open",
                "/apps/7/grants",
                "/apps/7/signals",
            ][..],
        ),
        ("write", "DELETE", &["/dms/5/apps", "/apps/7"][..]),
        ("realtime", "GET", &["/ws"][..]),
        ("realtime", "POST", &["/relay/ticket"][..]),
        (
            "signin",
            "POST",
            &[
                "/auth/register",
                "/auth/login",
                "/auth/recovery/challenge",
                "/auth/recovery",
                "/auth/oidc/exchange",
                "/auth/oidc/exchange/confirmation",
                "/auth/forward/exchange",
                "/auth/second_factor",
                "/auth/move",
                "/servers/x/guest_access",
                "/widgets/1/guest-access",
            ][..],
        ),
    ] {
        for path in paths {
            assert_eq!(class(method, path).word(), word, "{method} {path}");
        }
    }
    assert_eq!(class("POST", "/auth/register"), Class::Register);
    assert_eq!(class("POST", "/auth/login"), Class::Signin);
    assert_eq!(class("HEAD", "/media/1"), Class::Media);
}

/// Every route that needs no token, with why. A route joins this list only with its reason.
const EXEMPT: [(&str, &str, Why); 30] = [
    ("GET", "/health", Why::Bootstrap),
    ("GET", "/ready", Why::Bootstrap),
    ("GET", "/instance", Why::Bootstrap),
    ("GET", "/settings", Why::Bootstrap),
    ("GET", "/brand", Why::Bootstrap),
    ("GET", "/auth/words/{username}", Why::Bootstrap),
    ("GET", "/webhooks/{id}/{token}", Why::OtherService),
    ("POST", "/webhooks/{id}/{token}", Why::OtherService),
    (
        "PATCH",
        "/webhooks/{id}/{token}/messages/{message_id}",
        Why::OtherService,
    ),
    (
        "DELETE",
        "/webhooks/{id}/{token}/messages/{message_id}",
        Why::OtherService,
    ),
    ("POST", "/p2p/hooks/{id}/{token}", Why::OtherService),
    (
        "POST",
        "/auth/oidc/{provider}/backchannel_logout",
        Why::OtherService,
    ),
    ("GET", "/internal/bridge/link", Why::OtherService),
    ("GET", "/auth/oidc/{provider}/start", Why::Navigation),
    ("GET", "/auth/oidc/{provider}/callback", Why::Navigation),
    ("GET", "/widgets/{id}/framing", Why::Navigation),
    ("GET", "/applications/{id}/icon", Why::Image),
    ("GET", "/avatars/{file}", Why::Image),
    ("GET", "/avatars/{id}/{size}", Why::Image),
    ("GET", "/avatars/{id}/{size}/animated", Why::Image),
    ("GET", "/openapi.json", Why::Docs),
    ("GET", "/sfu/ws", Why::Socket),
    ("GET", "/move/relay", Why::Socket),
    ("GET", "/relay/stream", Why::Socket),
    ("GET", "/p2p/pipe", Why::Socket),
    ("GET", "/network/self", Why::Bootstrap),
    ("POST", "/pow/challenge", Why::Bootstrap),
    ("POST", "/pow/token", Why::Bootstrap),
    ("POST", "/pow/pass", Why::Bootstrap),
    ("GET", "/pow/status", Why::Bootstrap),
];

#[test]
fn only_the_listed_routes_need_no_token() {
    let mut exempt: Vec<(String, String, Why)> = routes()
        .into_iter()
        .filter_map(|(method, path)| match class(&method, &path) {
            Class::Exempt(why) => Some((method, path, why)),
            _ => None,
        })
        .collect();
    exempt.sort();
    let registered: Vec<(String, String)> = routes();
    let mut listed: Vec<(String, String, Why)> = EXEMPT
        .into_iter()
        .filter(|(method, path, _)| registered.iter().any(|(m, p)| m == method && p == path))
        .map(|(method, path, why)| (method.to_string(), path.to_string(), why))
        .collect();
    listed.sort();
    assert_eq!(exempt, listed);
    for (method, path, why) in EXEMPT {
        assert_eq!(class(method, path), Class::Exempt(why), "{method} {path}");
    }
    assert_eq!(class("HEAD", "/health"), Class::Exempt(Why::Bootstrap));
    assert_eq!(class("POST", "/pow/pass"), Class::Exempt(Why::Bootstrap));
    assert_eq!(
        class("GET", "/swagger-ui/index.html"),
        Class::Exempt(Why::Docs)
    );
}

/// `assets/trust_classes.json`: the default costs and every route whose class is not its
/// method's. `UPDATE_FIXTURES=1` writes it.
#[test]
fn the_class_table_is_current() {
    let rates = rchat_pow::service::Rates::default();
    let mut classes: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut exempt: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut routes = routes();
    routes.sort_by(|a, b| (&a.1, &a.0).cmp(&(&b.1, &b.0)));
    for (method, path) in routes {
        let line = format!("{method} {path}");
        match class(&method, &path) {
            Class::Read if matches!(method.as_str(), "GET" | "HEAD") => {}
            Class::Write if !matches!(method.as_str(), "GET" | "HEAD") => {}
            Class::Exempt(why) => exempt.entry(why.word()).or_default().push(line),
            Class::Register => classes.entry("signin_all").or_default().push(line),
            other => classes.entry(other.word()).or_default().push(line),
        }
    }
    // POST queries carry filters rather than changes. Do not drop their
    // override simply because the class itself is another verb's default.
    assert_eq!(classes["read"], ["POST /apps/{app}/query"]);
    assert!(!classes.contains_key("write"));
    let table = json!({
        "v": 1,
        "default": {"GET": "read", "HEAD": "read", "other": "write"},
        "costs": serde_json::to_value(rates).expect("rates"),
        "routes": classes,
        "exempt": exempt,
    });
    let text = format!("{}\n", serde_json::to_string_pretty(&table).expect("json"));
    let file =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/trust_classes.json");
    if crate::config::test_env("UPDATE_FIXTURES").is_some() {
        std::fs::write(&file, &text).expect("write");
    }
    let committed: Value =
        serde_json::from_str(&std::fs::read_to_string(&file).unwrap_or_default())
            .unwrap_or(Value::Null);
    assert!(
        committed == table,
        "assets/trust_classes.json is out of date: run `UPDATE_FIXTURES=1 cargo test -p rchat-server trust::classes`"
    );
    assert!(text.is_ascii());
}
