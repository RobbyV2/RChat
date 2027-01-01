//! One bounded sender per peer. Only the sender owns the epoch and advances
//! sequence numbers. Retries retransmit the same payload until acknowledged.
use super::*;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use tokio::sync::{Notify, Semaphore};

struct Queued {
    id: Conn,
    bytes: Vec<u8>,
    cost: usize,
    at: Instant,
    _memory: tokio::sync::OwnedSemaphorePermit,
}

#[derive(Default)]
struct Overflow {
    pending: AtomicBool,
    wake: Notify,
}

impl Overflow {
    fn signal(&self) {
        self.pending.store(true, Ordering::Release);
        self.wake.notify_one();
    }

    fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }

    fn take(&self) -> bool {
        self.pending.swap(false, Ordering::AcqRel)
    }

    async fn recv(&self, rx: &mut mpsc::Receiver<Queued>) -> Option<Queued> {
        while !self.pending() {
            tokio::select! {
                _ = self.wake.notified() => (),
                item = rx.recv() => return item,
            }
        }
        None
    }
}

#[derive(Clone)]
pub(super) struct Sender {
    // Mirror each connection's signed subscription, including when old and
    // new sockets share the same ordered stream during a rolling upgrade.
    format: Payload,
    send: mpsc::Sender<Queued>,
    overflow: Arc<Overflow>,
    memory: Arc<Semaphore>,
}

impl Sender {
    pub(super) fn put(&self, id: Conn, channel: i64, mut event: Value) {
        event["channel_id"] = channel.into();
        let Some((bytes, cost)) = codec::encode_event(self.format, &event, media::encode_event)
        else {
            self.overflow.signal();
            return;
        };
        let Ok(permit) = self.memory.clone().try_acquire_many_owned(cost as u32) else {
            self.overflow.signal();
            return;
        };
        if self
            .send
            .try_send(Queued {
                id,
                bytes,
                cost,
                at: Instant::now(),
                _memory: permit,
            })
            .is_err()
        {
            self.overflow.signal();
        }
    }

    pub(super) fn event(&self, id: Conn, channel: i64, event: &WsEvent) {
        if let Some(safe) = voice::for_relay(event)
            && let Ok(value) = serde_json::to_value(safe.as_ref())
        {
            self.put(id, channel, value);
        }
    }

    pub(super) fn resync(&self, id: Conn, channel: i64) {
        self.put(id, channel, json!({"type":"resync"}));
    }

    pub(super) fn presence(&self, id: Conn, channel: i64, server: &str, count: Option<usize>) {
        self.put(
            id,
            channel,
            json!({"type":"presence","server":server,"online_count":count}),
        );
    }

    pub(super) fn changed(&self, id: Conn, channel: i64, head: Option<i64>) {
        let mut event = json!({"type":"changed"});
        if let Some(head) = head {
            event["head"] = head.into();
        }
        self.put(id, channel, event);
    }
}

pub(super) fn sender(state: &AppState, peer: &Origin, format: Payload) -> Option<Sender> {
    let mut streams = state.remote_streams.streams.lock().unwrap();
    if let Some(sender) = streams.get(peer.authority()) {
        return Some(Sender {
            format,
            ..sender.clone()
        });
    }
    let id: StreamId = rchat_crypto::random::array().ok()?;
    let (send, rx) = mpsc::channel(state.limits.fed_server_stream_events.max(1));
    let tx = Sender {
        format,
        send,
        overflow: Arc::default(),
        memory: Arc::new(Semaphore::new(32 * 1024 * 1024)),
    };
    streams.insert(peer.authority().to_owned(), tx.clone());
    let (state, peer, overflow) = (state.clone(), peer.clone(), tx.overflow.clone());
    tokio::spawn(async move {
        tokio::select! {
            biased;
            _ = cluster::lost(&state) => (),
            _ = run(&state, &peer, id, overflow, rx) => (),
        }
    });
    Some(tx)
}

/// Several virtual sockets can see one event at different moments. Share
/// bytes across intervening events only if no recipient would see a reorder.
#[derive(Default)]
struct Groups {
    by_event: HashMap<Vec<u8>, usize>,
    last: HashMap<Conn, usize>,
}

impl Groups {
    fn add(&mut self, batch: &mut pb::PushRequest, id: Conn, bytes: &[u8], seq: &mut u64) {
        if let Some(&index) = self.by_event.get(bytes)
            && batch.items[index].to.len() < max::TO
            && self.last.get(&id).is_none_or(|previous| *previous < index)
        {
            batch.items[index].to.push(id.to_vec());
            self.last.insert(id, index);
            return;
        }
        *seq += 1;
        let index = batch.items.len();
        self.by_event.insert(bytes.to_vec(), index);
        self.last.insert(id, index);
        batch.items.push(pb::Item {
            seq: *seq,
            event: bytes.to_vec(),
            to: vec![id.to_vec()],
        });
    }
}

// A changed or resync hint remains useful after an outage. Signalling and
// typing belong to a live seat and must not be replayed from the retry queue.
fn expired(batch: &pb::PushRequest, age: Duration, max_age: Duration) -> bool {
    if batch.resync {
        return false;
    }
    if age >= max_age {
        return true;
    }
    age >= Duration::from_secs(3)
        && batch
            .items
            .iter()
            .any(|item| !codec::refresh_hint(&item.event))
}

// Smooth traffic within the negotiated window. outgoing::call still
// charges the shared budget alongside the other Servers operations.
fn spacing(local: u32, remote: Option<u32>) -> Duration {
    let rate = local.min(remote.unwrap_or(local)).max(1);
    Duration::from_nanos(60_000_000_000_u64.div_ceil(u64::from(rate)))
}

async fn run(
    state: &AppState,
    peer: &Origin,
    id: StreamId,
    overflow: Arc<Overflow>,
    mut rx: mpsc::Receiver<Queued>,
) {
    let max_age = Duration::from_secs(state.limits.fed_server_stream_secs.max(1));
    let mut batch = pb::PushRequest {
        stream: id.to_vec(),
        epoch: 1,
        items: Vec::new(),
        resync: true,
    };
    let mut seq = 0;
    let mut held = None;
    let mut oldest = Instant::now();
    let mut retry = 1;
    let mut next = Instant::now();
    let mut refresh = next;
    let mut gap = spacing(
        state
            .limits
            .fed_servers_calls(live_members(state, peer.authority())),
        None,
    );
    loop {
        let idle = !batch.resync && batch.items.is_empty();
        if idle && overflow.pending() {
            oldest = Instant::now();
        } else if idle {
            let first = match held.take() {
                Some(item) => item,
                None => match tokio::time::timeout(max_age, overflow.recv(&mut rx)).await {
                    Ok(Some(item)) => item,
                    _ => {
                        let mut streams = state.remote_streams.streams.lock().unwrap();
                        if rx.sender_strong_count() <= 1 && rx.is_empty() && !overflow.pending() {
                            streams.remove(peer.authority());
                            break;
                        }
                        continue;
                    }
                },
            };
            oldest = first.at;
            let mut groups = Groups::default();
            groups.add(&mut batch, first.id, &first.bytes, &mut seq);
            let deadline = oldest + Duration::from_millis(25);
            let mut bytes = first.cost;
            let mut recipients = 1;
            while batch.items.len() < max::ITEMS && recipients < max::TO {
                let Ok(Some(next)) = tokio::time::timeout_at(deadline, rx.recv()).await else {
                    break;
                };
                if batch.encoded_len() + next.bytes.len() + 64 > max::BATCH
                    || bytes + next.cost > 8 * max::BATCH
                {
                    held = Some(next);
                    break;
                }
                bytes += next.cost;
                recipients += 1;
                groups.add(&mut batch, next.id, &next.bytes, &mut seq);
            }
        }
        while Instant::now() < next {
            tokio::time::sleep_until(next.min(Instant::now() + max_age)).await;
            if rx.sender_strong_count() <= 1 && oldest.elapsed() >= max_age {
                let mut streams = state.remote_streams.streams.lock().unwrap();
                if rx.sender_strong_count() <= 1 {
                    streams.remove(peer.authority());
                    return;
                }
            }
        }
        if Instant::now() >= refresh {
            let budget = peers::read(&state.db, peer.authority())
                .await
                .ok()
                .flatten()
                .and_then(|row| {
                    row.health
                        .budgets
                        .get(&rchat_fed::levels::Service::Servers)
                        .copied()
                });
            gap = spacing(
                state
                    .limits
                    .fed_servers_calls(live_members(state, peer.authority())),
                budget,
            );
            refresh = Instant::now() + Duration::from_secs(15);
        }
        if overflow.take() || expired(&batch, oldest.elapsed(), max_age) {
            held = None;
            while rx.try_recv().is_ok() {}
            batch.resync = true;
            batch.epoch += 1;
            seq = 0;
            batch.items.clear();
        }
        let mut reply = None;
        if permitted(&state.db, peer, PUSH, Dir::Out).await.is_ok()
            && cluster::owns(state, peer).await
        {
            next = Instant::now() + gap;
            match member::send(state, peer, PUSH, batch.encode_to_vec()).await {
                Ok(body) => reply = pb::decode::<pb::PushResponse>(&body, max::FRAME).ok(),
                Err(err) => {
                    if let Some(wait) = err.reason().and_then(|reason| reason.retry_after) {
                        next = next.max(Instant::now() + Duration::from_secs(wait.min(86_400)));
                    }
                }
            }
        }
        if let Some(response) = &reply
            && !response.unknown_epoch
            && response.acked == seq
        {
            batch.items.clear();
            batch.resync = false;
            retry = 1;
            continue;
        }
        if let Some(response) = &reply
            && response.unknown_epoch
            && !batch.resync
        {
            seq = 0;
            batch.items.clear();
            batch.resync = true;
            batch.epoch += 1;
            continue;
        }
        if rx.sender_strong_count() <= 1 && oldest.elapsed() >= max_age {
            let mut streams = state.remote_streams.streams.lock().unwrap();
            if rx.sender_strong_count() <= 1 {
                streams.remove(peer.authority());
                break;
            }
        }
        tokio::time::sleep(Duration::from_secs(retry)).await;
        retry = (retry * 2).min(30);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_dropped_frame_wakes_an_idle_stream_without_another_event() {
        let (send, mut rx) = mpsc::channel(1);
        let tx = Sender {
            format: Payload::Protobuf,
            send,
            overflow: Arc::default(),
            memory: Arc::new(Semaphore::new(1024)),
        };
        let overflow = tx.overflow.clone();
        let idle = async {
            let item = overflow.recv(&mut rx).await;
            assert!(item.is_none());
            assert!(overflow.take());
        };
        let drop_frame = async {
            tx.presence([1; 8], 7, &"x".repeat(max::FRAME), Some(1));
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            tokio::join!(biased; idle, drop_frame);
        })
        .await
        .unwrap();
        assert!(rx.is_empty());
        tx.changed([1; 8], 7, Some(10));
        assert!(overflow.recv(&mut rx).await.is_some());
    }

    #[test]
    fn share_bytes_across_sockets_but_preserve_each_sockets_order() {
        let mut groups = Groups::default();
        let mut batch = pb::PushRequest::default();
        let mut seq = 0;
        let (alice, bob, other) = ([1; 8], [2; 8], [3; 8]);
        groups.add(&mut batch, alice, b"first", &mut seq);
        groups.add(&mut batch, other, b"second", &mut seq);
        groups.add(&mut batch, bob, b"first", &mut seq);
        groups.add(&mut batch, alice, b"second", &mut seq);
        groups.add(&mut batch, alice, b"first", &mut seq);
        groups.add(&mut batch, other, b"first", &mut seq);
        assert_eq!(seq, 3);
        assert_eq!(batch.items[0].to, vec![alice.to_vec(), bob.to_vec()]);
        assert_eq!(batch.items[1].to, vec![other.to_vec(), alice.to_vec()]);
        assert_eq!(batch.items[2].to, vec![alice.to_vec(), other.to_vec()]);
    }

    #[test]
    fn smoothing_uses_the_tighter_budget_without_rounding_the_gap_down() {
        assert_eq!(spacing(1200, None), Duration::from_millis(50));
        assert_eq!(spacing(1200, Some(60)), Duration::from_secs(1));
        assert_eq!(spacing(30, Some(1200)), Duration::from_secs(2));
        assert_eq!(spacing(1200, Some(0)), Duration::from_secs(60));
        assert!(spacing(7, Some(7)) * 7 >= Duration::from_secs(60));
    }

    #[test]
    fn retries_never_replay_expired_transient_frames() {
        let mut batch = pb::PushRequest::default();
        let max_age = Duration::from_secs(12);
        let tick = Duration::from_secs(4);
        batch.items.push(pb::Item {
            seq: 1,
            to: vec![vec![0; 8]],
            event: br#"{"type":"changed","channel_id":4}"#.to_vec(),
        });
        assert!(!expired(&batch, tick, max_age));
        assert!(expired(&batch, max_age, max_age));
        batch.items[0].event = br#"{"type":"rtc_signal","channel_id":4}"#.to_vec();
        assert!(!expired(&batch, Duration::from_millis(25), max_age));
        assert!(expired(&batch, tick, max_age));
    }
}
