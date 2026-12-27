//! A signed host assertion is the only source of the caller identity. An
//! operation may supply only its normal arguments, never a second principal.
use super::super::{leases, permit};
use super::{ApiError, Method, NewAppSignal, Origin, Value, actions, not_found, office, records};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Request {
    pub member: String,
    pub app: i64,
    pub session: String,
    pub lease: Option<String>,
    pub input: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Document {
    pub rec: String,
    pub field: String,
    pub since: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscription {
    after: Option<String>,
}

pub(super) enum Operation {
    Open,
    Page(records::Query),
    Write(records::WriteRequest),
    Run(String, actions::AppActionRequest),
    Signal(NewAppSignal),
    DocState(Document),
    DocEdit(String, String, office::AppDocEdit),
    Subscribe(Option<String>),
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid remote app request.", "input")
}

fn decode<T: DeserializeOwned>(input: Value) -> Result<T, ApiError> {
    serde_json::from_value(input).map_err(|_| invalid())
}

fn take(input: &mut Value, key: &str) -> Result<String, ApiError> {
    match input.as_object_mut().and_then(|args| args.remove(key)) {
        Some(Value::String(s)) if !s.is_empty() => Ok(s),
        _ => Err(invalid()),
    }
}

fn hex_id(id: &str, length: usize) -> bool {
    id.len() == length && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Request {
    pub fn parse(peer: &Origin, method: Method, raw: Value) -> Result<Self, ApiError> {
        if raw.get("lease").is_some_and(|lease| !lease.is_string()) {
            return Err(not_found());
        }
        let req: Self = decode(raw)?;
        let lease_ok = match (method, req.lease.as_deref()) {
            (Method::Open | Method::Subscribe, None) => true,
            (Method::Open | Method::Push | Method::Revoked, _) | (_, None) => false,
            (_, Some(lease)) => leases::nonce(lease),
        };
        if !lease_ok
            || !leases::nonce(&req.session)
            || !(1..=9_007_199_254_740_991).contains(&req.app)
            || !permit::qualified(&req.member, peer)
        {
            return Err(not_found());
        }
        if !req.input.is_object() {
            return Err(invalid());
        }
        Ok(req)
    }
}

impl Operation {
    pub fn parse(method: Method, mut input: Value) -> Result<Self, ApiError> {
        match method {
            Method::Open if input.as_object().is_some_and(|fields| fields.is_empty()) => {
                Ok(Self::Open)
            }
            Method::Page => decode(input).map(Self::Page),
            Method::Write => decode(input).map(Self::Write),
            Method::Run => Ok(Self::Run(take(&mut input, "name")?, decode(input)?)),
            Method::Signal => decode(input).map(Self::Signal),
            Method::DocState => decode(input).map(Self::DocState),
            Method::DocEdit => Ok(Self::DocEdit(
                take(&mut input, "rec")?,
                take(&mut input, "field")?,
                decode(input)?,
            )),
            Method::Subscribe => {
                let sub: Subscription = decode(input)?;
                if sub.after.as_deref().is_some_and(|id| !hex_id(id, 32)) {
                    return Err(invalid());
                }
                Ok(Self::Subscribe(sub.after))
            }
            Method::Open | Method::Push | Method::Revoked => Err(invalid()),
        }
    }
}

// Count the exact transport payload before committing a mutation. Several
// small patches can otherwise produce a very large projected reply.
const RESPONSE: usize = 2 << 20;
struct Room(usize);

impl io::Write for Room {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("payload limit"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Serialize)]
struct Reply<'a, T> {
    data: &'a T,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expires_at: Option<i64>,
}

pub(super) fn reply(
    data: &impl Serialize,
    lease: Option<(String, i64)>,
) -> Result<Value, ApiError> {
    let (lease, expires_at) = lease.unzip();
    let response = Reply {
        data,
        lease,
        expires_at,
    };
    serde_json::to_writer(Room(RESPONSE), &response).map_err(|_| {
        ApiError::invalid_at(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The remote app reply exceeds 2 MiB.",
            "input",
        )
    })?;
    serde_json::to_value(response).map_err(ApiError::internal)
}
