//! Content negotiation for ordinary OpenAPI operations. Decode once, inside
//! the normal rate limit and before any middleware that inspects a body (in
//! particular the delegated settings check and sign-in trust binding).
use axum::{
    body::{Body, HttpBody, to_bytes},
    extract::{MatchedPath, Request},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rchat_fed::pb::api::{MAX_BYTES, MEDIA_TYPE, decode, encode};

use super::{ApiError, openapi::operations};

const JSON: &str = "application/json";

fn has_type(value: &HeaderValue, mime: &str) -> bool {
    value.to_str().is_ok_and(|s| {
        s.split(';')
            .next()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case(mime))
    })
}

// Opt in only on a positive, explicit preference. A browser's */* and an
// application/json preference must keep working without a protocol upgrade.
fn wants_binary(headers: &HeaderMap) -> bool {
    let mut binary = 0.0f32;
    let mut json = 0.0f32;
    for line in headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
    {
        for item in line.split(',') {
            let mut pieces = item.split(';');
            let mime = pieces.next().unwrap_or_default().trim();
            let q = pieces
                .find_map(|param| {
                    let (key, value) = param.split_once('=')?;
                    key.trim()
                        .eq_ignore_ascii_case("q")
                        .then(|| value.trim().parse::<f32>().unwrap_or(0.0))
                })
                .unwrap_or(1.0);
            if !(0.0..=1.0).contains(&q) {
                continue;
            }
            if mime.eq_ignore_ascii_case(MEDIA_TYPE) {
                binary = binary.max(q);
            } else if mime.eq_ignore_ascii_case(JSON) {
                json = json.max(q);
            }
        }
    }
    binary > 0.0 && binary >= json
}

fn protected(headers: &HeaderMap) -> bool {
    [
        "content-encoding",
        "content-range",
        "content-disposition",
        "digest",
        "content-digest",
        "content-md5",
        "signature",
        "signature-input",
    ]
    .iter()
    .any(|field| headers.contains_key(*field))
}

fn external(op: &operations::Operation) -> bool {
    matches!(
        op.id.as_str(),
        "execute" | "edit_hook_message" | "webhook_info" | "delete_hook_message" | "execute_hook"
    )
}

async fn request(req: Request) -> Result<Request, ApiError> {
    if req.headers().get_all(header::CONTENT_TYPE).iter().count() != 1 || protected(req.headers()) {
        return Err(ApiError::invalid_at(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Unsupported API representation",
            "body",
        ));
    }
    let (mut parts, body) = req.into_parts();
    let wire = to_bytes(body, MAX_BYTES)
        .await
        .map_err(|_| super::media::json_over(MAX_BYTES))?;
    let json = decode(&wire, MAX_BYTES)
        .ok_or_else(|| ApiError::invalid("Invalid Protobuf document", "body"))?;
    parts.headers.remove(header::TRANSFER_ENCODING);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(json.len()));
    parts
        .headers
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(JSON));
    Ok(Request::from_parts(parts, Body::from(json)))
}

async fn answer(mut response: Response, binary: bool) -> Response {
    let headers = response.headers_mut();
    if !headers
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| has_type(v, JSON))
        || protected(headers)
        || headers.contains_key(header::ETAG)
    {
        return response;
    }
    // Also vary the legacy response, including a cached response served first.
    headers.append(header::VARY, HeaderValue::from_static("Accept"));
    // Only buffer a known, bounded body. Streams and oversized replies stay
    // in their original representation without being polled.
    if !binary
        || !matches!(response.body().size_hint().exact(), Some(n) if n > 0 && n <= MAX_BYTES as u64)
    {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_BYTES).await else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    let Some(wire) = encode(&bytes, MAX_BYTES) else {
        return Response::from_parts(parts, Body::from(bytes));
    };
    parts.headers.remove(header::TRANSFER_ENCODING);
    parts
        .headers
        .insert(header::CONTENT_LENGTH, HeaderValue::from(wire.len()));
    parts
        .headers
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(MEDIA_TYPE));
    Response::from_parts(parts, Body::from(wire))
}

pub(super) async fn negotiate(req: Request, next: Next) -> Response {
    let incoming = req
        .headers()
        .get_all(header::CONTENT_TYPE)
        .iter()
        .any(|v| has_type(v, MEDIA_TYPE));
    let outbound = req.method() != Method::HEAD && wants_binary(req.headers());
    if !incoming && !outbound {
        return answer(next.run(req).await, false).await;
    }
    let Some(op) = req
        .extensions()
        .get::<MatchedPath>()
        .and_then(|path| operations::lookup(req.method(), path.as_str()))
        .filter(|op| !external(op))
    else {
        return next.run(req).await;
    };
    let response = if incoming && op.json_body {
        match request(req).await {
            Ok(req) => next.run(req).await,
            Err(error) => error.into_response(),
        }
    } else {
        next.run(req).await
    };
    let allowed = op.json_answer || !response.status().is_success();
    answer(response, outbound && allowed).await
}

#[cfg(test)]
mod tests;
