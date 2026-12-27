//! Client addresses of one site. The pinned Instance::origin remains the
//! issuer of federation, P2P bindings and assertions. Only client surfaces
//! use the request's resolved origin.
mod address;
pub(crate) mod admin;
pub(crate) mod caps;
mod config;
pub(crate) mod handoff;
pub(crate) mod manage;
mod policy;
pub(crate) mod providers;
mod socket;
mod store;
#[cfg(test)]
mod tests;
pub(crate) mod verify;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;
use std::sync::{Arc, RwLock};

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

use crate::instance::Instance;
use crate::server::client_ip::ClientIp;
use crate::state::AppState;
use address::Address;
pub(crate) use config::{DomainConfig, FileAddresses, apply_file, export_file};
pub(crate) use policy::*;
pub(crate) use socket::{SocketDomain, socket_active, socket_event, socket_session};
pub(super) use store::{listed, lock_config};

const MAX: usize = 64;

struct Domain {
    id: i64,
    addr: Address,
    origin: String,
    primary: bool,
    listed: bool,
    settings: HashMap<String, String>,
    assets: BTreeMap<String, String>,
}

#[derive(Default)]
struct Catalog {
    primary: Option<Arc<Domain>>,
    by_name: HashMap<Address, Arc<Domain>>,
    by_id: BTreeMap<i64, Arc<Domain>>,
    gone: HashSet<Address>,
}

impl Catalog {
    fn names(&self) -> Vec<String> {
        self.by_id.values().map(|d| d.addr.host.clone()).collect()
    }

    fn resolve(
        &self,
        instance: &Instance,
        peer: Option<IpAddr>,
        headers: &HeaderMap,
        authority: Option<&str>,
    ) -> Result<(Option<Arc<Domain>>, bool), Gone> {
        let forwarded = instance.proxy_trust.origin_headers(peer, headers);
        let raw = forwarded
            .host
            .or_else(|| headers.get(header::HOST)?.to_str().ok())
            .or(authority);
        if let Some(mut key) = raw.and_then(Address::parse) {
            // Like Instance::origin, take the external port only from a
            // trusted peer. The upstream Host may name the internal port.
            if let Some(port) = forwarded.port {
                key.port = port;
            }
            if self.gone.contains(&key) {
                return Err(Gone);
            }
            if let Some(domain) = self.by_name.get(&key) {
                return Ok((
                    Some(domain.clone()),
                    headers.get_all(header::HOST).iter().count() <= 1,
                ));
            }
        }
        // Unknown, pending and malformed names never appear in a generated URL.
        Ok((self.primary.clone(), false))
    }
}

#[derive(Clone, Default)]
pub(crate) struct Domains {
    catalog: Arc<RwLock<Arc<Catalog>>>,
    refreshed: Arc<tokio::sync::Mutex<u64>>,
}

impl Domains {
    fn snapshot(&self) -> Arc<Catalog> {
        self.catalog
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn publish(&self, next: Catalog) {
        *self.catalog.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(next);
    }

    pub(crate) fn serves(&self, url: &url::Url) -> bool {
        Address::from_url(url).is_some_and(|addr| self.snapshot().by_name.contains_key(&addr))
    }

    pub(crate) fn protect(&self, outbound: &mut crate::api::webhooks::Outbound) {
        for host in self.snapshot().names() {
            if !outbound.own_hosts.contains(&host) {
                outbound.own_hosts.push(host);
            }
        }
    }
}

pub(crate) fn seed_hosts(input: Option<&str>) -> anyhow::Result<Vec<String>> {
    Ok(address::seeds(input)?
        .into_iter()
        .map(|addr| addr.host)
        .collect())
}

/// Public addresses, all from a single snapshot. Discovery is descriptive,
/// never authorization to import a credential or trust another origin.
#[derive(Clone, Serialize, ToSchema)]
pub struct Site {
    /// Origin used for the site's identity and federation.
    pub primary: String,
    /// Client origin serving this request.
    pub domain: String,
    /// Listed active origins, plus the origin handling this request.
    pub domains: Vec<String>,
    /// Active source origins offering a sign-in with explicit consent on this domain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff: Vec<handoff::HandoffSource>,
    /// The instance signature binding this domain and its available handoff sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_proof: Option<handoff::HandoffProof>,
}

struct RequestDomain {
    catalog: Arc<Catalog>,
    domain: Arc<Domain>,
    /// The external authority matched an active address without the primary fallback.
    exact: bool,
    view_session: Option<String>,
}

tokio::task_local! {
    static CURRENT: RequestDomain;
}

fn current() -> Option<Arc<Domain>> {
    CURRENT
        .try_with(|request| request.domain.clone())
        .ok()
        .or_else(socket::selected)
}

/// The configured address handling the request, or zero for an unpinned site
/// and work that runs without a request.
pub(crate) fn request_id() -> i64 {
    current().map_or(0, |domain| domain.id)
}

pub(crate) fn site() -> Option<Site> {
    CURRENT
        .try_with(|request| {
            let domain = &request.domain;
            Some(Site {
                primary: request.catalog.primary.as_ref()?.origin.clone(),
                domain: domain.origin.clone(),
                handoff: Vec::new(),
                handoff_proof: None,
                domains: request
                    .catalog
                    .by_id
                    .values()
                    .filter(|other| other.listed || other.id == domain.id)
                    .map(|other| other.origin.clone())
                    .collect(),
            })
        })
        .ok()
        .flatten()
}

#[derive(Debug)]
struct Gone;

impl Gone {
    fn response(primary: Option<&Domain>, path: &str) -> Response {
        const TEXT: &str = "This address is no longer used.";
        let mut res = if [
            "/api",
            "/.well-known",
            "/fed",
            "/ap",
            "/peerjs",
            "/_rchat",
            "/oauth",
            "/brand",
        ]
        .iter()
        .any(|prefix| under(path, prefix))
        {
            (
                StatusCode::MISDIRECTED_REQUEST,
                axum::Json(serde_json::json!({
                    "error": TEXT, "reason": {"kind": "gone"}
                })),
            )
                .into_response()
        } else {
            let link = primary.map_or_else(String::new, |d| {
                let url = crate::server::branded::escape_html(&d.origin);
                format!(" <a href=\"{url}\">{url}</a>")
            });
            (
                StatusCode::GONE,
                Html(format!(
                    "<!doctype html><title>{TEXT}</title><p>{TEXT}{link}</p>"
                )),
            )
                .into_response()
        };
        res.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        res
    }
}

fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|v| v.starts_with('/'))
}

/// Some first-party native clients have no browser headers. When present,
/// both headers must identify exactly the request origin used for the flow.
fn same_client_origin(headers: &HeaderMap, origin: &str, required: bool) -> bool {
    let single = |name: &'static str, expected: &str, required: bool| {
        let values = headers.get_all(name);
        let mut fields = values.iter();
        let matches = match fields.next() {
            Some(value) => value.as_bytes() == expected.as_bytes(),
            None => !required,
        };
        matches && fields.next().is_none()
    };
    single("origin", origin, required) && single("sec-fetch-site", "same-origin", false)
}

/// Approval is only available through an exact primary request. Neither an
/// alias nor the fallback for unknown Host headers can authorize publication.
pub(super) fn primary_request(headers: &HeaderMap, required: bool) -> Option<i64> {
    CURRENT
        .try_with(|request| {
            let domain = &request.domain;
            (request.exact
                && domain.primary
                && domain.origin.starts_with("https://")
                && same_client_origin(headers, &domain.origin, required))
            .then_some(domain.id)
        })
        .ok()
        .flatten()
}

/// Apply the host gate before routing, including WebSocket upgrades and pages.
/// No handler can set the request domain from an Origin header, body or query.
pub(crate) async fn bind(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let catalog = state.domains.snapshot();
    if super::hidden::hidden_request(&state, &req) {
        let Some(domain) = catalog.primary.clone() else {
            return StatusCode::MISDIRECTED_REQUEST.into_response();
        };
        // The read-only mirror inherits the primary's guest restrictions,
        // never its authority for sessions or administrator actions.
        return CURRENT
            .scope(
                RequestDomain {
                    catalog,
                    domain,
                    exact: false,
                    view_session: None,
                },
                super::hidden::serve(state, req, next),
            )
            .await;
    }
    if catalog.primary.is_none() && catalog.gone.is_empty() {
        return next.run(req).await;
    }
    let peer = ClientIp::direct_peer(req.extensions());
    let path = req.uri().path();
    let path = path
        .strip_prefix("/@")
        .and_then(|r| r.find('/').map(|i| &r[i..]))
        .unwrap_or(path);
    let (domain, exact) = match catalog.resolve(
        &state.instance,
        peer,
        req.headers(),
        req.uri().authority().map(|a| a.as_str()),
    ) {
        Ok((Some(domain), exact)) => (domain, exact),
        Ok((None, _)) => return next.run(req).await,
        Err(Gone) => return Gone::response(catalog.primary.as_deref(), path),
    };
    let api = path
        .strip_prefix("/api/v1/")
        .or_else(|| path.strip_prefix("/api/"));
    // OIDC provider callbacks and back-channel logout have their own
    // issuer and state checks. Only the client completes exchanges and
    // requests a sign-in ticket from a browser on the current alias.
    if !domain.primary
        && req.method() == axum::http::Method::POST
        && matches!(
            api,
            Some("me/sso/ticket" | "auth/oidc/exchange" | "auth/oidc/exchange/confirmation")
        )
        && (!exact || !same_client_origin(req.headers(), &domain.origin, false))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    // Federation, directory access and OAuth stay on the primary.
    if !domain.primary
        && ([
            "/fed",
            "/ap",
            "/.well-known/webfinger",
            "/scim",
            "/_rchat/proxy",
            "/forward-auth",
            "/oauth",
            "/.well-known/openid-configuration",
            "/.well-known/oauth-authorization-server",
        ]
        .iter()
        .any(|prefix| under(path, prefix))
            || api.is_some_and(|p| {
                ["auth/forward", "scim"]
                    .iter()
                    .any(|prefix| under(p, prefix))
            }))
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let varied = catalog.by_id.len() > 1 || !catalog.gone.is_empty();
    let client_document = matches!(api, Some("instance" | "settings" | "brand"))
        || path == "/.well-known/rchat"
        || under(path, "/brand")
        || path == "/manifest.webmanifest"
        || under(path, "/icons")
        || matches!(path, "/favicon.ico" | "/rchat_r.png");
    let view_session = if varied && matches!(api, Some("settings" | "brand")) {
        crate::api::bearer_token(req.headers()).map(crate::db::secret_key)
    } else {
        None
    };
    let mut response = CURRENT
        .scope(
            RequestDomain {
                catalog,
                domain,
                exact,
                view_session,
            },
            caps::request(req, next),
        )
        .await;
    if varied
        && (client_document
            || response
                .headers()
                .get(header::CONTENT_TYPE)
                .is_some_and(|v| v.as_bytes().starts_with(b"text/html")))
    {
        let headers = response.headers_mut();
        headers.append(
            header::VARY,
            HeaderValue::from_static("Host, X-Forwarded-Host, X-Forwarded-Port, Forwarded"),
        );
        headers.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-store"),
        );
    }
    response
}
