//! The page check: while `pow_pages` is on, a browser that asks for one of the site's pages
//! solves a puzzle before the page loads, and keeps a pass cookie for `POW_PAGE_DAYS`. It saves
//! bandwidth against crawlers; the API keeps its own check.

use std::net::{IpAddr, Ipv4Addr};

use axum::Form;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_pow::policy::{Action, Gate};
use rchat_pow::service::{Error, Request as Caller, Solution};
use serde::Deserialize;
use utoipa::ToSchema;

use super::settings::PowSettings;
use crate::api::{ApiError, ApiErrorBody, budget};
use crate::server::client_ip::ClientIp;
use crate::state::AppState;

/// The pass cookie.
pub const COOKIE: &str = "rchat_pass";
/// The header the check page carries, so no cache keeps it as the page.
pub const GATE_HEADER: &str = "x-trust-gate";

const PAGE: &str = include_str!("pages/gate.html");

/// Paths the check never stands in front of: the solver itself, what the app loads beside its
/// pages, and pages made to be embedded in other sites.
const PASSED: [&str; 11] = [
    "/api",
    "/pow/",
    "/_next/",
    "/sw.js",
    "/manifest",
    "/favicon",
    "/icons/",
    "/brand/",
    "/.well-known/",
    "/oauth/",
    "/widget",
];

fn passes(path: &str) -> bool {
    PASSED.iter().any(|prefix| path.starts_with(prefix))
}

fn cookie(headers: &HeaderMap) -> Option<&str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|part| part.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

fn agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
}

fn nonce() -> String {
    let mut bytes = [0u8; 16];
    rand::fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// The check page for a browser that asked for `to`.
fn check_page(to: &str) -> Response {
    let nonce = nonce();
    let body = PAGE
        .replace("{{NONCE}}", &nonce)
        .replace("{{WASM}}", crate::instance::TrustInfo::WASM)
        .replace(
            "{{TO}}",
            &crate::server::branded::escape_html(rchat_pow::safe_target(to)),
        );
    let csp = format!(
        "default-src 'none'; script-src 'nonce-{nonce}' 'wasm-unsafe-eval'; style-src 'nonce-{nonce}'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'"
    );
    let mut res = (StatusCode::OK, body).into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(GATE_HEADER, HeaderValue::from_static("1"));
    if let Ok(csp) = HeaderValue::from_str(&csp) {
        headers.insert(header::CONTENT_SECURITY_POLICY, csp);
    }
    res
}

pub(crate) async fn valid_pass(
    state: &AppState,
    headers: &HeaderMap,
    group: Option<IpAddr>,
) -> bool {
    let Some(group) = group else { return false };
    match (
        cookie(headers),
        Caller::new(group, budget::wide(group), None, agent(headers), None),
    ) {
        (Some(pass), Ok(caller)) => state
            .trust
            .run(state, &[pass], |trust, now| {
                trust.page_ok(&caller, pass, now)
            })
            .await
            .unwrap_or(false),
        _ => false,
    }
}

/// Stands in front of the site's pages while the page check is on.
pub(crate) async fn page_gate(
    State((state, key)): State<(AppState, ClientIp)>,
    req: Request,
    next: Next,
) -> Response {
    let navigation = *req.method() == axum::http::Method::GET
        && crate::server::branded::wants_html(req.headers())
        && !passes(req.uri().path());
    if !navigation {
        return next.run(req).await;
    }
    let settings = PowSettings::cached(&state.db, &state.limits).await;
    if !settings.core.enabled || !settings.core.pages {
        return next.run(req).await;
    }
    let remote = key
        .exact(req.extensions(), req.headers())
        .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let headers: Vec<(&str, &str)> = req
        .headers()
        .iter()
        .filter_map(|(name, value)| Some((name.as_str(), value.to_str().ok()?)))
        .collect();
    let path = req.uri().path().to_string();
    let loaded = state.trust.policy();
    let verdict = loaded.policy.eval(&rchat_pow::policy::Request {
        gate: Gate::Pages,
        method: "GET",
        path: &path,
        user_agent: agent(req.headers()),
        headers: &headers,
        remote,
    });
    drop(headers);
    match verdict.action {
        Some(Action::Allow) | Some(Action::Weigh) | None => return next.run(req).await,
        Some(Action::Deny) => {
            crate::log::security::denied(verdict.cut);
            return (StatusCode::FORBIDDEN, "Forbidden").into_response();
        }
        Some(Action::Challenge) => {}
    }
    let group = budget::group(remote);
    if valid_pass(&state, req.headers(), Some(group)).await {
        return next.run(req).await;
    }
    let asked = req
        .uri()
        .path_and_query()
        .map_or("/", |p| p.as_str())
        .to_string();
    check_page(&asked)
}

/// A solved page challenge, as the check page's form sends it.
#[derive(Debug, Deserialize, ToSchema)]
pub struct PassBody {
    /// The `page` challenge as it was sent.
    challenge: String,
    /// The winning nonces, as for `POST /api/v1/pow/token`.
    nonces: String,
    /// Where to go after the check: a path on this site.
    #[serde(default)]
    to: Option<String>,
}

/// Pass the page check
///
/// Trades a solved `page` challenge (from `POST /api/v1/pow/challenge` with `class` `page`) for
/// the `rchat_pass` cookie and sends the browser on to `to`, a path on this site (anything else
/// goes to `/`). Sent as a form by the check page. Each caller gets 10 a minute.
#[utoipa::path(post, path = "/api/v1/pow/pass", tag = "Trust", operation_id = "pow_pass", request_body(content = PassBody, content_type = "application/x-www-form-urlencoded"), responses((status = 303, description = "Passed: `Set-Cookie: rchat_pass` and `Location`"), (status = 400, description = "`Invalid or expired challenge` (reason `invalid`)", body = ApiErrorBody), (status = 404, description = "The page check is off on this site", body = ApiErrorBody), (status = 429, description = "`Too many requests. Try again later` (reason `rate`, `Retry-After`)", body = ApiErrorBody)), security(()))]
pub(crate) async fn pass(
    State(state): State<AppState>,
    peer: crate::api::instance::Peer,
    headers: HeaderMap,
    Form(body): Form<PassBody>,
) -> Result<Response, ApiError> {
    let settings = PowSettings::cached(&state.db, &state.limits).await;
    if !settings.core.enabled || !settings.core.pages {
        return Err(crate::api::access::not_found());
    }
    let group = budget::client().unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
    let caller = Caller::new(group, budget::wide(group), None, agent(&headers), None)
        .map_err(|_| ApiError::invalid("Invalid user agent", "user_agent"))?;
    let solution = Solution {
        challenge: &body.challenge,
        nonces: &body.nonces,
        username: None,
    };
    let made = state
        .trust
        .run(&state, &[&body.challenge], |trust, now| {
            let made = trust.pass(&caller, solution, now)?;
            Ok((made, trust.spent_key(&body.challenge)))
        })
        .await?;
    use crate::log::security::{Kind, puzzle};
    let refused = |e: Error| match e {
        Error::Disabled => crate::api::access::not_found(),
        Error::Wait(seconds) => {
            puzzle(Kind::PowWait);
            ApiError::rate(
                "Too many requests. Try again later",
                Some(u64::from(seconds)),
            )
        }
        Error::Unavailable => ApiError::unavailable("Try again soon", None),
        _ => {
            puzzle(Kind::PowFailed);
            ApiError::invalid("Invalid or expired challenge", "challenge")
        }
    };
    let (made, spent) = made.map_err(refused)?;
    if let Some((r, until)) = spent
        && !super::meter::first_use(&state, &r, until).await
    {
        return Err(refused(Error::Invalid));
    }
    let secure = state
        .instance
        .origin(peer.0, &headers)
        .starts_with("https://");
    let age = made
        .expires_at
        .saturating_sub(u64::try_from(state.clock.unix()).unwrap_or(0));
    let cookie = format!(
        "{COOKIE}={}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax{}",
        made.cookie,
        if secure { "; Secure" } else { "" }
    );
    let to = rchat_pow::safe_target(body.to.as_deref().unwrap_or("/")).to_string();
    let mut res = StatusCode::SEE_OTHER.into_response();
    let out = res.headers_mut();
    out.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let (Ok(cookie), Ok(to)) = (HeaderValue::from_str(&cookie), HeaderValue::from_str(&to)) {
        out.insert(header::SET_COOKIE, cookie);
        out.insert(header::LOCATION, to);
    }
    Ok(res)
}

#[cfg(test)]
mod tests;
