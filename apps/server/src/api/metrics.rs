//! Process counters for direct scrapes. Request data is only used to index a fixed array.
//! None of it can enter a metric name or label.
use std::fmt::Write;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use rchat_settings::{Env, items as st};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::secret::Secret;
use crate::server::client_ip::{Cidr, ClientIp, ProxyTrust};
use crate::state::AppState;

#[derive(Clone, Debug)]
pub(crate) struct Access {
    peers: Arc<[Cidr]>,
    token: Option<Secret<[u8; 32]>>,
}

impl Access {
    pub(crate) fn load(env: &Env<'_>) -> anyhow::Result<Option<Self>> {
        let mut peers = Vec::new();
        if let Some(spec) = env.raw(&st::METRICS_PEERS.setting) {
            for raw in spec.split(',') {
                if peers.len() >= 128 {
                    anyhow::bail!("METRICS_PEERS accepts at most 128 networks");
                }
                let Some(net) = Cidr::parse(raw.trim()) else {
                    anyhow::bail!("METRICS_PEERS expects comma-separated addresses or CIDRs");
                };
                if net.every_address() {
                    anyhow::bail!(
                        "METRICS_PEERS can't be every address. List the scraper's networks."
                    );
                }
                peers.push(net);
            }
        }
        if !env.switch(&st::METRICS)? {
            return Ok(None);
        }
        let token = env
            .required_secret(&st::METRICS_TOKEN)?
            .map(|value| Secret::new(Sha256::digest(value.as_bytes()).into()));
        Ok(Some(Self {
            peers: peers.into(),
            token,
        }))
    }

    fn allows(&self, peer: Option<IpAddr>, headers: &HeaderMap, proxy: &ProxyTrust) -> bool {
        if let Some(secret) = &self.token {
            let mut auth = headers.get_all(header::AUTHORIZATION).iter();
            if let Some(value) = auth.next().and_then(|h| h.to_str().ok())
                && auth.next().is_none()
                && let Some((scheme, token)) = value.split_once(' ')
                && scheme.eq_ignore_ascii_case("bearer")
                && !token.is_empty()
                && bool::from(secret.expose()[..].ct_eq(&Sha256::digest(token.as_bytes())[..]))
            {
                return true;
            }
        }
        let Some(ip) = peer.map(|p| p.to_canonical()) else {
            return false;
        };
        !proxy.trusts(ip)
            && !ClientIp::forwarded(headers)
            && !headers.contains_key("via")
            && !headers
                .keys()
                .any(|name| name.as_str().starts_with("x-forwarded-"))
            && self.peers.iter().any(|cidr| cidr.contains(ip))
    }
}

#[derive(Clone, Copy)]
enum Class {
    Api,
    Socket,
    Media,
    Auth,
    Health,
    Page,
}

impl Class {
    const LABELS: [(Self, &'static str); 6] = [
        (Self::Api, "api"),
        (Self::Socket, "ws"),
        (Self::Media, "media"),
        (Self::Auth, "auth"),
        (Self::Health, "health"),
        (Self::Page, "page"),
    ];

    fn of(path: &str) -> Self {
        let Some(path) = path.strip_prefix("/api/") else {
            return Self::Page;
        };
        match path.strip_prefix("v1/").unwrap_or(path).split('/').next() {
            Some("ws") => Self::Socket,
            Some("media" | "upload") => Self::Media,
            Some("auth") => Self::Auth,
            Some("health" | "ready") => Self::Health,
            _ => Self::Api,
        }
    }
}

#[derive(Default)]
struct Counts([[AtomicU64; 6]; Class::LABELS.len()]);

async fn count(State(counts): State<Arc<Counts>>, req: Request, next: Next) -> Response {
    let class = Class::of(req.uri().path());
    let res = next.run(req).await;
    let status = usize::from(res.status().as_u16() / 100);
    counts.0[class as usize][if status <= 5 { status } else { 0 }].fetch_add(1, Ordering::Relaxed);
    res
}

#[derive(Clone)]
pub(crate) struct Monitor {
    access: Access,
    proxy: ProxyTrust,
    state: AppState,
    counts: Arc<Counts>,
}

fn render(state: &AppState, counts: &Counts) -> String {
    let mut out = String::with_capacity(3000);
    let mut gauge = |name: &str, value: u64| {
        let _ = writeln!(out, "# TYPE rchat_{name} gauge\nrchat_{name} {value}");
    };
    gauge("ws_sockets", state.hub.sockets() as u64);
    gauge("draining", u64::from(state.hub.draining()));
    gauge("database_connections", u64::from(state.db.size()));
    gauge("database_idle_connections", state.db.num_idle() as u64);
    gauge(
        "database_pool_limit",
        u64::from(state.db.options().get_max_connections()),
    );
    if state.bus.is_some() {
        gauge("bus_ready", u64::from(state.hub.ready()));
        gauge("bus_last_batch_lag_milliseconds", state.hub.batch_lag_ms());
    }
    out.push_str("# TYPE rchat_http_requests_total counter\n");
    for (class, name) in Class::LABELS {
        for (counter, status) in counts.0[class as usize]
            .iter()
            .zip(["other", "1xx", "2xx", "3xx", "4xx", "5xx"])
        {
            let n = counter.load(Ordering::Relaxed);
            let _ = writeln!(
                out,
                "rchat_http_requests_total{{route=\"{name}\",status=\"{status}\"}} {n}"
            );
        }
    }
    out
}

/// Read this process's Prometheus counters
///
/// Off by default. Use a separate scraper token or connect directly from a network in
/// METRICS_PEERS. Forwarded requests always require the token. Scraping reads memory only.
#[utoipa::path(get, path = "/_rchat/metrics", tag = "Operations",
    responses(
        (status = 200, description = "Prometheus text exposition", body = String, content_type = "text/plain"),
        (status = 404, description = "Scraping is off or this request is not allowed")
    ), security((), ("metrics" = [])))]
pub(crate) async fn scrape(State(monitor): State<Option<Monitor>>, req: Request) -> Response {
    let Some(monitor) = monitor else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip());
    if !monitor.access.allows(peer, req.headers(), &monitor.proxy) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        [
            (
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        render(&monitor.state, &monitor.counts),
    )
        .into_response()
}

/// Mount outside the app's CORS layer. Keep the path reserved when metrics are off.
pub(crate) fn serve(public: Router, config: &crate::config::AppConfig, state: AppState) -> Router {
    let monitor = config.metrics.clone().map(|access| Monitor {
        access,
        proxy: config.proxy_trust.clone(),
        state,
        counts: Arc::default(),
    });
    let public = match &monitor {
        Some(m) => public.layer(from_fn_with_state(m.counts.clone(), count)),
        None => public,
    };
    Router::new()
        .route(
            "/_rchat/metrics",
            get(scrape).fallback(|| async { StatusCode::NOT_FOUND }),
        )
        .with_state(monitor)
        .fallback_service(public)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;

    #[test]
    fn no_default_peer_and_no_cidr_covering_an_address_family() {
        for spec in [
            "0.0.0.0/0",
            "192.0.2.1/0",
            "::/0",
            "::ffff:127.0.0.1/96",
            "bad",
        ] {
            assert!(AppConfig::from_map(&[("METRICS_PEERS", spec)]).is_err());
        }
        let off = AppConfig::from_map(&[("METRICS_PEERS", "127.0.0.1")]).unwrap();
        assert!(off.metrics.is_none());
        let peer = Some("127.0.0.1".parse().unwrap());
        let on = AppConfig::from_map(&[("METRICS", "on")])
            .unwrap()
            .metrics
            .unwrap();
        assert!(!on.allows(peer, &HeaderMap::new(), &ProxyTrust::default()));
    }

    #[test]
    fn forwarding_or_a_trusted_proxy_requires_the_scraper_token() {
        let access = AppConfig::from_map(&[
            ("METRICS", "on"),
            ("METRICS_PEERS", "10.40.0.0/16"),
            ("METRICS_TOKEN", "scraper"),
        ])
        .unwrap()
        .metrics
        .unwrap();
        let peer = Some("10.40.20.1".parse().unwrap());
        let direct = ProxyTrust::default();
        assert!(access.allows(peer, &HeaderMap::new(), &direct));
        assert!(!access.allows(peer, &HeaderMap::new(), &ProxyTrust::ANY));
        assert!(!access.allows(None, &HeaderMap::new(), &direct));
        for h in [
            "x-forwarded-for",
            "x-real-ip",
            "cf-connecting-ip",
            "true-client-ip",
            "fastly-client-ip",
            "x-forwarded-proto",
            "forwarded",
            "via",
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(h, "10.40.20.1".parse().unwrap());
            assert!(!access.allows(peer, &headers, &direct));
            headers.insert(header::AUTHORIZATION, "Bearer unknown".parse().unwrap());
            assert!(!access.allows(peer, &headers, &direct));
            headers.insert(header::AUTHORIZATION, "Bearer scraper".parse().unwrap());
            assert!(access.allows(peer, &headers, &ProxyTrust::ANY));
            headers.append(header::AUTHORIZATION, "Bearer another".parse().unwrap());
            assert!(!access.allows(peer, &headers, &ProxyTrust::ANY));
        }
    }

    #[tokio::test]
    async fn counters_have_a_fixed_number_of_series_and_no_request_values() {
        use crate::api::test_util::{done, temp_state};
        let (state, path) = temp_state("metrics").await;
        let counts = Counts::default();
        let class = Class::of("/api/v1/auth/private-user");
        counts.0[class as usize][4].store(20, Ordering::Relaxed);
        let text = render(&state, &counts);
        assert!(text.contains("rchat_http_requests_total{route=\"auth\",status=\"4xx\"} 20\n"));
        assert!(!text.contains("private-user"));
        assert_eq!(text.matches("rchat_http_requests_total{").count(), 36);
        done(state, path).await;
    }
}
