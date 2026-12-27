//! A small read-only surface, separate from account pages. No fallback to the
//! web client, provider routes or another origin, including for unknown paths.
use axum::{
    Json,
    body::to_bytes,
    extract::{OriginalUri, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{CARD_PATH, CHALLENGE, MEDIA_TYPE, Mirror, PROOF, http::single, primary};
use crate::{
    server::{branded::escape_html, client_ip::ClientIp},
    state::AppState,
};

fn reserved(raw: &str) -> bool {
    let name = raw
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_end_matches('.');
    [".onion", ".i2p"].iter().any(|suffix| {
        name.get(name.len().saturating_sub(suffix.len())..)
            .is_some_and(|s| s.eq_ignore_ascii_case(suffix))
    })
}

// An ambiguous Host or proxy chain must never fall through to the HTTPS
// site's handlers. A forwarded name cannot itself authorize the mirror.
fn mentions_hidden(raw: &str) -> bool {
    raw.split([',', ';', '=', '"', ' ', '\t']).any(reserved)
}

pub(in crate::infrastructure) fn hidden_request(state: &AppState, req: &Request) -> bool {
    let headers = req.headers();
    headers.contains_key(CHALLENGE)
        || ["host", "x-forwarded-host", "forwarded"]
            .iter()
            .any(|name| {
                headers
                    .get_all(*name)
                    .iter()
                    .any(|v| v.to_str().is_ok_and(mentions_hidden))
            })
        || req.uri().host().is_some_and(reserved)
        || state
            .instance
            .proxy_trust
            .origin_headers(ClientIp::direct_peer(req.extensions()), headers)
            .host
            .is_some_and(reserved)
}

fn permitted(req: &Request, mirror: &Mirror) -> bool {
    let fields = req.headers();
    ClientIp::direct_peer(req.extensions()).is_some_and(|ip| ip.is_loopback())
        && req.method() == Method::GET
        && single(fields, "host") == Some(mirror.host.as_str())
        && req
            .uri()
            .authority()
            .is_none_or(|a| a.as_str() == mirror.host)
        && req.uri().scheme_str().is_none_or(|s| s == "http")
        && (!fields.contains_key(header::ORIGIN)
            || single(fields, "origin") == Some(mirror.origin.as_str()))
        && (!fields.contains_key("sec-fetch-site")
            || matches!(
                single(fields, "sec-fetch-site"),
                Some("same-origin" | "none")
            ))
        && !fields.keys().any(|h| {
            h.as_str().starts_with("x-forwarded-")
                || matches!(
                    h.as_str(),
                    "forwarded"
                        | "cookie"
                        | "authorization"
                        | "proxy-authorization"
                        | "upgrade"
                        | "x-guest-grant"
                        | "transfer-encoding"
                        | "x-real-ip"
                )
        })
        && (!fields.contains_key(header::CONTENT_LENGTH)
            || single(fields, "content-length") == Some("0"))
}

fn blocked() -> Response {
    StatusCode::MISDIRECTED_REQUEST.into_response()
}

pub(in crate::infrastructure) async fn serve(
    state: AppState,
    req: Request,
    next: Next,
) -> Response {
    let mut result = respond(&state, req, next).await.unwrap_or_else(blocked);
    let headers = result.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(header::VARY, HeaderValue::from_static("Host"));
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static(
        "default-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; style-src 'unsafe-inline'"
    ));
    result
}

async fn respond(state: &AppState, mut req: Request, next: Next) -> Option<Response> {
    let host = single(req.headers(), "host")?;
    let mirror = state.hidden.mirrors.iter().find(|m| m.host == host)?;
    let issuer = primary(state)?;
    if !permitted(&req, mirror) {
        return None;
    }
    let path = req.uri().path();
    let query = req.uri().query();
    let proof = if req.headers().contains_key(CHALLENGE) {
        if path != CARD_PATH || query.is_some() {
            return None;
        }
        let nonce = single(req.headers(), CHALLENGE)?;
        let mut slot = mirror.pending.lock().ok()?;
        if slot.as_ref()?.nonce != nonce || slot.as_ref()?.deadline <= tokio::time::Instant::now() {
            return None;
        }
        Some(slot.take()?.proof)
    } else {
        mirror.until(state)?;
        None
    };
    // Never route a user-supplied request to arbitrary API endpoints. A
    // channel view goes through the existing guest-only RSS gate, including
    // site/room policy, history permissions, trust and request limits.
    let kind = match (path, query) {
        ("/", None) => return Some(page(mirror, "")),
        ("/", Some(query)) => {
            let text = query.strip_prefix("channel=")?;
            let id = text.parse::<i64>().ok()?;
            if id <= 0 || id.to_string() != text {
                return None;
            }
            *req.uri_mut() = format!("/api/v1/channels/{id}/messages.rss").parse().ok()?;
            let original = OriginalUri(req.uri().clone());
            req.extensions_mut().insert(original);
            "application/rss+xml"
        }
        (CARD_PATH, None | Some("anchor=1")) => MEDIA_TYPE,
        (
            "/.well-known/rchat" | "/api/instance" | "/api/v1/instance" | "/.well-known/jwks.json",
            None,
        ) => "application/json",
        _ => return None,
    };
    let keys = req.uri().path() == "/.well-known/jwks.json";
    // No grant, session or forwarding header reaches the underlying reader.
    *req.headers_mut() = HeaderMap::new();
    req.headers_mut()
        .insert(header::HOST, HeaderValue::from_str(&mirror.host).ok()?);
    let res = next.run(req).await;
    if proof.is_none() {
        mirror.until(state)?;
    }
    if kind == "application/rss+xml" && res.status().is_client_error() {
        let mut denied = page(
            mirror,
            "<p>This channel is unavailable for public reading. Check the number or try again later.</p>",
        );
        *denied.status_mut() = res.status();
        return Some(denied);
    }
    if res.status() != StatusCode::OK
        || res.headers().contains_key(header::LOCATION)
        || res.headers().contains_key(header::SET_COOKIE)
        || single(res.headers(), "content-type")?.split(';').next()? != kind
    {
        return None;
    }
    let max = if kind == MEDIA_TYPE {
        rchat_netcard::CARD_MAX
    } else {
        1024 * 1024
    };
    let bytes = to_bytes(res.into_body(), max).await.ok()?;
    if kind == MEDIA_TYPE || keys {
        let mut out = ([(header::CONTENT_TYPE, kind)], bytes).into_response();
        if let Some(proof) = proof {
            out.headers_mut()
                .insert(PROOF, HeaderValue::from_str(&proof).ok()?);
        }
        return Some(out);
    }
    if kind == "application/rss+xml" {
        return Some(page(mirror, &entries(&bytes)?));
    }
    // Emit only local endpoints. No OAuth, handoff, ICE or relay targets
    // from normal discovery are usable on an anonymous reader.
    let original: Value = serde_json::from_slice(&bytes).ok()?;
    if original.get("id")?.as_str()? != state.instance.id {
        return None;
    }
    let origin = &mirror.origin;
    Some(Json(json!({
        "software":"rchat", "id":state.instance.id, "host":mirror.host, "name":original["name"],
        "version":original["version"], "api_version":original["api_version"],
        "api_versions":original["api_versions"], "limits":original["limits"], "read_only":true,
        "public_url":origin, "api_url":format!("{origin}/api"),
        "instance_url":format!("{origin}/api/instance"), "card_uri":format!("{origin}{CARD_PATH}"),
        "jwks_uri":format!("{origin}/.well-known/jwks.json"),
        "site":{"primary":issuer, "domain":origin, "domains":[origin]},
        "auth":{"registration":"closed","password_login":false,"providers":[]},
        "features":{"sessions":false,"guests":false,"uploads":false,"previews":false,"identity_assertions":false}
    })).into_response())
}

fn page(mirror: &Mirror, items: &str) -> Response {
    Html(format!(r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>RChat public reader</title><style>
body{{font:1rem/1.6 system-ui,sans-serif;max-width:42rem;margin:3rem auto;padding:0 1rem;overflow-wrap:anywhere;color-scheme:light dark}}
input,button{{font:inherit;padding:.35rem}} article{{border-top:1px solid;padding:1rem 0;white-space:pre-wrap}}
</style><main><h1>RChat public reader</h1><code>{}</code>
<p>Read recent public text by channel number. This mirror has no accounts, attachments or external links.</p>
<form action="/" method="get"><label>Channel number <input inputmode="numeric" name="channel" required pattern="[1-9][0-9]*" maxlength="19"></label> <button>Read</button></form>
{items}<p><a href="/.well-known/rchat-card">Signed address card</a></p></main></html>"#, mirror.host)).into_response()
}

// Use only the text of the site's public feed. Never copy its link fields
// or render markup from a message.
fn entries(bytes: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Feed {
        channel: Channel,
    }
    #[derive(Deserialize)]
    struct Channel {
        title: String,
        #[serde(default)]
        item: Vec<Item>,
    }
    #[derive(Deserialize)]
    struct Item {
        description: String,
    }
    let feed: Feed = quick_xml::de::from_reader(bytes).ok()?;
    let mut html = format!("<h2>{}</h2>", escape_html(&feed.channel.title));
    if feed.channel.item.is_empty() {
        html.push_str("<p>No public messages to show.</p>");
    }
    for entry in feed.channel.item.into_iter().take(20) {
        let text = quick_xml::escape::unescape(&entry.description).ok()?;
        html.push_str("<article dir=\"auto\">");
        html.push_str(&escape_html(&text));
        html.push_str("</article>");
    }
    Some(html)
}
