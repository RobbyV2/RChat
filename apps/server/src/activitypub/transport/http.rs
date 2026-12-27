//! One checked destination per request. A redirect is always a terminal
//! response, including on the optional authenticated second actor GET.
use super::budget::Kind;
use super::*;
use crate::{
    net_guard,
    outbound::{Request, Value as Header},
    secret::Secret,
};
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(12);
const CONNECT: Duration = Duration::from_secs(4);
const ACTIVITY: &str = "application/activity+json";
const ACCEPT: &str = r#"application/activity+json, application/ld+json; profile="https://www.w3.org/ns/activitystreams""#;
const JRD: &str = "application/jrd+json, application/json";

fn unavailable() -> ApiError {
    ApiError::unavailable("Could not reach the ActivityPub server.", Some(30))
}

fn guard() -> net_guard::Policy {
    // Keep the instance's own names and addresses. Only the federation
    // verifier can approve nonstandard ports. No webhook exceptions apply.
    let mut guard = api::webhooks::previews_policy();
    guard.http = net_guard::Http::Never;
    guard.web_ports_only = false;
    guard.allowed.clear();
    guard
}

fn accepts(kind: Kind, headers: &HeaderMap) -> bool {
    let mut types = headers.get_all("content-type").iter();
    let Some(value) = types.next().and_then(|v| v.to_str().ok()) else {
        return false;
    };
    if types.next().is_some()
        || headers
            .get_all("content-encoding")
            .iter()
            .any(|h| !h.as_bytes().eq_ignore_ascii_case(b"identity"))
    {
        return false;
    }
    match kind {
        Kind::WebFinger => {
            let mime = value.split(';').next().unwrap_or_default().trim();
            mime.eq_ignore_ascii_case("application/jrd+json")
                || mime.eq_ignore_ascii_case("application/json")
        }
        Kind::Actor => documents::actor_type(value),
        Kind::Delivery => false,
    }
}

async fn read(
    mut response: reqwest::Response,
    kind: Kind,
    cap: usize,
) -> Result<Vec<u8>, ApiError> {
    if !accepts(kind, response.headers())
        || response.content_length().is_some_and(|v| v > cap as u64)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > cap.saturating_sub(bytes.len()) {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Only headers freshly produced by the local signer are admitted. In
/// particular no Authorization, cookie or forwarded request header crosses.
fn signed(
    mut request: Request,
    headers: &HeaderMap,
    url: &Url,
    post: bool,
) -> Result<Request, ApiError> {
    let names: &[&str] = if post {
        &["host", "date", "digest", "signature"]
    } else {
        &["host", "date", "signature"]
    };
    for &name in names {
        let mut values = headers.get_all(name).iter();
        let value = values
            .next()
            .and_then(|v| v.to_str().ok())
            .ok_or_else(invalid)?;
        if values.next().is_some()
            || value.is_empty()
            || (name == "host" && value != url.authority())
        {
            return Err(invalid());
        }
        request = request.header(name, Header::Secret(&Secret::new(value.to_owned())));
    }
    Ok(request)
}

#[derive(Clone, Copy)]
enum Call<'a> {
    WebFinger,
    Actor(Option<Signer<'a>>),
    Delivery(Signer<'a>, &'a [u8]),
}

async fn request(
    state: &AppState,
    url: &Url,
    call: Call<'_>,
) -> Result<(StatusCode, Vec<u8>), ApiError> {
    tokio::time::timeout(DEADLINE, attempt(state, url, call))
        .await
        .map_err(|_| unavailable())?
}

async fn attempt(
    state: &AppState,
    url: &Url,
    call: Call<'_>,
) -> Result<(StatusCode, Vec<u8>), ApiError> {
    let (kind, signer, method, body, accept, cap) = match call {
        Call::WebFinger => (Kind::WebFinger, None, Method::GET, &[][..], JRD, 64 * 1024),
        Call::Actor(signer) => (
            Kind::Actor,
            signer,
            Method::GET,
            &[][..],
            ACCEPT,
            256 * 1024,
        ),
        Call::Delivery(signer, body) => {
            (Kind::Delivery, Some(signer), Method::POST, body, ACCEPT, 0)
        }
    };
    allowed(state, url).await?;
    let _permits = budget::enter(state, url, kind).await?;
    let checked = net_guard::check(url, &guard())
        .await
        .map_err(|reason| match reason {
            net_guard::Refusal::Lookup => unavailable(),
            _ => not_found(),
        })?;
    budget::networks(state, &checked).await?;
    let client = checked
        .client(DEADLINE, CONNECT)
        .map_err(|_| unavailable())?;
    let mut request = match call {
        Call::Delivery(_, bytes) => client
            .post(url.clone())
            .header("content-type", Header::Fixed(ACTIVITY))
            .body(bytes.to_vec()),
        _ => client.get(url.clone()),
    }
    .header("accept", Header::Fixed(accept))
    .header("accept-encoding", Header::Fixed("identity"))
    .header("user-agent", Header::Fixed("RChat-ActivityPub/1"));
    if let Some(signer) = signer {
        signer.check(state).await?;
        let headers = match signer.purpose {
            Purpose::Withdraw if method == Method::POST => {
                signatures::withdraw(state, signer.name, signer.uid, &Method::POST, url, body)
                    .await?
            }
            Purpose::Withdraw => return Err(invalid()),
            _ => signatures::sign(state, signer.name, &method, url, body).await?,
        };
        request = signed(request, &headers, url, method == Method::POST)?;
        signer.check(state).await?;
    }
    // DNS and first-use signing can be slow. Recheck the exact authority.
    allowed(state, url).await?;
    let response = request.send().await.map_err(|_| unavailable())?;
    let status = response.status();
    if kind == Kind::Delivery || status != StatusCode::OK {
        return Ok((status, Vec::new()));
    }
    let cap = cap.min(state.limits.fed_body_kib.saturating_mul(1024));
    let body = read(response, kind, cap).await?;
    allowed(state, url).await?;
    Ok((status, body))
}

fn document((status, body): (StatusCode, Vec<u8>)) -> Result<Vec<u8>, ApiError> {
    match status {
        StatusCode::OK => Ok(body),
        StatusCode::TOO_MANY_REQUESTS => {
            Err(ApiError::rate("ActivityPub server is busy.", Some(60)))
        }
        code if code.is_server_error() => Err(unavailable()),
        _ => Err(not_found()),
    }
}

pub(super) async fn webfinger(state: &AppState, url: &Url) -> Result<Vec<u8>, ApiError> {
    document(request(state, url, Call::WebFinger).await?)
}

pub(super) async fn actor(
    state: &AppState,
    url: &Url,
    signer: Option<Signer<'_>>,
) -> Result<Vec<u8>, ApiError> {
    let first = request(state, url, Call::Actor(None)).await?;
    if matches!(first.0, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) && signer.is_some() {
        return document(request(state, url, Call::Actor(signer)).await?);
    }
    document(first)
}

pub(super) async fn post(
    state: &AppState,
    url: &Url,
    signer: Signer<'_>,
    body: &[u8],
) -> Result<u16, ApiError> {
    let (status, _) = request(state, url, Call::Delivery(signer, body)).await?;
    Ok(status.as_u16())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn document_readers_accept_only_their_media_types_and_bounded_bodies() {
        let response = |content_type: &str| {
            axum::http::Response::builder()
                .header("content-type", content_type)
                .body(b"{}".to_vec())
                .unwrap()
                .into()
        };
        let jrd = "application/jrd+json; charset=utf-8";
        assert_eq!(
            read(response(jrd), Kind::WebFinger, 2).await.unwrap(),
            b"{}"
        );
        assert!(read(response(jrd), Kind::Actor, 2).await.is_err());
        assert!(read(response(ACTIVITY), Kind::WebFinger, 2).await.is_err());
        assert!(read(response(ACTIVITY), Kind::Actor, 1).await.is_err());
        assert!(read(response("text/html"), Kind::Actor, 2).await.is_err());
        assert!(
            read(response("application/ld+json"), Kind::Actor, 2)
                .await
                .is_err()
        );
        let mut headers = HeaderMap::new();
        headers.insert("content-type", ACTIVITY.parse().unwrap());
        headers.insert("content-encoding", "gzip".parse().unwrap());
        assert!(!accepts(Kind::Actor, &headers));
        headers.remove("content-encoding");
        headers.append("content-type", ACTIVITY.parse().unwrap());
        assert!(!accepts(Kind::Actor, &headers));
    }

    #[test]
    fn no_redirect_is_a_document_and_webhook_exceptions_do_not_apply() {
        for code in 300..400 {
            assert!(document((StatusCode::from_u16(code).unwrap(), b"{}".to_vec())).is_err());
        }
        let policy = guard();
        assert_eq!(policy.http, net_guard::Http::Never);
        assert!(policy.allowed.is_empty());
    }
}
