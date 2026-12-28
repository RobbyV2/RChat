//! One Client-Server API transaction on the selected homeserver. The caller
//! supplies a validated origin and a timeout-bound client with redirects off.
use reqwest::{
    Client, RequestBuilder, StatusCode,
    header::{ACCEPT, CACHE_CONTROL, CONTENT_RANGE, CONTENT_TYPE},
};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use std::collections::HashSet;
use url::Url;

#[cfg(test)]
#[path = "matrix/tests.rs"]
mod tests;

const ACCOUNT: &str = "Could not verify the configured Matrix sender.";
const STATE: &str = "Could not confirm the Matrix room state and joined membership.";
const ENCRYPTED: &str = "RChat cannot publish to an encrypted Matrix room.";
const UNCONFIRMED: &str = "Matrix delivery is unconfirmed. Check the room before retrying.";

// Typed fields reject duplicate keys. Flattening also requires JSON objects,
// so positional arrays cannot masquerade as successful Matrix responses.
#[derive(Deserialize)]
struct Reply<T> {
    errcode: Option<IgnoredAny>,
    error: Option<IgnoredAny>,
    #[serde(flatten)]
    data: T,
}

impl<T> Reply<T> {
    fn confirmed(&self) -> bool {
        self.errcode.is_none() && self.error.is_none()
    }
}

#[derive(Deserialize)]
struct Account {
    user_id: String,
    #[serde(default)]
    is_guest: bool,
}

#[derive(Deserialize)]
struct Sent {
    event_id: String,
}

#[derive(Deserialize)]
struct StateEvent {
    room_id: String,
    sender: String,
    #[serde(rename = "type")]
    kind: String,
    state_key: String,
    content: Content,
    #[serde(flatten)]
    _other: IgnoredAny,
}

#[derive(Deserialize)]
struct Content {
    membership: Option<serde_json::Value>,
    #[serde(flatten)]
    _other: IgnoredAny,
}

fn identifier(value: &str, sigil: char) -> bool {
    (2..=255).contains(&value.len())
        && value.starts_with(sigil)
        && value.bytes().all(|b| b.is_ascii_graphic())
}

pub(super) fn validate(sender: &str, room: &str) -> Result<(), &'static str> {
    let qualified = |(name, host): (&str, &str)| name.len() > 1 && !host.is_empty();
    if !identifier(sender, '@') || !sender.split_once(':').is_some_and(qualified) {
        return Err("Use the full Matrix user ID of the sending account.");
    }
    // Since room version 12 the opaque room ID can omit the server name.
    if !identifier(room, '!') || !room.split_once(':').is_none_or(qualified) {
        return Err("Use a Matrix room ID beginning with !. Room aliases are unsupported.");
    }
    Ok(())
}

fn api(origin: &Url, parts: &[&str]) -> Result<Url, &'static str> {
    let mut url = origin.clone();
    url.path_segments_mut()
        .map_err(|_| "Invalid Matrix homeserver.")?
        .clear()
        .extend(["_matrix", "client", "v3"])
        .extend(parts);
    Ok(url)
}

async fn request<T: DeserializeOwned>(
    request: RequestBuilder,
    url: &Url,
    token: &str,
    failure: &'static str,
) -> Result<T, &'static str> {
    let response = request
        .bearer_auth(token)
        .header(ACCEPT, "application/json")
        .header(CACHE_CONTROL, "no-cache, no-store")
        .send()
        .await
        .map_err(|_| failure)?;
    if response.status() != StatusCode::OK
        || response.url() != url
        || response.headers().contains_key(CONTENT_RANGE)
    {
        return Err(failure);
    }
    super::read_json(response).await.map_err(|_| failure)
}

// Only a complete state snapshot can establish the absence of encryption.
// A missing endpoint or a redacted encryption event is never permission.
fn check_state(events: &[StateEvent], room: &str, sender: &str) -> Result<(), &'static str> {
    let mut keys = HashSet::new();
    let mut created = false;
    let mut joined = false;
    for event in events {
        let key = (event.kind.as_str(), event.state_key.as_str());
        if event.room_id != room || event.kind.is_empty() || !keys.insert(key) {
            return Err(STATE);
        }
        match key {
            ("m.room.encryption", _) => return Err(ENCRYPTED),
            ("m.room.create", "") => created = true,
            ("m.room.create", _) => return Err(STATE),
            ("m.room.member", user) if user == sender => {
                joined = event.sender == sender
                    && event.content.membership.as_ref().and_then(|m| m.as_str()) == Some("join");
            }
            _ => {}
        }
    }
    if !created || !joined {
        return Err(STATE);
    }
    Ok(())
}

pub(super) async fn send(
    http: &Client,
    endpoint: &Url,
    sender: &str,
    token: &str,
    room: &str,
    text: &str,
    transaction: &str,
) -> Result<(), &'static str> {
    validate(sender, room)?;
    if matches!(transaction, "" | "." | "..") || !transaction.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err("Invalid Matrix transaction ID.");
    }

    let url = api(endpoint, &["account", "whoami"])?;
    let account: Reply<Account> = request(http.get(url.clone()), &url, token, ACCOUNT).await?;
    if !account.confirmed() || account.data.user_id != sender || account.data.is_guest {
        return Err(ACCOUNT);
    }

    let url = api(endpoint, &["rooms", room, "state"])?;
    let state: Vec<StateEvent> = request(http.get(url.clone()), &url, token, STATE).await?;
    check_state(&state, room, sender)?;
    drop(state);

    let url = api(
        endpoint,
        &["rooms", room, "send", "m.room.message", transaction],
    )?;
    // Prevent text copied from a post from creating intentional Matrix mentions.
    let body = serde_json::json!({"msgtype": "m.text", "body": text, "m.mentions": {}});
    let put = http
        .put(url.clone())
        .header(CONTENT_TYPE, "application/json")
        .body(body.to_string());
    let sent: Reply<Sent> = request(put, &url, token, UNCONFIRMED).await?;
    if !sent.confirmed() || !identifier(&sent.data.event_id, '$') {
        return Err(UNCONFIRMED);
    }
    Ok(())
}
