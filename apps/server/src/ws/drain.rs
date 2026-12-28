//! A shutdown notice belongs to one socket on one copy. It must never enter the bus.
use axum::extract::ws::{Message, WebSocket};
use tokio::sync::watch;
use tokio::time::{Duration, Instant};

use super::Hub;
use super::protocol::close_frame;

pub(super) use rchat_wire::close::RESTART;

pub(super) enum Drain {
    Serving(watch::Receiver<Option<Instant>>),
    Notified(Instant),
}

impl Drain {
    pub(super) fn subscribe(hub: &Hub) -> Self {
        Self::Serving(hub.drain_deadline())
    }

    /// Sockets still waiting for authentication have no state to carry over.
    pub(super) async fn stopping(hub: &Hub) {
        let mut rx = hub.drain_deadline();
        let _ = rx.wait_for(Option::is_some).await;
    }

    /// The first poll after the signal sends the notice. Late subscribers to a draining
    /// copy see its existing deadline. No connection can reset or extend it.
    pub(super) async fn next(&mut self) -> Message {
        let until = match self {
            Self::Serving(rx) => {
                let until = rx
                    .wait_for(Option::is_some)
                    .await
                    .ok()
                    .and_then(|v| *v)
                    .unwrap_or_else(Instant::now);
                *self = Self::Notified(until);
                let remaining = until.saturating_duration_since(Instant::now()).as_millis() as u64;
                if remaining > 0 {
                    let after_ms = rand::random_range(0..remaining);
                    let notice = serde_json::json!({"type":"reconnect", "after_ms":after_ms});
                    return Message::Text(notice.to_string().into());
                }
                until
            }
            Self::Notified(until) => *until,
        };
        tokio::time::sleep_until(until).await;
        close_frame(RESTART)
    }
}

pub(super) async fn send(socket: &mut WebSocket, frame: Message) -> bool {
    let frame = super::protocol::outgoing(frame, super::protocol::protobuf(socket));
    let close = matches!(frame, Message::Close(_));
    let result = tokio::time::timeout(Duration::from_secs(1), socket.send(frame)).await;
    !close && matches!(result, Ok(Ok(())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_late_subscriber_keeps_the_original_deadline() {
        let hub = Hub::new();
        let _slot = hub.addr_slot("127.0.0.1".parse().unwrap()).unwrap();
        let mut early = Drain::subscribe(&hub);
        let start = Instant::now();
        hub.begin_drain(start + Duration::from_secs(20));
        assert!(hub.draining());
        assert!(hub.addr_slot("127.0.0.1".parse().unwrap()).is_err());
        let Message::Text(_) = early.next().await else {
            panic!()
        };
        tokio::time::advance(Duration::from_secs(12)).await;
        hub.begin_drain(start + Duration::from_secs(90));
        let mut late = Drain::subscribe(&hub);
        let Message::Text(text) = late.next().await else {
            panic!()
        };
        let notice: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(notice["type"], "reconnect");
        assert!(notice["after_ms"].as_u64().unwrap() < 8_000);
        for mut drain in [early, late, Drain::subscribe(&hub)] {
            let Message::Close(Some(close)) = drain.next().await else {
                panic!()
            };
            assert_eq!(close.code, 1012);
            assert_eq!(Instant::now() - start, Duration::from_secs(20));
        }
    }
}
