use crate::{Client, Error, Result, wire::ClientMsg};
use futures_util::{SinkExt, StreamExt};
use rchat_fed::pb::realtime;
use reqwest::{StatusCode, Upgraded, header::*};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{
        Message,
        handshake::{client::generate_key, derive_accept_key},
        protocol::{Role, WebSocketConfig},
    },
};

const EVENT_MAX: usize = 8 << 20;
const COMMAND_MAX: usize = 64 << 10;

pub(super) struct Socket {
    stream: WebSocketStream<Upgraded>,
    binary: bool,
}

impl Socket {
    pub(super) async fn close(&mut self) {
        let _ = self.stream.close(None).await;
    }
}

pub(super) async fn open(client: &Client) -> Result<Socket> {
    let key = generate_key();
    let response = client
        .upgrade()?
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header(SEC_WEBSOCKET_VERSION, "13")
        .header(SEC_WEBSOCKET_KEY, &key)
        .header(SEC_WEBSOCKET_PROTOCOL, realtime::PROTOCOL)
        .send()
        .await
        .map_err(|_| Error::Transport)?;
    if !valid(response.status(), response.headers(), &key) {
        return Err(Error::Transport);
    }
    let binary = response.headers().contains_key(SEC_WEBSOCKET_PROTOCOL);
    let stream = response.upgrade().await.map_err(|_| Error::Transport)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(EVENT_MAX))
        .max_frame_size(Some(EVENT_MAX));
    Ok(Socket {
        stream: WebSocketStream::from_raw_socket(stream, Role::Client, Some(config)).await,
        binary,
    })
}

fn valid(status: StatusCode, headers: &HeaderMap, key: &str) -> bool {
    let contains = |name, word: &str| {
        headers
            .get_all(name)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|words| words.split(','))
            .any(|s| s.trim().eq_ignore_ascii_case(word))
    };
    status == StatusCode::SWITCHING_PROTOCOLS
        && contains(CONNECTION, "upgrade")
        && contains(UPGRADE, "websocket")
        && headers.get_all(SEC_WEBSOCKET_ACCEPT).iter().count() == 1
        && headers
            .get(SEC_WEBSOCKET_ACCEPT)
            .is_some_and(|v| v == &derive_accept_key(key.as_bytes()))
        && headers.get_all(SEC_WEBSOCKET_PROTOCOL).iter().count() <= 1
        && headers
            .get(SEC_WEBSOCKET_PROTOCOL)
            .is_none_or(|p| p == realtime::PROTOCOL)
        && !headers.contains_key(SEC_WEBSOCKET_EXTENSIONS)
}

pub(super) async fn send(socket: &mut Socket, msg: ClientMsg) -> Result<()> {
    let json = serde_json::to_string(&msg).map_err(|_| Error::Encode)?;
    if json.len() > COMMAND_MAX {
        return Err(Error::TooLarge);
    }
    let frame = if socket.binary
        && let Some(bytes) = realtime::encode_command(&json)
        && bytes.len() <= COMMAND_MAX
    {
        Message::Binary(bytes.into())
    } else {
        Message::Text(json.into())
    };
    socket
        .stream
        .send(frame)
        .await
        .map_err(|_| Error::Transport)
}

pub(super) enum Incoming {
    Text(String),
    Closed(u16),
    Ready,
    Heartbeat,
}

pub(super) async fn read(socket: &mut Socket) -> Result<Incoming> {
    loop {
        match socket.stream.next().await {
            Some(Ok(Message::Text(s))) => return Ok(Incoming::Text(s.to_string())),
            Some(Ok(Message::Binary(bytes))) if socket.binary => {
                if let Some(text) = realtime::decode_event(&bytes, EVENT_MAX) {
                    return Ok(Incoming::Text(text));
                }
            }
            Some(Ok(Message::Close(frame))) => {
                let _ = socket.stream.flush().await;
                return Ok(Incoming::Closed(frame.map_or(1005, |f| f.code.into())));
            }
            Some(Ok(Message::Ping(_))) => {
                socket.stream.flush().await.map_err(|_| Error::Transport)?;
                return Ok(Incoming::Heartbeat);
            }
            Some(Ok(Message::Pong(bytes))) if bytes.as_ref() == b"ready" => {
                return Ok(Incoming::Ready);
            }
            Some(Ok(_)) => {}
            _ => return Err(Error::Transport),
        }
    }
}

// A pong orders the REST catch-up after the server has read our subscriptions.
pub(super) async fn barrier(socket: &mut Socket) -> Result<()> {
    socket
        .stream
        .send(Message::Ping(b"ready".to_vec().into()))
        .await
        .map_err(|_| Error::Transport)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgrades_require_the_requested_protocol_and_key() {
        let key = generate_key();
        let mut headers = HeaderMap::new();
        headers.insert(CONNECTION, HeaderValue::from_static("keep-alive, Upgrade"));
        headers.insert(UPGRADE, HeaderValue::from_static("WebSocket"));
        headers.insert(
            SEC_WEBSOCKET_ACCEPT,
            derive_accept_key(key.as_bytes()).parse().unwrap(),
        );
        let upgrade = StatusCode::SWITCHING_PROTOCOLS;
        assert!(valid(upgrade, &headers, &key));
        assert!(!valid(StatusCode::OK, &headers, &key));
        assert!(!valid(upgrade, &headers, &generate_key()));
        headers.insert(SEC_WEBSOCKET_PROTOCOL, HeaderValue::from_static("unknown"));
        assert!(!valid(upgrade, &headers, &key));
        let protocol = HeaderValue::from_static(realtime::PROTOCOL);
        headers.insert(SEC_WEBSOCKET_PROTOCOL, protocol.clone());
        assert!(valid(upgrade, &headers, &key));
        headers.append(SEC_WEBSOCKET_PROTOCOL, protocol);
        assert!(!valid(upgrade, &headers, &key));
        headers.remove(SEC_WEBSOCKET_PROTOCOL);
        headers.insert(
            SEC_WEBSOCKET_EXTENSIONS,
            HeaderValue::from_static("deflate"),
        );
        assert!(!valid(upgrade, &headers, &key));
        headers.remove(SEC_WEBSOCKET_EXTENSIONS);
        headers.append(SEC_WEBSOCKET_ACCEPT, HeaderValue::from_static("second"));
        assert!(!valid(upgrade, &headers, &key));
    }
}
