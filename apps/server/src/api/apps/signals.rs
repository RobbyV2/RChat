//! Signals are never written to the hub log. Every API copy has a short
//! in-memory queue. Redis Pub/Sub carries only sealed, expiring frames.
//! Membership and receive rules are checked when the reader asks again.
use super::{Actor, App, AppSignal, rules};
use crate::{
    bus::Bus,
    clock::Clock,
    crypt::frames::{Frames, Stream},
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{task::AbortHandle, time::Instant};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    app: i64,
    revision: i64,
    signal: AppSignal,
    sent_ms: i64,
}

struct Event {
    frame: Frame,
    at: Instant,
}

#[derive(Default)]
pub(crate) struct Signals(Mutex<VecDeque<Event>>);

const TTL: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 4096;

fn topic(prefix: &str) -> String {
    format!("{prefix}:apps:live:v1")
}

impl Signals {
    // Reject a late delivery or duplicate before charging its sender a second time.
    fn accept(&self, frame: Frame, now_ms: i64) -> bool {
        let age = now_ms.saturating_sub(frame.sent_ms);
        if !(0..5_000).contains(&age) {
            return false;
        }
        let Ok(mut events) = self.0.lock() else {
            return false;
        };
        let now = Instant::now();
        let Some(at) = now.checked_sub(Duration::from_millis(age as u64)) else {
            return false;
        };
        events.retain(|e| now.duration_since(e.at) < TTL);
        if events.iter().any(|e| e.frame.signal.id == frame.signal.id)
            || events
                .iter()
                .filter(|e| {
                    e.frame.app == frame.app
                        && e.frame.signal.from == frame.signal.from
                        && now.duration_since(e.at) < Duration::from_secs(1)
                })
                .nth(9)
                .is_some()
        {
            return false;
        }
        if events.len() >= 1024 {
            events.pop_front();
        }
        events.push_back(Event { at, frame });
        true
    }

    pub(super) async fn send(
        &self,
        app: &App,
        signal: AppSignal,
        clock: &Clock,
        bus: Option<&Bus>,
    ) {
        let now = clock.unix_ms();
        let frame = Frame {
            app: app.id,
            revision: app.revision,
            signal,
            sent_ms: now,
        };
        if !self.accept(frame.clone(), now) {
            return;
        }
        let Some(bus) = bus else {
            return;
        };
        let shared = bus.shared();
        let topic = topic(shared.prefix());
        let Ok(data) = serde_json::to_vec(&frame) else {
            return;
        };
        // A copy whose data keys aren't ready must never publish a plain signal.
        let Some(bytes) = bus.frames().seal(Stream::Hub, &topic, &data) else {
            return;
        };
        if bytes.len() <= MAX_FRAME {
            let _ = redis::cmd("PUBLISH")
                .arg(topic)
                .arg(bytes)
                .query_async::<i64>(&mut shared.conn())
                .await;
        }
    }

    pub(crate) fn follow(
        self: &Arc<Self>,
        client: redis::Client,
        prefix: &str,
        frames: Arc<Frames>,
        clock: Clock,
    ) -> AbortHandle {
        let channel = topic(prefix);
        let signals = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                // PubSub drops the socket on disconnect or bus shutdown. A
                // resubscription never asks Redis to replay missed events.
                if let Ok(mut listener) = client.get_async_pubsub().await
                    && listener.subscribe(&channel).await.is_ok()
                {
                    let mut events = listener.on_message();
                    while let Some(message) = events.next().await {
                        let data = message.get_payload_bytes();
                        if data.len() > MAX_FRAME || message.get_channel_name() != channel {
                            continue;
                        }
                        let Ok(bytes) = frames.open(Stream::Hub, &channel, data).await else {
                            continue;
                        };
                        if let Ok(frame) = serde_json::from_slice::<Frame>(&bytes) {
                            signals.accept(frame, clock.unix_ms());
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        })
        .abort_handle()
    }

    pub(super) fn visible(&self, app: &App, actor: &Actor, after: Option<&str>) -> Vec<AppSignal> {
        let mut candidates: Vec<_> = {
            let Ok(events) = self.0.lock() else {
                return Vec::new();
            };
            let now = Instant::now();
            events
                .iter()
                .rev()
                .filter(|e| now.duration_since(e.at) < TTL)
                .filter(|e| e.frame.app == app.id && e.frame.revision == app.revision)
                .take_while(|e| Some(e.frame.signal.id.as_str()) != after)
                .take(100)
                .map(|e| e.frame.signal.clone())
                .collect()
        };
        candidates.reverse();
        candidates.retain(|e| rules::receives(&app.definition, &e.name, actor, &e.values));
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn frame(n: usize) -> Frame {
        Frame {
            app: 1,
            revision: 2,
            sent_ms: 1_000,
            signal: AppSignal {
                id: n.to_string(),
                name: "hello".into(),
                from: "alice".into(),
                values: json!({}),
            },
        }
    }

    #[test]
    fn delivery_deduplicates_the_senders_echo_and_bounds_the_rate() {
        let q = Signals::default();
        assert!(!q.accept(frame(0), 6_000));
        assert!(!q.accept(frame(0), 999));
        for n in 0..10 {
            assert!(q.accept(frame(n), 1_000));
            assert!(!q.accept(frame(n), 1_000));
        }
        assert!(!q.accept(frame(11), 1_000));
        let mut other = frame(12);
        other.signal.from = "bob".into();
        assert!(q.accept(other, 1_000));
    }
}
