//! Publish one public, text-only status on the configured Mastodon origin.
use super::read_json;
use reqwest::{
    Client, StatusCode,
    header::{ACCEPT, CONTENT_RANGE, CONTENT_TYPE},
};
use serde::{Deserialize, de::IgnoredAny};
use url::{Url, form_urlencoded};

#[cfg(test)]
#[path = "mastodon/tests.rs"]
mod tests;

const UNCONFIRMED: &str =
    "Mastodon did not confirm a public status. Check the account before retrying.";

#[derive(Deserialize)]
struct Status {
    id: String,
    visibility: String,
    error: Option<IgnoredAny>,
    // Require a JSON object, never a positional array.
    #[serde(flatten)]
    _other: IgnoredAny,
}

pub(super) async fn send(
    http: &Client,
    endpoint: &Url,
    token: &str,
    text: &str,
    transaction: &str,
) -> Result<(), &'static str> {
    if text.trim().is_empty() {
        return Err("A Mastodon status needs text.");
    }
    if transaction.is_empty() || !transaction.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("Invalid Mastodon idempotency key.");
    }
    let url = endpoint
        .join("/api/v1/statuses")
        .map_err(|_| "Invalid Mastodon origin.")?;
    let body = form_urlencoded::Serializer::new(String::new())
        .append_pair("status", text)
        .append_pair("visibility", "public")
        .finish();
    let response = http
        .post(url.clone())
        .bearer_auth(token)
        .header("Idempotency-Key", transaction)
        .header(ACCEPT, "application/json")
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
        .map_err(|_| UNCONFIRMED)?;
    match response.status() {
        StatusCode::OK | StatusCode::CREATED => {}
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err("Check the Mastodon user token and its write:statuses scope.");
        }
        StatusCode::UNPROCESSABLE_ENTITY => {
            return Err("Mastodon rejected the status. Check the instance's post length limit.");
        }
        _ => return Err(UNCONFIRMED),
    }
    if response.url() != &url || response.headers().contains_key(CONTENT_RANGE) {
        return Err(UNCONFIRMED);
    }
    let status: Status = read_json(response).await.map_err(|_| UNCONFIRMED)?;
    if status.error.is_some() || status.id.trim().is_empty() || status.visibility != "public" {
        return Err(UNCONFIRMED);
    }
    Ok(())
}
