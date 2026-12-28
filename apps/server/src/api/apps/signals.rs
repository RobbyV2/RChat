//! Signals are never written to the hub log. Every API copy has a short
//! in-memory queue. Redis Pub/Sub carries only sealed, expiring frames.
//! Membership and receive rules are checked when the reader asks again.
use super::{Actor, App, AppSignal, rules};
use crate::{
    bus::{Bus, decode_payload, encode_payload},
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
const MAX_PAYLOAD: usize = MAX_FRAME - crate::crypt::OVERHEAD;

fn topic(prefix: &str) -> String {
    format!("{prefix}:apps:live:v1")
}

impl Frame {
    fn seal(&self, frames: &Frames, topic: &str, protobuf: bool) -> Option<Vec<u8>> {
        let data = encode_payload(self, protobuf, MAX_PAYLOAD).ok()?;
        if data.len() > MAX_PAYLOAD {
            return None;
        }
        // A copy whose data keys aren't ready must never publish a plain signal.
        frames.seal(Stream::Hub, topic, &data)
    }

    async fn open(frames: &Frames, topic: &str, data: &[u8]) -> Option<Self> {
        if data.len() > MAX_FRAME {
            return None;
        }
        let bytes = frames.open(Stream::Hub, topic, data).await.ok()?;
        decode_payload(&bytes, MAX_PAYLOAD).ok()
    }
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
        let Some(bytes) = frame.seal(bus.frames(), &topic, bus.protobuf()) else {
            return;
        };
        let _ = redis::cmd("PUBLISH")
            .arg(topic)
            .arg(bytes)
            .query_async::<i64>(&mut shared.conn())
            .await;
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
                        if message.get_channel_name() != channel {
                            continue;
                        }
                        if let Some(frame) = Frame::open(&frames, &channel, data).await {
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

    #[tokio::test]
    async fn signals_stay_sealed_topic_bound_and_bounded_in_both_formats() {
        let channel = topic("test");
        let mut event = frame(1);
        event.signal.values = json!({"nested": [null, true, i64::MAX]});
        assert!(event.seal(&Frames::plain(), &channel, true).is_none());
        for (state, temp) in crate::api::test_util::each_db_keyed("app_signal_frames").await {
            let frames = Frames::new(crate::db::ring(&state.db), state.db.clone());
            assert!(frames.decide(&[]).await.unwrap());
            for protobuf in [false, true] {
                let sealed = event.seal(&frames, &channel, protobuf).unwrap();
                assert!(sealed.len() <= MAX_FRAME);
                let bytes = frames.open(Stream::Hub, &channel, &sealed).await.unwrap();
                assert_eq!(rchat_fed::pb::api::check_wire(&bytes), protobuf);
                assert!(Frame::open(&frames, "elsewhere", &sealed).await.is_none());
                let back = Frame::open(&frames, &channel, &sealed).await.unwrap();
                assert_eq!(back.signal.values, event.signal.values);
            }
            let mut large = frame(2);
            // A list of small integers fits in JSON but exceeds the frame
            // limit as a Document. Keep serving it in the original format.
            large.signal.values = json!({"list": vec![0; 1200]});
            let sealed = large.seal(&frames, &channel, true).unwrap();
            let bytes = frames.open(Stream::Hub, &channel, &sealed).await.unwrap();
            assert_eq!(bytes, serde_json::to_vec(&large).unwrap());
            large.signal.values = json!({"text": "X".repeat(MAX_PAYLOAD)});
            assert!(large.seal(&frames, &channel, true).is_none());
            temp.done(state).await;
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
