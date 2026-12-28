//! Upload a single video to a channel owned by the configured PeerTube account.
use super::read_json;
use rchat_client::multipart::{Form, Part};
use reqwest::{
    Client, Response, StatusCode,
    header::{ACCEPT, CACHE_CONTROL, CONTENT_RANGE},
};
use serde::{
    Deserialize,
    de::{DeserializeOwned, IgnoredAny},
};
use url::Url;

#[cfg(test)]
#[path = "peertube/tests.rs"]
mod tests;

const PUBLIC: u64 = 1;
const ACCOUNT_ERROR: &str =
    "Could not verify the PeerTube account. Check the origin and user token.";
const UNCONFIRMED: &str =
    "Could not confirm a public video on the selected PeerTube channel. Check it before retrying.";

#[derive(Deserialize)]
struct Id {
    id: u64,
    #[serde(flatten)]
    _other: IgnoredAny,
}

#[derive(Deserialize)]
struct Reply<T> {
    error: Option<IgnoredAny>,
    #[serde(flatten)]
    value: T,
}

#[derive(Deserialize)]
struct Account {
    #[serde(rename = "videoChannels")]
    channels: Vec<Id>,
}

#[derive(Deserialize)]
struct Upload {
    video: Id,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Video {
    id: u64,
    is_local: bool,
    name: String,
    channel: Id,
    privacy: Id,
}

pub(super) fn validate(
    channel: u64,
    title: &str,
    description: &str,
    mime: &str,
) -> Result<(), &'static str> {
    if channel == 0 {
        return Err("Set a positive PeerTube channel ID.");
    }
    if title.trim().chars().count() < 3
        || title.chars().count() > 120
        || title.chars().any(char::is_control)
    {
        return Err("Use a one-line PeerTube title of 3 to 120 characters.");
    }
    if !description.is_empty()
        && (description.trim().chars().count() < 3
            || description.chars().count() > 10_000
            || description
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')))
    {
        return Err("Use a PeerTube description of 3 to 10,000 characters or leave it empty.");
    }
    if !matches!(mime, "video/mp4" | "video/webm") {
        return Err("Choose an MP4 or WebM video for PeerTube.");
    }
    Ok(())
}

async fn reply<T: DeserializeOwned>(
    response: Response,
    url: &Url,
    failure: &'static str,
) -> Result<T, &'static str> {
    if response.url() != url || response.headers().contains_key(CONTENT_RANGE) {
        return Err(failure);
    }
    let body: Reply<T> = read_json(response).await.map_err(|_| failure)?;
    if body.error.is_some() {
        return Err(failure);
    }
    Ok(body.value)
}

async fn get<T: DeserializeOwned>(
    http: &Client,
    endpoint: &Url,
    token: &str,
    path: &str,
    failure: &'static str,
) -> Result<T, &'static str> {
    let url = endpoint.join(path).map_err(|_| failure)?;
    let response = http
        .get(url.clone())
        .bearer_auth(token)
        .header(ACCEPT, "application/json")
        .header(CACHE_CONTROL, "no-cache, no-store")
        .send()
        .await
        .map_err(|_| failure)?;
    if response.status() != StatusCode::OK {
        return Err(failure);
    }
    reply(response, &url, failure).await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn send(
    http: &Client,
    endpoint: &Url,
    token: &str,
    channel: u64,
    title: &str,
    description: &str,
    mime: &str,
    video: Vec<u8>,
) -> Result<(), &'static str> {
    validate(channel, title, description, mime)?;
    if video.is_empty() {
        return Err("The selected PeerTube video is empty.");
    }
    let account: Account = get(http, endpoint, token, "/api/v1/users/me", ACCOUNT_ERROR).await?;
    if !account.channels.iter().any(|c| c.id == channel) {
        return Err("The selected channel does not belong to this PeerTube account.");
    }

    // A single multipart upload needs no server-provided upload URL or original filename.
    let filename = if mime == "video/mp4" {
        "video.mp4"
    } else {
        "video.webm"
    };
    let file = Part::bytes(video)
        .file_name(filename)
        .mime_str(mime)
        .map_err(|_| "Invalid video type.")?;
    let mut form = Form::new()
        .text("name", title.to_owned())
        .text("channelId", channel.to_string())
        .text("privacy", PUBLIC.to_string())
        .text("waitTranscoding", "true");
    if !description.is_empty() {
        form = form.text("description", description.to_owned());
    }
    let url = endpoint
        .join("/api/v1/videos/upload")
        .map_err(|_| "Invalid PeerTube origin.")?;
    let response = http
        .post(url.clone())
        .bearer_auth(token)
        .header(ACCEPT, "application/json")
        .multipart(form.part("videofile", file))
        .send()
        .await
        .map_err(|_| UNCONFIRMED)?;
    match response.status() {
        StatusCode::OK | StatusCode::CREATED => {}
        StatusCode::PAYLOAD_TOO_LARGE => {
            return Err("Check the PeerTube upload size limit and account quota.");
        }
        StatusCode::UNSUPPORTED_MEDIA_TYPE | StatusCode::UNPROCESSABLE_ENTITY => {
            return Err("PeerTube could not process the selected video.");
        }
        _ => return Err(UNCONFIRMED),
    }

    // The upload receipt contains IDs only. Read the details from the same origin
    // using the numeric ID, ignoring any URLs returned by the server.
    let upload: Upload = reply(response, &url, UNCONFIRMED).await?;
    let id = upload.video.id;
    if id == 0 {
        return Err(UNCONFIRMED);
    }
    let path = format!("/api/v1/videos/{id}");
    let result: Video = get(http, endpoint, token, &path, UNCONFIRMED).await?;
    if result.id != id
        || !result.is_local
        || result.name != title
        || result.channel.id != channel
        || result.privacy.id != PUBLIC
    {
        return Err(UNCONFIRMED);
    }
    Ok(())
}
