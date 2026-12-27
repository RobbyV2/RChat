#[path = "web_path.rs"]
mod web_path;

use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    extract::{OriginalUri, Request},
    http::{StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
};
use hyper::upgrade::OnUpgrade;
use hyper_util::client::legacy::{Client, connect::HttpConnector};
use hyper_util::rt::{TokioExecutor, TokioIo};

type ProxyClient = Client<HttpConnector, Body>;

/// Idle connections to the frontend close here before Next's keep-alive (5 s) closes them there.
fn proxy_client() -> ProxyClient {
    Client::builder(TokioExecutor::new())
        .pool_idle_timeout(std::time::Duration::from_secs(4))
        .build_http()
}

/// A page read (GET or HEAD without a body) again, to send on another connection when the one
/// it went out on closed before answering.
fn read_again(req: &Request) -> Option<Request> {
    let headers = req.headers();
    let empty = !headers.contains_key(hyper::header::CONTENT_LENGTH)
        && !headers.contains_key(hyper::header::TRANSFER_ENCODING);
    if !matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD) || !empty {
        return None;
    }
    let mut again = Request::new(Body::empty());
    *again.method_mut() = req.method().clone();
    *again.uri_mut() = req.uri().clone();
    *again.version_mut() = req.version();
    *again.headers_mut() = headers.clone();
    Some(again)
}
use crate::config::AppConfig;
use crate::limits::{Limits, http};
use crate::peerjs::Peers;
use crate::server::branded;
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

/// `router` behind a general bucket of its own (`RATE_LIMIT_BURST`, `RATE_LIMIT_PER_SECOND`).
fn limited(router: Router, key: ClientIp, limits: &Limits) -> Router {
    let bucket = http::bucket(limits.rate_limit_burst, limits.rate_limit_per_second);
    router.layer(http::layer(bucket, key))
}

/// The API versions this server serves, each under `/api/<version>`.
pub const VERSIONS: [&str; 1] = ["v1"];

/// The version `/api/...` without a version segment resolves to.
pub const LATEST: &str = "v1";

/// What answers the paths outside the API.
#[derive(Clone)]
pub enum Frontend {
    /// The Next server at this URL.
    Proxy(Arc<str>),
    /// This service. It never sees `/api` paths.
    Service(Router),
}

pub fn register_routes(
    frontend: Option<Frontend>,
    peers: Option<Peers>,
    config: &AppConfig,
    state: AppState,
) -> Router {
    let signaling = peers.map(|peers| {
        let key = ClientIp(config.proxy_trust.clone());
        limited(peers.routes(key.clone()), key, &state.limits)
    });
    let router = api_router(config, state.clone());
    let router = router.merge(crate::fed::routes(state.clone()));
    let router = if config.roles.api || config.roles.web {
        let pages = Router::new()
            .merge(crate::activitypub::routes())
            .route(
                "/forward-auth",
                axum::routing::get(crate::api::forward_auth::start),
            )
            .with_state(state.clone());
        router.merge(limited(
            pages,
            ClientIp(config.proxy_trust.clone()),
            &state.limits,
        ))
    } else {
        router
    };
    let router = match signaling {
        Some(signaling) => router.merge(signaling),
        None => router,
    };
    let router = match config.roles.api || config.roles.web {
        true => router.merge(crate::server::docs::routes(
            config.docs_dir(),
            state.clone(),
            match &frontend {
                // Embedded distributions carry their own docs. Only use a
                // directory on the host when the operator explicitly set one.
                Some(Frontend::Service(service))
                    if config
                        .docs_dir
                        .as_deref()
                        .is_none_or(|s| s.trim().is_empty()) =>
                {
                    Some(service.clone())
                }
                _ => None,
            },
        )),
        false => router,
    };
    let checked = (state.clone(), ClientIp(config.proxy_trust.clone()));
    let gate = axum::middleware::from_fn_with_state(checked, crate::api::trust::pages::page_gate);
    let router = match frontend {
        Some(Frontend::Proxy(url)) => {
            let client: ProxyClient = proxy_client();
            let pages = state.clone();
            let site = Router::new()
                .fallback(move |OriginalUri(asked): OriginalUri, mut req: Request| {
                    *req.uri_mut() = asked;
                    let url = Arc::clone(&url);
                    let client = client.clone();
                    let state = pages.clone();
                    async move { branded_frontend(state, url, client, req).await }
                })
                .layer(gate);
            router.fallback_service(site)
        }
        Some(Frontend::Service(service)) => {
            router.fallback_service(outside_api(service).layer(gate))
        }
        None => router,
    };
    let router = if config.security_log {
        crate::log::security::observe(
            router,
            ClientIp(config.proxy_trust.clone()),
            state.clock.clone(),
        )
    } else {
        router
    };
    resolve_versions(router)
        .layer(axum::middleware::from_fn(provider_headers))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::infrastructure::domains::bind,
        ))
}

async fn provider_headers(req: Request, next: Next) -> axum::response::Response {
    use axum::http::{HeaderValue, header};
    let path = web_path::without_owner(req.uri().path());
    let handoff = path == "/handoff" || path.starts_with("/handoff/");
    let protected = [
        "/authorize",
        "/device",
        "/logout",
        "/_rchat/proxy",
        "/handoff",
    ]
    .iter()
    .any(|prefix| {
        path == *prefix
            || path
                .strip_prefix(*prefix)
                .is_some_and(|suffix| suffix.starts_with('/'))
    });
    let mut response = next.run(req).await;
    if protected {
        let headers = response.headers_mut();
        headers.append(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
        if handoff {
            headers.append(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
                "base-uri 'none'; object-src 'none'; connect-src 'self'; frame-src 'none'; script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'"
            ));
            headers.insert(
                "cross-origin-opener-policy",
                HeaderValue::from_static("same-origin"),
            );
        }
        headers.insert(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    response
}

/// `service` for the paths outside the API, as the client asked for them. API paths without a
/// route stay 404.
fn outside_api(service: Router) -> Router {
    Router::new()
        .fallback_service(service)
        .layer(axum::middleware::from_fn(
            |OriginalUri(asked): OriginalUri, mut req: Request, next: Next| async move {
                if api_rest(asked.path()).is_some()
                    || web_path::social(asked.path()) == web_path::SocialPath::Reserved
                {
                    return StatusCode::NOT_FOUND.into_response();
                }
                *req.uri_mut() = asked;
                next.run(req).await
            },
        ))
}

/// What follows `/api` in `path`, when it is an API path.
fn api_rest(path: &str) -> Option<&str> {
    path.strip_prefix("/api")
        .filter(|rest| rest.is_empty() || rest.starts_with('/'))
}

pub(crate) fn api_router(config: &AppConfig, state: AppState) -> Router {
    let key = ClientIp(config.proxy_trust.clone());
    let (api_routes, downloads) = crate::api::grouped_routes(
        state.clone(),
        &config.roles,
        key.clone(),
        config.swagger_ui.as_deref(),
    );
    let api_routes = limited(
        api_routes.with_state(state.clone()),
        key.clone(),
        &state.limits,
    )
    .merge(downloads.with_state(state.clone()));
    let scim = crate::api::scim::routes(state.clone(), key.clone(), config.roles.api);
    let well_known = match config.roles.api {
        true => limited(
            crate::api::instance::well_known_routes()
                .merge(crate::api::instance::oauth_routes(&state, key.clone()))
                .merge(crate::api::brand::asset_routes())
                .with_state(state.clone()),
            key,
            &state.limits,
        )
        .merge(crate::api::instance::proxy_checks().with_state(state.clone())),
        false => Router::new(),
    };
    Router::new()
        .nest(
            "/api/v1",
            crate::api::health::routes()
                .with_state(state)
                .merge(api_routes),
        )
        .merge(well_known)
        .merge(scim)
        .layer(axum::middleware::map_response(
            |mut res: Response| async move {
                refuse_framing(res.headers_mut());
                res
            },
        ))
}

/// Whether a `Content-Security-Policy` value has a `frame-ancestors` directive.
fn names_frame_ancestors(policy: &[u8]) -> bool {
    policy.split(|b| *b == b';').any(|directive| {
        directive
            .split(|b| b.is_ascii_whitespace())
            .find(|word| !word.is_empty())
            .is_some_and(|name| name.eq_ignore_ascii_case(b"frame-ancestors"))
    })
}

/// Adds a `frame-ancestors 'none'` policy to a response unless one of its policies already says
/// who may frame it. Each policy header applies on its own, so the others stay as they are.
pub(crate) fn refuse_framing(headers: &mut axum::http::HeaderMap) {
    let csp = axum::http::header::CONTENT_SECURITY_POLICY;
    let named = headers
        .get_all(&csp)
        .iter()
        .any(|v| names_frame_ancestors(v.as_bytes()));
    if !named {
        headers.append(
            csp,
            axum::http::HeaderValue::from_static("frame-ancestors 'none'"),
        );
    }
}

/// `router` behind the version rewrite, which runs before routing so every route, limiter and
/// role sees the resolved path.
pub(crate) fn resolve_versions(router: Router) -> Router {
    Router::new()
        .fallback_service(router)
        .layer(axum::middleware::map_request(|req: Request| async move {
            resolve_version(req)
        }))
}

fn resolve_version(mut req: Request) -> Request {
    let Some(path) = resolved(req.uri().path()) else {
        return req;
    };
    let path_query = match req.uri().query() {
        Some(query) => format!("{path}?{query}"),
        None => path,
    };
    let mut parts = req.uri().clone().into_parts();
    parts.path_and_query = path_query.parse().ok();
    if let Ok(uri) = Uri::from_parts(parts) {
        *req.uri_mut() = uri;
    }
    req
}

/// `path` under `/api/{LATEST}` when it is an `/api` path without a version.
fn resolved(path: &str) -> Option<String> {
    let rest = api_rest(path)?;
    let segment = rest.split('/').nth(1).unwrap_or("");
    match VERSIONS.contains(&segment) {
        true => None,
        false => Some(format!("/api/{LATEST}{rest}")),
    }
}

const DEV_HMR: [&str; 2] = ["/_next/hmr", "/_next/webpack-hmr"];
#[cfg(not(test))]
const UPGRADE_WAIT: std::time::Duration = std::time::Duration::from_secs(5);
#[cfg(test)]
const UPGRADE_WAIT: std::time::Duration = std::time::Duration::from_millis(200);
const DEV_ENDPOINTS: [&str; 9] = [
    "/__nextjs_attach-nodejs-inspector",
    "/__nextjs_devtools_config",
    "/__nextjs_disable_dev_indicator",
    "/__nextjs_launch-editor",
    "/__nextjs_original-stack-frame",
    "/__nextjs_original-stack-frames",
    "/__nextjs_restart_dev",
    "/__nextjs_server_status",
    "/__nextjs_source-map",
];

fn frontend_refusal(req: &Request) -> Option<Response> {
    let path = req.uri().path();
    let headers = req.headers();
    if headers.contains_key("next-action")
        || web_path::social(path) == web_path::SocialPath::Reserved
    {
        return Some(StatusCode::NOT_FOUND.into_response());
    }
    if headers.contains_key(hyper::header::UPGRADE) && !DEV_HMR.contains(&path) {
        return Some(StatusCode::NOT_FOUND.into_response());
    }
    match *req.method() {
        hyper::Method::GET | hyper::Method::HEAD => None,
        _ if DEV_ENDPOINTS.contains(&path) => None,
        _ => Some(
            (
                StatusCode::METHOD_NOT_ALLOWED,
                [(hyper::header::ALLOW, "GET, HEAD")],
            )
                .into_response(),
        ),
    }
}

/// The frontend's answer to `req`, with the instance's brand where it sets one: its manifest
/// and its mark in place of the web app's own, and its app name in the titles of pages. An
/// instance without a brand gets the frontend's answer as it is.
async fn branded_frontend(
    state: AppState,
    proxy_url: Arc<str>,
    client: ProxyClient,
    mut req: Request,
) -> Response {
    let reads = matches!(*req.method(), hyper::Method::GET | hyper::Method::HEAD);
    if !reads || frontend_refusal(&req).is_some() {
        return proxy_to_frontend(proxy_url, client, req).await;
    }
    let brand = &crate::infrastructure::domains::brand_for(&state).await;
    if !brand.is_set() {
        return proxy_to_frontend(proxy_url, client, req).await;
    }
    if let Some(answer) = branded::file(&state, brand, req.uri().path()).await {
        return answer;
    }
    let retitle = *req.method() == hyper::Method::GET
        && branded::retitles(brand)
        && branded::wants_html(req.headers());
    if !retitle {
        return proxy_to_frontend(proxy_url, client, req).await;
    }
    for name in [
        hyper::header::ACCEPT_ENCODING,
        hyper::header::IF_NONE_MATCH,
        hyper::header::IF_MODIFIED_SINCE,
    ] {
        req.headers_mut().remove(name);
    }
    let answer = proxy_to_frontend(proxy_url, client, req).await;
    branded::retitled(answer, brand.app()).await
}

async fn proxy_to_frontend(proxy_url: Arc<str>, client: ProxyClient, mut req: Request) -> Response {
    if let Some(refused) = frontend_refusal(&req) {
        return refused;
    }
    let path_query = req
        .uri()
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or(req.uri().path());

    let new_uri = format!("{proxy_url}{path_query}");
    match new_uri.parse() {
        Ok(uri) => *req.uri_mut() = uri,
        Err(e) => {
            tracing::error!("Failed to parse URI {new_uri}: {e}");
            return (StatusCode::INTERNAL_SERVER_ERROR, "Invalid URI").into_response();
        }
    }

    if let Ok(proxy_uri) = proxy_url.parse::<hyper::Uri>()
        && let Some(host) = proxy_uri.host()
    {
        let host_val = match proxy_uri.port_u16() {
            Some(port) => format!("{host}:{port}"),
            None => host.to_string(),
        };
        if let Ok(hv) = host_val.parse() {
            req.headers_mut().insert(hyper::header::HOST, hv);
        }
    }

    let client_upgrade = req.extensions_mut().remove::<OnUpgrade>();

    let again = client_upgrade.is_none().then(|| read_again(&req)).flatten();
    let sent = client.request(req);
    let answered = match client_upgrade {
        Some(_) => match tokio::time::timeout(UPGRADE_WAIT, sent).await {
            Ok(answered) => answered,
            Err(_) => return StatusCode::GATEWAY_TIMEOUT.into_response(),
        },
        None => match (sent.await, again) {
            (Err(e), Some(again)) if !e.is_connect() => client.request(again).await,
            (answered, _) => answered,
        },
    };

    match answered {
        Ok(mut response) => {
            if response.status() == StatusCode::SWITCHING_PROTOCOLS
                && let Some(client_upgrade) = client_upgrade
            {
                let backend_upgrade = hyper::upgrade::on(&mut response);
                tokio::spawn(async move {
                    match (client_upgrade.await, backend_upgrade.await) {
                        (Ok(client_io), Ok(backend_io)) => {
                            let mut client_io = TokioIo::new(client_io);
                            let mut backend_io = TokioIo::new(backend_io);
                            let _ = tokio::io::copy_bidirectional(&mut client_io, &mut backend_io)
                                .await;
                        }
                        (Err(e), _) | (_, Err(e)) => tracing::error!("Upgrade error: {e}"),
                    }
                });
            }
            response.into_response()
        }
        Err(e) => {
            tracing::error!("Proxy error: {e}");
            (StatusCode::BAD_GATEWAY, "Frontend server not available").into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(method: &str, path: &str, headers: &[(&str, &str)]) -> Request {
        let mut builder = Request::builder().method(method).uri(path);
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        builder.body(Body::empty()).expect("request")
    }

    fn status(r: Request) -> Option<StatusCode> {
        frontend_refusal(&r).map(|res| res.status())
    }

    #[tokio::test]
    async fn provider_pages_refuse_framing_and_keep_request_handles_private() {
        use axum::http::header;
        use tower_service::Service;
        let router = Router::new()
            .fallback(|| async { "page" })
            .layer(axum::middleware::from_fn(provider_headers));
        for path in [
            "/authorize/rcs_test/",
            "/@alice@chat.example/authorize/rcs_test/",
            "/logout",
            "/device/",
            "/_rchat/proxy/continue",
            "/handoff/",
            "/handoff/return/",
        ] {
            let response = router.clone().call(req("GET", path, &[])).await.unwrap();
            let h = response.headers();
            assert_eq!(h[header::CONTENT_SECURITY_POLICY], "frame-ancestors 'none'");
            assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
            assert_eq!(h[header::CACHE_CONTROL], "private, no-store");
            assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
            if path.starts_with("/handoff/") {
                assert_eq!(h["cross-origin-opener-policy"], "same-origin");
                assert!(
                    h.get_all(header::CONTENT_SECURITY_POLICY)
                        .iter()
                        .any(|v| v.to_str().unwrap().contains("connect-src 'self'"))
                );
            }
        }
        for path in ["/widget/", "/devices", "/api/v1/oauth/requests/rcs_test"] {
            let response = router.clone().call(req("GET", path, &[])).await.unwrap();
            assert!(!response.headers().contains_key(header::X_FRAME_OPTIONS));
        }
    }

    #[test]
    fn framing_is_refused_without_dropping_a_policy_of_its_own() {
        use axum::http::header::CONTENT_SECURITY_POLICY as CSP;
        let after = |values: &[&[u8]]| {
            let mut headers = axum::http::HeaderMap::new();
            for v in values {
                headers.append(CSP, axum::http::HeaderValue::from_bytes(v).expect("value"));
            }
            refuse_framing(&mut headers);
            headers
                .get_all(CSP)
                .iter()
                .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(after(&[]), ["frame-ancestors 'none'"]);
        assert_eq!(
            after(&[b"default-src 'none'; sandbox"]),
            ["default-src 'none'; sandbox", "frame-ancestors 'none'"]
        );
        assert_eq!(
            after(&[b"Frame-Ancestors https://a.example"]),
            ["Frame-Ancestors https://a.example"]
        );
        assert_eq!(
            after(&[b"default-src 'self';  frame-ancestors 'self'"]),
            ["default-src 'self';  frame-ancestors 'self'"]
        );
        assert_eq!(
            after(&[b"report-uri /x/frame-ancestors"]),
            ["report-uri /x/frame-ancestors", "frame-ancestors 'none'"]
        );
        assert_eq!(
            after(&[b"default-src 'none'", b"frame-ancestors 'self'"]),
            ["default-src 'none'", "frame-ancestors 'self'"]
        );
        assert_eq!(
            after(&[b"img-src https://\xc3\xa9.example"]),
            ["img-src https://\u{e9}.example", "frame-ancestors 'none'"]
        );
    }

    #[test]
    fn unversioned_api_paths_resolve_to_the_latest_version() {
        assert!(VERSIONS.contains(&LATEST));
        let latest = |rest: &str| Some(format!("/api/{LATEST}{rest}"));
        assert_eq!(resolved("/api/me"), latest("/me"));
        assert_eq!(resolved("/api"), latest(""));
        assert_eq!(resolved("/api/"), latest("/"));
        assert_eq!(resolved("/api/ws"), latest("/ws"));
        assert_eq!(
            resolved("/api/servers/v1/members"),
            latest("/servers/v1/members")
        );
        assert_eq!(resolved("/api/v1x/me"), latest("/v1x/me"));
        for version in VERSIONS {
            for kept in [
                format!("/api/{version}"),
                format!("/api/{version}/"),
                format!("/api/{version}/me"),
            ] {
                assert_eq!(resolved(&kept), None, "{kept}");
            }
        }
        for kept in ["/apis/me", "/", "/login", "/.well-known/rchat", "/s/api/me"] {
            assert_eq!(resolved(kept), None, "{kept}");
        }
        let resolve = |uri: &str| {
            resolve_version(
                Request::builder()
                    .uri(uri)
                    .body(Body::empty())
                    .expect("req"),
            )
            .uri()
            .to_string()
        };
        assert_eq!(
            resolve("/api/search?q=a%20b&x=1"),
            format!("/api/{LATEST}/search?q=a%20b&x=1")
        );
        assert_eq!(resolve("/api/v1/me?x=1"), "/api/v1/me?x=1");
        assert_eq!(resolve("/login?next=/api/me"), "/login?next=/api/me");
    }

    #[test]
    fn the_frontend_proxy_only_forwards_page_traffic() {
        assert_eq!(status(req("GET", "/", &[])), None);
        assert_eq!(status(req("HEAD", "/s/rchat/", &[("rsc", "1")])), None);
        for hmr in DEV_HMR {
            assert_eq!(status(req("GET", hmr, &[("upgrade", "websocket")])), None);
        }
        assert_eq!(
            status(req("POST", "/__nextjs_original-stack-frames", &[])),
            None
        );
        for probe in [
            req("POST", "/", &[("next-action", "x")]),
            req(
                "GET",
                "/",
                &[("next-action", "71039463937fee66205500a659a835c340716e9a")],
            ),
            req("GET", "/", &[("upgrade", "websocket")]),
            req("GET", "/x", &[("upgrade", "h2c")]),
        ] {
            assert_eq!(status(probe), Some(StatusCode::NOT_FOUND));
        }
        for sneaky in [
            "/__nextjs_x/../",
            "/__nextjs_source-map/../../",
            "/__nextjs_source%2Dmap",
            "/__nextjs_",
        ] {
            assert_eq!(
                status(req("POST", sneaky, &[])),
                Some(StatusCode::METHOD_NOT_ALLOWED)
            );
        }
        for method in ["POST", "PUT", "DELETE", "PATCH"] {
            assert_eq!(
                status(req(method, "/login", &[])),
                Some(StatusCode::METHOD_NOT_ALLOWED)
            );
        }
    }

    #[tokio::test]
    async fn only_social_pages_reach_the_web_fallback() {
        use tower_service::Service;

        let embedded =
            outside_api(Router::new().fallback(|uri: Uri| async move { uri.to_string() }));
        for (path, expected) in [
            ("/user/first.last", StatusCode::OK),
            ("/users/r%C3%A9sum%C3%A9/", StatusCode::OK),
            ("/users/alice/posts/42/?server=club", StatusCode::OK),
            ("/users/alice/posts/01/", StatusCode::NOT_FOUND),
            ("/users/alice/posts/42/media", StatusCode::NOT_FOUND),
            ("/ap/users/alice", StatusCode::NOT_FOUND),
            ("/.well-known/webfinger", StatusCode::NOT_FOUND),
        ] {
            let request = || req("GET", path, &[("accept", "text/html")]);
            assert_eq!(
                status(request()).unwrap_or(StatusCode::OK),
                expected,
                "{path}"
            );
            let res = embedded.clone().call(request()).await.unwrap();
            assert_eq!(res.status(), expected, "{path}");
            if expected == StatusCode::OK {
                let body = axum::body::to_bytes(res.into_body(), 256).await.unwrap();
                assert_eq!(body, path);
            }
        }
    }

    /// A frontend that answers every request with its request target.
    async fn echo_frontend() -> (String, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let held = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0; 4096];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).to_string();
                let target = head.split(' ').nth(1).unwrap_or("").to_string();
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{target}",
                    target.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (url, held)
    }

    #[tokio::test]
    async fn the_frontend_sees_the_path_the_client_asked_for() {
        let (url, frontend) = echo_frontend().await;
        let (state, path) = crate::api::test_util::temp_state("frontend_path").await;
        let config = AppConfig::without_frontend();
        let app = register_routes(
            Some(Frontend::Proxy(Arc::from(url))),
            None,
            &config,
            state.clone(),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let server = tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await;
        });
        for target in ["/login?x=1", "/api/nope?x=1", "/api/v1/nope", "/api"] {
            let body = reqwest::get(format!("{base}{target}"))
                .await
                .expect("get")
                .text()
                .await
                .expect("body");
            assert_eq!(body, target);
        }
        server.abort();
        frontend.abort();
        crate::api::test_util::done(state, path).await;
    }

    #[tokio::test]
    async fn the_docs_are_served_before_the_frontend_in_both_modes() {
        let (url, frontend) = echo_frontend().await;
        let (state, path) = crate::api::test_util::temp_state("frontend_docs").await;
        let dir = std::env::temp_dir().join(format!("rchat-docs-routes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        std::fs::write(dir.join("index.html"), "the docs").expect("write");
        let mut full = AppConfig::defaults();
        full.docs_dir = Some(dir.display().to_string());
        let mut api_only = full.clone();
        api_only.roles.web = false;
        let mut gateway = full.clone();
        gateway.roles = crate::config::Roles {
            gateway: true,
            ..crate::config::Roles::NONE
        };
        let mut web_only = full.clone();
        web_only.roles = crate::config::Roles {
            web: true,
            ..crate::config::Roles::NONE
        };
        let service = Router::new().fallback(|| async { "the app" });
        for (config, frontend, docs) in [
            (&full, Some(Frontend::Proxy(Arc::from(url.as_str()))), true),
            (&full, Some(Frontend::Service(service)), true),
            (
                &web_only,
                Some(Frontend::Proxy(Arc::from(url.as_str()))),
                true,
            ),
            (&api_only, None, true),
            (&gateway, None, false),
        ] {
            let app = register_routes(frontend, None, config, state.clone());
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let base = format!("http://{}", listener.local_addr().expect("addr"));
            let server = tokio::spawn(async move {
                let _ = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
                )
                .await;
            });
            let res = reqwest::get(format!("{base}/docs/")).await.expect("get");
            let status = res.status();
            let body = res.text().await.expect("body");
            match docs {
                true => assert_eq!((status, body.as_str()), (StatusCode::OK, "the docs")),
                false => assert_eq!(status, StatusCode::NOT_FOUND, "{body}"),
            }
            server.abort();
        }
        frontend.abort();
        let _ = std::fs::remove_dir_all(&dir);
        crate::api::test_util::done(state, path).await;
    }

    async fn silent_frontend() -> (Arc<str>, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url: Arc<str> = Arc::from(format!("http://{}", listener.local_addr().expect("addr")));
        let held = tokio::spawn(async move {
            let mut open = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                open.push(socket);
            }
        });
        (url, held)
    }

    /// A frontend that answers the first request on each connection and keeps it open, then
    /// closes it on the next request without answering, as one closing an idle connection at
    /// the moment a request arrives does.
    async fn closing_frontend() -> (Arc<str>, tokio::task::JoinHandle<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let url: Arc<str> = Arc::from(format!("http://{}", listener.local_addr().expect("addr")));
        let held = tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let mut seen = Vec::new();
                    while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => seen.extend_from_slice(&buf[..n]),
                        }
                    }
                    let page = b"HTTP/1.1 200 OK\r\ncontent-length: 4\r\n\r\npage";
                    if socket.write_all(page).await.is_err() {
                        return;
                    }
                    let _ = socket.read(&mut buf).await;
                });
            }
        });
        (url, held)
    }

    #[tokio::test]
    async fn a_page_survives_the_frontend_closing_a_kept_connection() {
        let (url, held) = closing_frontend().await;
        let client: ProxyClient = proxy_client();
        for _ in 0..3 {
            let res =
                proxy_to_frontend(Arc::clone(&url), client.clone(), req("GET", "/", &[])).await;
            assert_eq!(res.status(), StatusCode::OK);
        }
        held.abort();
    }

    #[tokio::test]
    async fn a_stray_upgrade_does_not_hold_the_proxy_open() {
        let (url, held) = silent_frontend().await;
        let client: ProxyClient = proxy_client();
        let mut upgrade = req(
            "GET",
            DEV_HMR[0],
            &[("upgrade", "websocket"), ("connection", "upgrade")],
        );
        let on = hyper::upgrade::on(&mut upgrade);
        upgrade.extensions_mut().insert(on);
        let res = tokio::time::timeout(
            UPGRADE_WAIT * 5,
            proxy_to_frontend(Arc::clone(&url), client.clone(), upgrade),
        )
        .await
        .expect("answered before the client gave up");
        assert_eq!(res.status(), StatusCode::GATEWAY_TIMEOUT);
        let page = proxy_to_frontend(url, client, req("GET", "/", &[]));
        assert!(
            tokio::time::timeout(UPGRADE_WAIT * 2, page).await.is_err(),
            "ordinary pages keep waiting for a slow frontend"
        );
        held.abort();
    }
}
