//! One sealed Pub/Sub subscription per signaling process. Unlike durable hub
//! entries, missed negotiations cannot be replayed after a reconnect.
use super::wire::{Body, Packet};
use super::{Refusal, owner};
use crate::crypt::frames::Stream;
use crate::infrastructure::placement::voice;
use crate::state::AppState;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{MissedTickBehavior, timeout};

const MAX_ROUTES: usize = 16_384;
const MAX_PACKET: usize = 2 * crate::sfu::signal::FRAME_CEILING + 4096;
const WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Hash, Eq, PartialEq)]
struct Route {
    other: u32,
    seat: String,
    replies: bool,
}

struct Slot {
    next: u64,
    tx: Option<mpsc::Sender<Body>>,
}

type Slots = Arc<Mutex<HashMap<Route, Slot>>>;

#[derive(Default)]
pub(crate) struct Routes {
    online: AtomicBool,
    slots: Slots,
}

impl Routes {
    pub(super) fn ready(&self) -> bool {
        self.online.load(Ordering::Acquire)
    }

    pub(super) fn reserve(
        &self,
        other: u32,
        seat: String,
        replies: bool,
        room: usize,
    ) -> Option<Pipe> {
        let key = Route {
            other,
            seat,
            replies,
        };
        let mut slots = self.slots.lock().ok()?;
        if !self.ready() || slots.len() >= MAX_ROUTES || slots.contains_key(&key) {
            return None;
        }
        let (tx, rx) = mpsc::channel(room);
        slots.insert(
            key.clone(),
            Slot {
                next: u64::from(!replies),
                tx: Some(tx),
            },
        );
        Some(Pipe {
            slots: self.slots.clone(),
            key,
            seq: 0,
            rx,
        })
    }

    fn deliver(&self, packet: Packet) {
        let key = Route {
            other: packet.from,
            seat: packet.seat,
            replies: matches!(packet.body, Body::Response(_)),
        };
        let Ok(mut slots) = self.slots.lock() else {
            return;
        };
        let Some(slot) = slots.get_mut(&key) else {
            return;
        };
        // A duplicate cannot advance the negotiation twice. A gap or a full
        // receiver queue ends only that session, never blocks the bus reader.
        if packet.seq < slot.next {
            return;
        }
        if packet.seq != slot.next
            || slot
                .tx
                .as_ref()
                .is_none_or(|tx| tx.try_send(packet.body).is_err())
        {
            slot.tx = None;
            return;
        }
        slot.next += 1;
    }

    fn disconnect(&self) {
        self.online.store(false, Ordering::Release);
        if let Ok(mut slots) = self.slots.lock() {
            for slot in slots.values_mut() {
                slot.tx = None;
            }
        }
    }
}

pub(super) struct Pipe {
    slots: Slots,
    key: Route,
    seq: u64,
    rx: mpsc::Receiver<Body>,
}

impl Drop for Pipe {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.slots.lock() {
            slots.remove(&self.key);
        }
    }
}

fn topic(prefix: &str, recipient: u32) -> String {
    format!("{prefix}:sfu:signal:v1:{recipient}")
}

impl Pipe {
    pub fn seat(&self) -> &str {
        &self.key.seat
    }

    pub async fn recv(&mut self) -> Option<Body> {
        if self.rx.is_closed() {
            return None;
        }
        self.rx.recv().await
    }

    pub async fn send(&mut self, state: &AppState, body: Body) -> Result<(), Refusal> {
        let bus = state.bus.as_ref().ok_or(Refusal::Full)?;
        let (conn, prefix) = bus.placement_connection();
        let channel = topic(prefix, self.key.other);
        let plain = serde_json::to_vec(&Packet {
            from: state.hub.instance(),
            seat: self.key.seat.clone(),
            seq: self.seq,
            at: state.clock.unix_ms(),
            body,
        })
        .map_err(|_| Refusal::BadOffer)?;
        if plain.len() > MAX_PACKET - crate::crypt::OVERHEAD {
            return Err(Refusal::BadOffer);
        }
        let sealed = bus
            .frames()
            .seal(Stream::Hub, &channel, &plain)
            .ok_or(Refusal::Full)?;
        let mut publish = redis::cmd("PUBLISH");
        publish.arg(channel).arg(sealed);
        let count = timeout(WAIT, publish.query_async::<i64>(&mut conn.clone())).await;
        if !matches!(count, Ok(Ok(1))) {
            return Err(Refusal::Full);
        }
        self.seq += 1;
        Ok(())
    }
}

pub(crate) fn follow(state: AppState, client: redis::Client) -> AbortHandle {
    tokio::spawn(async move {
        let Some(bus) = &state.bus else { return };
        let routes = &state.hub.placement().voice;
        let here = state.hub.instance();
        let channel = topic(bus.placement_connection().1, here);
        let mut workers = JoinSet::new();
        let mut announce = tokio::time::interval(Duration::from_secs(4));
        announce.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            if let Ok(mut listener) = client.get_async_pubsub().await
                && listener.subscribe(&channel).await.is_ok()
            {
                routes.online.store(true, Ordering::Release);
                let mut events = listener.on_message();
                loop {
                    let message = tokio::select! {
                        _ = announce.tick() => {
                            voice::advertise(&state).await;
                            continue;
                        }
                        _ = workers.join_next(), if !workers.is_empty() => continue,
                        event = events.next() => match event {
                            Some(event) => event,
                            None => break,
                        }
                    };
                    let bytes = message.get_payload_bytes();
                    if bytes.len() > MAX_PACKET || message.get_channel_name() != channel {
                        continue;
                    }
                    let Ok(plain) = bus.frames().open(Stream::Hub, &channel, bytes).await else {
                        continue;
                    };
                    let Ok(packet) = serde_json::from_slice::<Packet>(&plain) else {
                        continue;
                    };
                    if !packet.valid(here, state.clock.unix_ms()) {
                        continue;
                    }
                    if let Body::Open(open) = packet.body {
                        if state.sfu.is_some()
                            && bus.frames().sealed()
                            && let Some(pipe) = routes.reserve(packet.from, packet.seat, false, 16)
                        {
                            workers.spawn(owner::run(state.clone(), pipe, open));
                        }
                    } else {
                        routes.deliver(packet);
                    }
                }
                routes.disconnect();
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    })
    .abort_handle()
}

#[cfg(test)]
mod tests {
    use super::super::wire::{Control, Reply};
    use super::*;

    fn packet(from: u32, seat: &str, seq: u64, body: Body) -> Packet {
        Packet {
            from,
            seat: seat.into(),
            seq,
            at: 100,
            body,
        }
    }

    #[tokio::test]
    async fn the_exact_origin_seat_and_direction_own_a_bounded_ordered_inbox() {
        let routes = Routes::default();
        let seat = "3".repeat(32);
        assert!(routes.reserve(8, seat.clone(), true, 1).is_none());
        routes.online.store(true, Ordering::Release);
        let mut front = routes.reserve(8, seat.clone(), true, 1).unwrap();
        let mut worker = routes.reserve(8, seat.clone(), false, 1).unwrap();
        assert!(routes.reserve(8, seat.clone(), false, 1).is_none());
        let event = || Body::Response(Reply::Event("peer".into()));
        routes.deliver(packet(9, &seat, 0, event()));
        routes.deliver(packet(8, &"4".repeat(32), 0, event()));
        routes.deliver(packet(8, &seat, 1, Body::Command(Control::Leave)));
        assert!(front.rx.is_empty());
        assert!(matches!(
            worker.recv().await,
            Some(Body::Command(Control::Leave))
        ));
        routes.deliver(packet(8, &seat, 0, event()));
        routes.deliver(packet(8, &seat, 0, event()));
        assert!(matches!(
            front.recv().await,
            Some(Body::Response(Reply::Event(_)))
        ));
        routes.deliver(packet(8, &seat, 2, event()));
        assert!(front.recv().await.is_none(), "sequence gap closes the seat");
        routes.deliver(packet(8, &seat, 2, Body::Command(Control::Refresh)));
        routes.deliver(packet(8, &seat, 3, Body::Command(Control::Refresh)));
        assert!(
            worker.recv().await.is_none(),
            "overflow closes only the slow seat"
        );
        drop((front, worker));
        assert!(routes.slots.lock().unwrap().is_empty());
    }

    #[test]
    fn delayed_reflected_and_malformed_packets_are_refused() {
        let seat = "c".repeat(32);
        let message = packet(3, &seat, 1, Body::Command(Control::Refresh));
        assert!(message.valid(2, 105));
        assert!(!message.valid(3, 105));
        assert!(!message.valid(2, 10_100));
        assert!(!message.valid(2, -2_000));
        assert!(!packet(3, "wrong", 1, Body::Command(Control::Leave)).valid(2, 105));
        assert!(!packet(3, &seat, 0, Body::Command(Control::Leave)).valid(2, 105));
    }
}
