//! A generated operation binds its method, path, parameters and response decoder here.
use futures_util::{Stream, stream};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::HashSet;

use crate::{Client, Error, Method, Response, Result, Secret};

pub struct Api<'a>(pub(crate) &'a Client);

impl Client {
    pub fn api(&self) -> Api<'_> {
        Api(self)
    }
}

/// The entry for one operation in the versioned document.
pub struct Operation {
    pub id: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub paged: bool,
    pub headers: &'static [&'static str],
}

pub(crate) enum Payload {
    Empty,
    Bytes(&'static str, Vec<u8>),
    Form(reqwest::multipart::Form),
}

impl Payload {
    pub(crate) fn json(body: &impl Serialize) -> Result<Self> {
        let bytes = serde_json::to_vec(body).map_err(|_| Error::Encode)?;
        Ok(Self::Bytes("application/json", bytes))
    }

    pub(crate) fn form(fields: &[(&str, &str)]) -> Result<Self> {
        let bytes = serde_urlencoded::to_string(fields).map_err(|_| Error::Encode)?;
        Ok(Self::Bytes(
            "application/x-www-form-urlencoded",
            bytes.into_bytes(),
        ))
    }
}

pub(crate) fn json<T: DeserializeOwned>(bytes: Vec<u8>) -> Result<T> {
    serde_json::from_slice(if bytes.is_empty() { b"null" } else { &bytes })
        .map_err(|_| Error::Decode)
}

/// A nullable property that is present, even when its value is null.
pub(crate) fn present<'de, D, T>(d: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::Deserialize<'de>,
{
    serde::Deserialize::deserialize(d).map(Some)
}

pub(crate) fn parameters(query: &impl Serialize) -> Result<Vec<(String, String)>> {
    let Value::Object(fields) = serde_json::to_value(query).map_err(|_| Error::Encode)? else {
        return Err(Error::Encode);
    };
    let mut pairs = Vec::new();
    for (key, value) in fields {
        let values = match value {
            Value::Array(values) => values,
            other => vec![other],
        };
        for item in values {
            let text = match item {
                Value::Null => continue,
                Value::Bool(_) | Value::Number(_) => item.to_string(),
                Value::String(s) => s,
                _ => return Err(Error::Encode),
            };
            pairs.push((key.clone(), text));
        }
    }
    Ok(pairs)
}

/// An operation is sent only by calling `send` or consuming `pages`.
#[must_use]
pub struct Call<'a, T, const PAGED: bool> {
    client: &'a Client,
    op: &'static Operation,
    path: Vec<String>,
    query: Result<Vec<(String, String)>>,
    headers: HeaderMap,
    payload: Result<Payload>,
    decode: fn(Vec<u8>) -> Result<T>,
}

impl<'a, T, const PAGED: bool> Call<'a, T, PAGED> {
    pub(crate) fn new(
        client: &'a Client,
        op: &'static Operation,
        path: Vec<String>,
        query: Result<Vec<(String, String)>>,
        payload: Result<Payload>,
        decode: fn(Vec<u8>) -> Result<T>,
    ) -> Self {
        Self {
            client,
            op,
            path,
            query,
            headers: HeaderMap::new(),
            payload,
            decode,
        }
    }

    /// Only headers declared for this operation are accepted.
    pub fn header(mut self, key: &str, value: Secret<String>) -> Result<Self> {
        if !self
            .op
            .headers
            .iter()
            .any(|allowed| key.eq_ignore_ascii_case(allowed))
        {
            return Err(Error::Path);
        }
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|_| Error::Path)?;
        let mut value = HeaderValue::from_str(value.expose()).map_err(|_| Error::Credential)?;
        value.set_sensitive(true);
        self.headers.insert(name, value);
        Ok(self)
    }

    async fn next(&mut self) -> Result<Response<T>> {
        let parts = self.path.iter().map(String::as_str).collect::<Vec<_>>();
        let query = self
            .query
            .as_ref()
            .map_err(|_| Error::Encode)?
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect::<Vec<_>>();
        let payload = std::mem::replace(&mut self.payload, Ok(Payload::Empty))?;
        let reply = self
            .client
            .send(
                self.op.method.clone(),
                &parts,
                &query,
                self.headers.clone(),
                payload,
            )
            .await?;
        Ok(Response {
            value: (self.decode)(reply.value)?,
            next_cursor: reply.next_cursor,
        })
    }

    pub async fn send(mut self) -> Result<Response<T>> {
        self.next().await
    }
}

impl<'a, T: 'a> Call<'a, T, true> {
    /// Fetch each page on demand. A repeated cursor ends the stream with an error.
    pub fn pages(self) -> impl Stream<Item = Result<T>> + 'a {
        stream::try_unfold(
            (Some(self), HashSet::new()),
            |(call, mut seen)| async move {
                let Some(mut call) = call else {
                    return Ok(None);
                };
                let page = call.next().await?;
                let next = if let Some(cursor) = page.next_cursor {
                    if cursor.is_empty() || !seen.insert(cursor.clone()) {
                        return Err(Error::Decode);
                    }
                    let pairs = call.query.as_mut().map_err(|_| Error::Encode)?;
                    pairs.retain(|(k, _)| k != "cursor");
                    pairs.push(("cursor".to_owned(), cursor));
                    Some(call)
                } else {
                    None
                };
                Ok(Some((page.value, (next, seen))))
            },
        )
    }
}

/// Request data for a dynamically selected operation. The generated calls
/// choose the appropriate variant from the schema on behalf of Rust callers.
#[derive(Default)]
pub enum RawBody {
    #[default]
    Empty,
    Json(Value),
    Form(Vec<(String, String)>),
    Bytes(Vec<u8>),
    Png(Vec<u8>),
    Multipart(reqwest::multipart::Form),
}

impl<'a> Api<'a> {
    /// Resolve a generated operation name, substituting path parameters as
    /// separate URL components. Dynamic clients can decode the response bytes
    /// as JSON or keep a binary response intact. Headers still go through
    /// `Call::header`, and pagination is available as `Response::next_cursor`.
    pub fn call(
        &self,
        operation: &str,
        path: &std::collections::BTreeMap<String, String>,
        query: &Value,
        body: RawBody,
    ) -> Result<Call<'a, Vec<u8>, false>> {
        let op = crate::api::OPS
            .iter()
            .find(|op| op.id == operation)
            .ok_or(Error::Path)?;
        let mut used = HashSet::new();
        let mut parts = Vec::new();
        for part in op.path.trim_start_matches('/').split('/') {
            if let Some(name) = part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
                let value = path
                    .get(name)
                    .filter(|s| !s.is_empty())
                    .ok_or(Error::Path)?;
                used.insert(name);
                parts.push(value.clone());
            } else {
                parts.push(part.to_owned());
            }
        }
        if used.len() != path.len() {
            return Err(Error::Path);
        }
        let body = match body {
            RawBody::Empty => Payload::Empty,
            RawBody::Json(value) => Payload::json(&value)?,
            RawBody::Bytes(bytes) => Payload::Bytes("application/octet-stream", bytes),
            RawBody::Png(bytes) => Payload::Bytes("image/png", bytes),
            RawBody::Multipart(form) => Payload::Form(form),
            RawBody::Form(fields) => Payload::form(
                &fields
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect::<Vec<_>>(),
            )?,
        };
        Ok(Call::new(
            self.0,
            op,
            parts,
            Ok(parameters(query)?),
            Ok(body),
            Ok,
        ))
    }
}
