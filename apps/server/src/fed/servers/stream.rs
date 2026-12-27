//! Signed, transient remote server subscriptions. The member copy assigns
//! opaque socket ids. Only their holder can address them, including over the bus.

#![allow(clippy::result_large_err)]
use super::*;
use crate::{fanout::Topic, ws::WsEvent};
use rchat_fed::{
    limits::relay as max,
    servers::{
        PUSH, REALTIME,
        stream::{Conn, Cursor, Delivery, StreamId},
    },
};
use rchat_wire::ClientMsg;
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Mutex};
use tokio::sync::mpsc;

mod cluster;
mod delivery;
mod door;
mod holder;
mod presence;

pub(crate) use door::{Links, allows, membership_changed};

#[derive(Default)]
pub(crate) struct Runtime {
    owner: cluster::Owner,
    presence: presence::Presence,
    sockets: Mutex<HashMap<String, holder::HostSockets>>,
    streams: Mutex<HashMap<String, delivery::Sender>>,
    cursors: Mutex<HashMap<(String, StreamId), (Instant, Cursor)>>,
}

/// Each admitted account contributes once, even when several tabs or a
/// voice channel share that account. Pending and refused sockets do not.
pub(crate) fn live_members(state: &AppState, host: &str) -> usize {
    state
        .remote_streams
        .sockets
        .lock()
        .unwrap()
        .get(host)
        .map_or_else(
            || state.remote_streams.owner.hint(host),
            holder::HostSockets::live,
        )
}

pub(super) fn protocol_routes() -> Router<AppState> {
    Router::new()
        .route(&format!("/fed{REALTIME}"), post(realtime))
        .route(&format!("/fed{PUSH}"), post(push))
}

async fn realtime(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, request) =
        match authenticate::<pb::RealtimeRequest>(&state, &headers, &body, REALTIME).await {
            Ok(pair) => pair,
            Err(response) => return response,
        };
    if let Err(err) = permitted(&state.db, &peer.0, REALTIME, Dir::In).await {
        return err.into_response();
    }
    if let Err(response) = quota(&state, &peer, &request).await {
        return response;
    }
    cluster::route(&state, &peer, Work::Realtime(request)).await
}

async fn quota(
    state: &AppState,
    peer: &Peer,
    request: &pb::RealtimeRequest,
) -> Result<(), Response> {
    // The HTTP gate charges calls. Also budget frames, since one accepted
    // request can contain dozens of separate virtual-socket actions.
    static FRAMES: LazyLock<crate::limits::shared::Rate> =
        LazyLock::new(|| crate::limits::shared::Rate::new("fed_servers_frames", 100_000));
    let host = peer.0.authority();
    let mut members = HashMap::new();
    for frame in &request.frames {
        let name = peer
            .qualified(&frame.username)
            .map_err(IntoResponse::into_response)?;
        *members.entry(name).or_insert(0u32) += 1;
    }
    if members.is_empty() {
        return Err(StatusCode::BAD_REQUEST.into_response());
    }
    let take = async |key: String, count: u32, limit: u32| {
        FRAMES
            .take(
                state,
                &key,
                Budget::Window {
                    limit,
                    window: Duration::from_secs(60),
                },
                f64::from(count),
            )
            .await
            .map_err(|wait| {
                ApiError::rate("Too many remote frames.", Some(wait.as_secs() + 1)).into_response()
            })
    };
    take(
        format!("host:{host}"),
        request.frames.len() as u32,
        state.limits.fed_servers_calls(live_members(state, host)),
    )
    .await?;
    for (name, count) in members {
        take(
            format!("member:{name}"),
            count,
            state.limits.fed_relay_calls_per_account_minute,
        )
        .await?;
    }
    Ok(())
}

async fn apply_frames(state: &AppState, peer: &Peer, request: pb::RealtimeRequest) -> Response {
    let mut refused = Vec::new();
    for (index, frame) in request.frames.into_iter().enumerate() {
        if let Err(reason) = holder::accept(state, peer, frame).await {
            refused.push(pb::FrameRefusal {
                index: index as u32,
                reason: reason.into(),
            });
        }
    }
    proto(pb::RealtimeResponse { refused })
}

async fn push(State(state): State<AppState>, headers: HeaderMap, body: Bytes) -> Response {
    let (peer, request) = match authenticate::<pb::PushRequest>(&state, &headers, &body, PUSH).await
    {
        Ok(pair) => pair,
        Err(response) => return response,
    };
    if let Err(err) = permitted(&state.db, &peer.0, PUSH, Dir::In).await {
        return err.into_response();
    }
    cluster::route(&state, &peer, Work::Push(request)).await
}

enum Work {
    Realtime(pb::RealtimeRequest),
    Push(pb::PushRequest),
}

impl Work {
    async fn apply(self, state: &AppState, peer: &Peer) -> Response {
        match self {
            Self::Realtime(request) => apply_frames(state, peer, request).await,
            Self::Push(request) => apply_push(state, peer, request),
        }
    }
}

fn apply_push(state: &AppState, peer: &Peer, request: pb::PushRequest) -> Response {
    let host = peer.0.authority();
    let Ok(stream) = StreamId::try_from(request.stream.as_slice()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let mut map = state.remote_streams.cursors.lock().unwrap();
    if map.len() >= 4096 {
        map.retain(|_, (last, _)| last.elapsed().as_secs() < 300);
    }
    let key = (host.to_owned(), stream);
    if !map.contains_key(&key) && (!request.resync || map.len() >= 4096) {
        return proto(pb::PushResponse {
            acked: 0,
            unknown_epoch: true,
        });
    }
    let (last, cursor) = map
        .entry(key)
        .or_insert_with(|| (Instant::now(), Cursor::default()));
    *last = Instant::now();
    match cursor.accept(request, |delivery| door::deliver(state, host, delivery)) {
        Ok(reply) => proto(reply),
        Err(_) => StatusCode::BAD_REQUEST.into_response(),
    }
}

/// Only an explicit channel scope can address a remote connection. No local
/// account, device, grant, direct message or other-server operation is forwarded.
fn channel_msg(channel: i64, msg: &Value) -> Option<ClientMsg> {
    let command: ClientMsg = serde_json::from_value(msg.clone()).ok()?;
    let ok = match &command {
        ClientMsg::VoiceJoin { channel_id, .. }
        | ClientMsg::VoiceStage { channel_id, .. }
        | ClientMsg::RtcSignal {
            channel_id: Some(channel_id),
            dm_id: None,
            ..
        } => *channel_id == channel,
        ClientMsg::VoiceAudio { .. } | ClientMsg::VoiceLeave => true,
        ClientMsg::Typing { scope } | ClientMsg::TypingStop { scope } => {
            *scope == format!("c{channel}")
        }
        _ => false,
    };
    ok.then_some(command)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Command {
    channel: i64,
    msg: Value,
}

impl Command {
    fn kind(&self) -> &str {
        self.msg.get("type").and_then(Value::as_str).unwrap_or("")
    }
}

#[cfg(test)]
mod tests;
