//! Logos Delivery REST API, api-spec/{filterapi_v2_*,lightpushapi_v3}.yaml
//! https://github.com/logos-messaging/logos-delivery-rest-api
//! No admin, peer management, automatic sharding or relay endpoints.

use axum::http::{Method, StatusCode};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rchat_mesh::{
    frame::{self, Kind},
    instance::FUTURE_MINUTES,
    keys::room_mesh_topic,
    seal::{FrameHash, frame_hash},
};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

use super::{ApiError, WakuFrame, invalid, unavailable};

pub(super) struct Client {
    origin: String,
    shard: String,
    http: crate::outbound::Outbound,
    #[cfg(test)]
    pub(super) emulator: Option<super::tests::Emulator>,
}

const FILTER: &str = "/filter/v2/subscriptions";
const PUSH: &str = "/lightpush/v3/message";

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Subscription {
    request_id: String,
    status_desc: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pushed {
    relay_peer_count: u32,
    status_desc: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    content_topic: String,
    payload: String,
    version: u32,
    timestamp: i64,
    ephemeral: bool,
}

pub(super) fn current(now: i64) -> Result<u32, ApiError> {
    let unix = u64::try_from(now).map_err(|_| invalid())?;
    let minutes = unix.checked_sub(frame::EPOCH_UNIX).ok_or_else(invalid)? / 60;
    if minutes > 0xff_ffff {
        return Err(invalid());
    }
    Ok(minutes as u32)
}

pub(super) fn topic_ok(topic: &str, now: u32) -> bool {
    let Some((route, day)) = topic
        .strip_prefix("/rchat/1/m-")
        .and_then(|t| t.strip_suffix("/proto"))
        .and_then(|s| s.split_once('-'))
    else {
        return false;
    };
    let Ok(day) = day.parse::<u32>() else {
        return false;
    };
    let mut bytes = [0; 4];
    (now / 1440).checked_sub(day).is_some_and(|n| n < 2)
        && hex::decode_to_slice(route, &mut bytes).is_ok()
        && room_mesh_topic(bytes, day) == topic
}

impl WakuFrame {
    pub(super) fn check(&self, now: u32) -> Result<FrameHash, ApiError> {
        if self.payload.len() > 292 || !topic_ok(&self.topic, now) {
            return Err(invalid());
        }
        let raw = STANDARD.decode(&self.payload).map_err(|_| invalid())?;
        let packet = frame::split(&raw).ok_or_else(invalid)?;
        if !packet.head.p2p
            || packet.head.kind != Kind::Msg as u8
            || packet.head.minute > now.saturating_add(FUTURE_MINUTES)
            || packet.sealed.len() <= rchat_mesh::budget::TAG
            || self.topic != room_mesh_topic(packet.head.route, packet.head.day())
        {
            return Err(invalid());
        }
        Ok(frame_hash(&raw))
    }
}

impl Client {
    pub(super) fn new(port: u16, cluster: u16, shard: u16) -> anyhow::Result<Self> {
        let origin = format!("http://127.0.0.1:{port}");
        let http = crate::net_guard::operator_client(
            [origin.as_str()],
            Duration::from_secs(7),
            Some(Duration::from_secs(1)),
        )?;
        Ok(Self {
            origin,
            http,
            shard: format!("/waku/2/rs/{cluster}/{shard}"),
            #[cfg(test)]
            emulator: None,
        })
    }

    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<serde_json::Value>,
        max: usize,
    ) -> Result<Vec<u8>, ApiError> {
        let url = format!("{}{path}", self.origin);
        let mut request = match method {
            Method::GET => self.http.get(url),
            Method::POST => self.http.post(url),
            Method::DELETE => self.http.delete(url),
            _ => return Err(unavailable()),
        };
        let body = body
            .map(|b| serde_json::to_vec(&b))
            .transpose()
            .map_err(|_| unavailable())?;
        if let Some(data) = &body {
            request = request
                .header(
                    "content-type",
                    crate::outbound::Value::Fixed("application/json"),
                )
                .body(data.clone());
        }
        #[cfg(test)]
        let (status, bytes) = {
            drop(request);
            self.emulator
                .as_ref()
                .ok_or_else(unavailable)?
                .call(method, path, body)?
        };
        #[cfg(not(test))]
        let (status, bytes) = {
            let mut response = request.send().await.map_err(|_| unavailable())?;
            if response.content_length().is_some_and(|s| s > max as u64) {
                return Err(unavailable());
            }
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
                if chunk.len() > max - data.len() {
                    return Err(unavailable());
                }
                data.extend_from_slice(&chunk);
            }
            (response.status(), data)
        };
        if status != StatusCode::OK || bytes.len() > max {
            return Err(unavailable());
        }
        Ok(bytes)
    }

    pub(super) async fn filter(&self, topics: &[String], enable: bool) -> Result<(), ApiError> {
        let id = hex::encode(rand::random::<[u8; 16]>());
        let body = json!({
            "requestId": id,
            "contentFilters": topics,
            "pubsubTopic": self.shard,
        });
        let method = if enable { Method::POST } else { Method::DELETE };
        let bytes = self.call(method, FILTER, Some(body), 2048).await?;
        let ack: Subscription = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if ack.request_id != id || ack.status_desc.as_deref().is_some_and(|s| s != "OK") {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) async fn push(&self, frame: &WakuFrame, now_ms: i64) -> Result<(), ApiError> {
        let body = json!({
            "pubsubTopic": self.shard,
            "message": {
                "contentTopic": frame.topic,
                "payload": frame.payload,
                "timestamp": now_ms.checked_mul(1_000_000).ok_or_else(invalid)?,
                "ephemeral": true,
                "version": 0,
            }
        });
        let bytes = self.call(Method::POST, PUSH, Some(body), 2048).await?;
        let ack: Pushed = serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if ack.relay_peer_count == 0 || ack.status_desc.is_some() {
            return Err(unavailable());
        }
        Ok(())
    }

    pub(super) async fn poll(&self, topic: &str, now: u32) -> Result<Vec<WakuFrame>, ApiError> {
        if !topic_ok(topic, now) {
            return Err(invalid());
        }
        let path = format!("/filter/v2/messages/{}", topic.replace('/', "%2F"));
        let bytes = self.call(Method::GET, &path, None, 32 * 1024).await?;
        let entries: Vec<serde_json::Value> =
            serde_json::from_slice(&bytes).map_err(|_| unavailable())?;
        if entries.len() > 50 {
            return Err(unavailable());
        }
        Ok(entries
            .into_iter()
            .filter_map(|item| serde_json::from_value::<Message>(item).ok())
            .filter(|item| {
                item.content_topic == topic
                    && item.version == 0
                    && item.ephemeral
                    && item.timestamp > 0
            })
            .map(|item| WakuFrame {
                topic: item.content_topic,
                payload: item.payload,
            })
            .filter(|frame| frame.check(now).is_ok())
            .collect())
    }
}
