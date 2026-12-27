//! The client chooses an operation and its arguments. Only the server supplies
//! the authenticated identity, session and lease on the federation envelope.

pub(super) use super::super::leases::nonce;
use super::{ApiError, Method, Value, not_found};
use serde::Deserialize;
use serde_json::json;

pub(super) const MAX_APP: i64 = 9_007_199_254_740_991;
const REQUEST_BYTES: usize = 1024 * 1024;

pub(super) fn method(name: &str, input: &Value) -> Result<Method, ApiError> {
    let (method, keys): (_, &[&str]) = match name {
        "open" => (Method::Open, &[]),
        "page" => (Method::Page, &["collection", "cursor", "limit", "q"]),
        "write" => (Method::Write, &["writes"]),
        "run" => (
            Method::Run,
            &[
                "name",
                "args",
                "record",
                "version",
                "revision",
                "confirmed",
                "dry_run",
            ],
        ),
        "signal" => (Method::Signal, &["name", "values"]),
        "doc_state" => (Method::DocState, &["rec", "field", "since"]),
        "doc_edit" => (
            Method::DocEdit,
            &["rec", "field", "version", "value", "base", "update"],
        ),
        "subscribe" => (Method::Subscribe, &["after"]),
        _ => return Err(not_found()),
    };
    if !input
        .as_object()
        .is_some_and(|obj| obj.keys().all(|key| keys.contains(&key.as_str())))
    {
        return Err(ApiError::invalid("Unexpected app request fields.", "input"));
    }
    Ok(method)
}

pub(super) fn request(
    member: &str,
    app: i64,
    session: &str,
    lease: Option<&str>,
    input: Value,
) -> Result<Value, ApiError> {
    let mut value = json!({"member":member, "app":app, "session":session});
    value["input"] = input;
    if let Some(lease) = lease {
        value["lease"] = json!(lease);
    }
    if serde_json::to_vec(&value)
        .map_err(ApiError::internal)?
        .len()
        > REQUEST_BYTES
    {
        return Err(ApiError::invalid_at(
            axum::http::StatusCode::PAYLOAD_TOO_LARGE,
            "Use a smaller app request.",
            "input",
        ));
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Response {
    pub data: Value,
    pub lease: Option<String>,
    pub expires_at: Option<i64>,
}

pub(super) fn response(method: Method, app: i64, value: Value) -> Result<Response, ApiError> {
    let response: Response = serde_json::from_value(value).map_err(|_| not_found())?;
    let data = &response.data;
    let fields = data.as_object().ok_or_else(not_found)?.len();
    let positive = |n: &Value| n.as_i64().is_some_and(|v| (1..=MAX_APP).contains(&v));
    let nullable_string = |key: &str| matches!(data.get(key), Some(Value::String(_) | Value::Null));
    let valid = match method {
        Method::Open => {
            fields == 4
                && data["id"].as_i64() == Some(app)
                && data["name"].is_string()
                && positive(&data["revision"])
                && data["roles"]
                    .as_array()
                    .is_some_and(|roles| roles.iter().all(Value::is_string))
        }
        Method::Page => {
            fields == 3
                && data["records"].is_array()
                && nullable_string("cursor")
                && data["more"].is_boolean()
        }
        Method::Write => fields == 2 && data["ids"].is_object() && data["records"].is_array(),
        Method::Run => {
            fields == 4
                && data.get("result").is_some()
                && data["writes"].is_u64()
                && positive(&data["revision"])
                && data["confirmed"].is_boolean()
        }
        Method::Signal => fields == 1 && data["ok"] == true,
        Method::DocState | Method::DocEdit => {
            fields == 7
                && positive(&data["version"])
                && data.get("value").is_some()
                && nullable_string("base")
                && data["state"].is_string()
                && data["vector"].is_string()
                && data["update"].is_string()
                && data["reset"].is_boolean()
        }
        Method::Subscribe => {
            fields == 1
                && data["signals"].is_array()
                && response.lease.as_deref().is_some_and(nonce)
                && response.expires_at.is_some()
        }
        Method::Push | Method::Revoked => return Err(not_found()),
    };
    if !valid
        || (method != Method::Subscribe
            && (response.lease.is_some() || response.expires_at.is_some()))
    {
        return Err(not_found());
    }
    Ok(response)
}

// Only one opaque invalidation crosses, never a remote record, body or
// sender. Reject unknown fields, including nested data on the reload hint.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Notice {
    pub member: String,
    pub app: i64,
    pub session: String,
    pub lease: Option<String>,
    pub seq: Option<i64>,
    pub data: Option<Value>,
}

pub(super) fn notice(method: Method, request: Value) -> Result<Notice, ApiError> {
    if method == Method::Revoked && request.as_object().is_none_or(|obj| obj.len() != 3) {
        return Err(not_found());
    }
    let n: Notice = serde_json::from_value(request).map_err(|_| not_found())?;
    if !nonce(&n.session) || !(1..=MAX_APP).contains(&n.app) || !(1..=255).contains(&n.member.len())
    {
        return Err(not_found());
    }
    match method {
        Method::Push
            if n.lease.as_deref().is_some_and(nonce)
                && n.seq.is_some_and(|v| v > 0)
                && n.data.as_ref() == Some(&json!({"reload":true})) =>
        {
            Ok(n)
        }
        Method::Revoked if n.lease.is_none() && n.seq.is_none() && n.data.is_none() => Ok(n),
        _ => Err(not_found()),
    }
}
