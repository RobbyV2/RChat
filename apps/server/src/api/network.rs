//! The caller's own address, with proxy diagnostics available to the site administrator.

use std::net::IpAddr;

use axum::Json;
use axum::extract::{Request, State};
use axum::http::{Extensions, HeaderMap, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use utoipa::ToSchema;

use super::admin::SiteAdmin;
use super::trust::{self, TrustInfo, settings::PowSettings};
use super::{ApiError, ApiErrorBody, MaybeAuthed, access::not_found, budget};
use crate::instance::Instance;
use crate::server::client_ip::ClientIp;
use crate::server::proxy_protocol::{Mode, ProxySource};
use crate::state::AppState;

/// The address the site sees for this request.
#[derive(Serialize, ToSchema)]
pub struct NetworkSelf {
    /// The caller's IP address, before rate-limit grouping.
    client_address: String,
    /// Address family, either `ipv4` or `ipv6`.
    family: &'static str,
    /// How the address was obtained, either `direct` or `trusted_proxy`.
    via: &'static str,
    /// The public URL scheme.
    scheme: &'static str,
    /// The public host, including any nonstandard port.
    host: String,
}

/// How proof of work handled this request.
#[derive(Serialize, ToSchema)]
pub struct NetworkTrust {
    /// Whether API proof of work is on.
    enabled: bool,
    /// The cost class of this request.
    class: &'static str,
    /// Whether the request needed a token.
    needs_token: bool,
    /// The token that paid, either `general`, `signin` or `none`.
    token: &'static str,
}

/// Proxy sign-in configuration visible to the administrator.
#[derive(Serialize, ToSchema)]
pub struct NetworkAuth {
    /// Whether the instance accepts sign-in from its proxy.
    enabled: bool,
    /// Proxy identity format in use.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(required = false)]
    preset: Option<&'static str>,
}

/// How the server interpreted the administrator's own request.
#[derive(Serialize, ToSchema)]
pub struct NetworkCheck {
    #[serde(flatten)]
    request: NetworkSelf,
    /// The caller's rate-limit group, a /64 for IPv6.
    address_group: String,
    /// The source of the client address, a header name, `proxy-protocol` or `peer`.
    source: &'static str,
    /// The TCP peer's address.
    peer_address: String,
    /// Whether the peer may report a client address.
    peer_trusted: bool,
    /// How the listener handles PROXY headers, either `off`, `required` or `optional`.
    proxy_protocol: &'static str,
    /// Whether PUBLIC_URL fixes the origin.
    public_url_pinned: bool,
    /// Sign-in through the reverse proxy.
    forward_auth: NetworkAuth,
    /// Whether the request carries a valid page check cookie.
    page_pass: bool,
    /// The proof-of-work decision.
    trust: NetworkTrust,
    /// Checks to make on the proxy or server.
    hints: Vec<&'static str>,
}

struct Seen {
    client: IpAddr,
    peer: IpAddr,
    source: &'static str,
    request: NetworkSelf,
}

fn seen(instance: &Instance, ext: &Extensions, headers: &HeaderMap) -> Result<Seen, ApiError> {
    let peer =
        ClientIp::peer(ext).ok_or_else(|| ApiError::internal("Missing connection address"))?;
    let key = ClientIp(instance.proxy_trust.clone());
    let (client, source) = key
        .resolved(ext, headers)
        .ok_or_else(|| ApiError::internal("Missing client address"))?;
    let origin = instance.origin(ClientIp::direct_peer(ext), headers);
    Ok(Seen {
        client,
        peer,
        source,
        request: NetworkSelf {
            client_address: client.to_string(),
            family: if client.is_ipv4() { "ipv4" } else { "ipv6" },
            via: if source == "peer" {
                "direct"
            } else {
                "trusted_proxy"
            },
            scheme: if origin.starts_with("https://") {
                "https"
            } else {
                "http"
            },
            host: instance.host(&origin),
        },
    })
}

fn no_store(body: impl Serialize) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

/// Check your connection address
///
/// Shows the client address and site origin used for this request. Each caller can check
/// 30 times per minute, including when proof of work is off.
#[utoipa::path(get, path = "/api/v1/network/self", tag = "Instance", operation_id = "network_self", responses(
    (status = 200, description = "The caller's network address and public origin", body = NetworkSelf),
    (status = 429, description = "Too many network checks", body = ApiErrorBody)
), security(()))]
pub(crate) async fn network_self(
    State(state): State<AppState>,
    req: Request,
) -> Result<Response, ApiError> {
    trust::endpoints::network_cap(&state, req.headers()).await?;
    Ok(no_store(
        seen(&state.instance, req.extensions(), req.headers())?.request,
    ))
}

fn diagnostics(
    instance: &Instance,
    ext: &Extensions,
    headers: &HeaderMap,
    enabled: bool,
    page_pass: bool,
) -> Result<NetworkCheck, ApiError> {
    let Seen {
        client,
        peer,
        source,
        request,
    } = seen(instance, ext, headers)?;
    let proxy = &instance.proxy_trust;
    let declared = ClientIp::proxy_source(ext);
    let peer_trusted = declared.is_some() || proxy.trusts(peer);
    let mut hints = Vec::new();
    if !peer_trusted && ClientIp::forwarded(headers) {
        hints.push("Forwarded headers were ignored. Check that TRUSTED_PROXIES lists only your HTTP proxies.");
    }
    if peer_trusted && client == peer {
        hints.push("The client address matches the proxy. Check that the proxy sends the original client address.");
    }
    if peer_trusted && request.scheme == "http" {
        hints.push("If the proxy terminates TLS, set PUBLIC_URL or have the HTTP proxy set X-Forwarded-Proto to https.");
    }
    if matches!(declared, Some(ProxySource::Missing(_))) {
        hints.push("A listed load balancer sent no PROXY header.");
    }
    if proxy.protocol == Mode::Optional {
        hints.push("PROXY headers are optional. Require them once all listed balancers send them.");
    }
    if proxy.network_self_public {
        hints.push("Anyone can read this check. Turn off NETWORK_SELF_PUBLIC after setup.");
    }
    let token = match ext.get::<TrustInfo>() {
        Some(TrustInfo::General { .. }) => "general",
        Some(TrustInfo::Signin { .. }) => "signin",
        Some(TrustInfo::NotNeeded | TrustInfo::Exempt) | None => "none",
    };
    Ok(NetworkCheck {
        request,
        address_group: budget::group(client).to_string(),
        source,
        peer_address: peer.to_string(),
        peer_trusted,
        proxy_protocol: match proxy.protocol {
            Mode::Off => "off",
            Mode::Optional => "optional",
            Mode::Required => "required",
        },
        public_url_pinned: instance.pinned(),
        forward_auth: NetworkAuth {
            enabled: false,
            preset: None,
        },
        page_pass,
        trust: NetworkTrust {
            enabled,
            class: trust::classes::Class::Read.word(),
            needs_token: token != "none",
            token,
        },
        hints,
    })
}

/// Check the site's proxy configuration
///
/// Shows only this request and the site's network settings. Available to the site administrator
/// and, during setup, to anyone while NETWORK_SELF_PUBLIC is on.
#[utoipa::path(get, path = "/api/v1/admin/network", tag = "Admin", operation_id = "admin_network", responses(
    (status = 200, description = "Network settings and diagnostics", body = NetworkCheck),
    (status = 404, description = "Network diagnostics are private", body = ApiErrorBody)
), security(("bearer" = [])))]
pub(crate) async fn admin_network(
    State(state): State<AppState>,
    MaybeAuthed(user): MaybeAuthed,
    req: Request,
) -> Result<Response, ApiError> {
    if !state.instance.proxy_trust.network_self_public {
        SiteAdmin::of(user.ok_or_else(not_found)?)?;
    } else {
        trust::endpoints::network_cap(&state, req.headers()).await?;
    }
    let settings = PowSettings::cached(&state.db, &state.limits).await;
    let pass = trust::pages::valid_pass(&state, req.headers(), budget::client()).await;
    let mut report = diagnostics(
        &state.instance,
        req.extensions(),
        req.headers(),
        settings.core.enabled,
        pass,
    )?;
    if let Some(proxy) = &state.sso.config.forward {
        report.forward_auth = NetworkAuth {
            enabled: true,
            preset: Some(proxy.preset),
        };
        report.hints.push("Proxy sign-in is on. Require authentication at /forward-auth and replace incoming identity headers.");
    }
    Ok(no_store(report))
}

#[cfg(test)]
mod tests;
