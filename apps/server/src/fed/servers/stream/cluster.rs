//! Only the copy holding a peer's lease advances either direction of its
//! stream. A different HTTP worker can hand off an authenticated request via
//! short-lived Redis entries. Neither requests nor replies use socket topics.
use super::*;
use crate::{
    bus::Bus,
    crypt::frames::{self, Stream},
};
use redis::aio::ConnectionManager;
use std::sync::Arc;
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{sleep, timeout},
};

const BUSY: StatusCode = StatusCode::SERVICE_UNAVAILABLE;
const WAIT: Duration = Duration::from_millis(4200);
const TTL: Duration = Duration::from_secs(12);

// The peer lease outlives the 60s socket expiry. An owner must independently
// maintain its short live key, so traffic cannot renew a crashed copy.
const CLAIM: &str = r#"
if redis.call('EXISTS', ARGV[1] .. ARGV[2]) == 0 then return false end
local owner = redis.call('GET', KEYS[1])
if not owner or redis.call('EXISTS', ARGV[1] .. owner) == 0 then owner=ARGV[2] end
redis.call('SET', KEYS[1], owner, 'EX', 90)
return owner
"#;
const SEND: &str = r#"
if redis.call('GET',KEYS[1]) ~= ARGV[1] or redis.call('LLEN',KEYS[2]) >= 32 then return 0 end
redis.call('SET',KEYS[3],ARGV[3],'PX',3500)
redis.call('RPUSH',KEYS[2],ARGV[2])
redis.call('EXPIRE',KEYS[2],5)
return 1
"#;
const RECEIVE: &str = r#"
if redis.call('EXPIRE',KEYS[1],ARGV[1]) == 0 then return {0} end
local job=redis.call('LPOP',KEYS[2])
if not job then return {1} end
local key=ARGV[2] .. job
local bytes=redis.call('GET',key)
redis.call('DEL',key)
if not bytes then return {1} end
return {2, job, bytes}
"#;

#[derive(Default)]
pub(super) struct Owner {
    start: tokio::sync::Mutex<()>,
    active: Mutex<Option<Arc<Worker>>>,
    // A copy forwarding this peer's calls can use the owner's last
    // authorized head count. Never use this hint as a membership grant.
    counts: Mutex<HashMap<String, (Instant, usize)>>,
}

struct Worker {
    id: String,
    stop: watch::Sender<bool>,
    touched: Mutex<Instant>,
}

fn nonce() -> Option<String> {
    rchat_crypto::random::array::<16>().ok().map(hex::encode)
}

fn redis_bus(bus: &Bus) -> (ConnectionManager, String) {
    let (conn, prefix) = bus.placement_connection();
    (conn.clone(), format!("{prefix}:fed:srvstream"))
}

impl Owner {
    pub(super) fn hint(&self, host: &str) -> usize {
        self.counts
            .lock()
            .unwrap()
            .get(host)
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(60))
            .map_or(0, |(_, n)| *n)
    }

    fn remember(&self, host: &str, count: usize) {
        let mut map = self.counts.lock().unwrap();
        if count == 0 {
            map.remove(host);
            return;
        }
        if map.len() >= 4096 {
            map.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(60));
        }
        if map.len() < 4096 || map.contains_key(host) {
            map.insert(host.to_owned(), (Instant::now(), count));
        }
    }

    fn live(&self) -> Option<Arc<Worker>> {
        self.active.lock().unwrap().clone()
    }

    async fn worker(&self, state: &AppState, bus: &Bus) -> Option<Arc<Worker>> {
        let _lock = self.start.lock().await;
        if let Some(worker) = self.live() {
            *worker.touched.lock().unwrap() = Instant::now();
            return Some(worker);
        }
        let (mut conn, base) = redis_bus(bus);
        let worker = Arc::new(Worker {
            id: nonce()?,
            stop: watch::channel(false).0,
            touched: Mutex::new(Instant::now()),
        });
        redis::cmd("SET")
            .arg(format!("{base}:live:{}", worker.id))
            .arg(1)
            .arg("EX")
            .arg(TTL.as_secs())
            .query_async::<()>(&mut conn)
            .await
            .ok()?;
        *self.active.lock().unwrap() = Some(worker.clone());
        tokio::spawn(serve(state.clone(), worker.clone()));
        Some(worker)
    }
}

/// Selected alongside live virtual sockets and retries to fence a lost owner.
pub(super) async fn lost(state: &AppState) {
    if state.bus.is_none() {
        return std::future::pending().await;
    }
    if let Some(worker) = state.remote_streams.owner.live() {
        let mut stop = worker.stop.subscribe();
        let _ = stop.wait_for(|lost| *lost).await;
    }
}

/// Fence retries which outlive an inactive host lease. A partition never
/// falls back to a second local sender.
pub(super) async fn owns(state: &AppState, peer: &Origin) -> bool {
    let Some(bus) = &state.bus else { return true };
    let Some(worker) = state.remote_streams.owner.live() else {
        return false;
    };
    let (mut conn, base) = redis_bus(bus);
    let mut command = redis::cmd("GET");
    command.arg(format!("{base}:peer:{}", peer.authority()));
    matches!(timeout(Duration::from_secs(1),command.query_async::<String>(&mut conn)).await,
        Ok(Ok(id)) if id==worker.id && !*worker.stop.borrow())
}

pub(super) async fn route(state: &AppState, peer: &Peer, work: Work) -> Response {
    let Some(bus) = &state.bus else {
        return work.apply(state, peer).await;
    };
    timeout(WAIT, route_shared(state, peer, bus, work))
        .await
        .ok()
        .flatten()
        .unwrap_or_else(|| BUSY.into_response())
}

async fn route_shared(state: &AppState, peer: &Peer, bus: &Bus, work: Work) -> Option<Response> {
    let worker = state.remote_streams.owner.worker(state, bus).await?;
    let (mut conn, base) = redis_bus(bus);
    let host = peer.0.authority();
    let lease = format!("{base}:peer:{host}");
    let owner = redis::cmd("EVAL")
        .arg(CLAIM)
        .arg(1)
        .arg(&lease)
        .arg(format!("{base}:live:"))
        .arg(&worker.id)
        .query_async::<String>(&mut conn)
        .await
        .ok()?;
    if owner == worker.id {
        state.remote_streams.owner.remember(host, 0);
        if *worker.stop.borrow() {
            return None;
        }
        return Some(work.apply(state, peer).await);
    }

    let job = format!("{}:{host}", nonce()?);
    let key = format!("{base}:in:{owner}:{job}");
    let plain = encode(work);
    let body = bus
        .frames()
        .seal(Stream::Jobs, &key, &plain)
        .unwrap_or(plain);
    let queued = redis::cmd("EVAL")
        .arg(SEND)
        .arg(3)
        .arg(&lease)
        .arg(format!("{base}:queue:{owner}"))
        .arg(&key)
        .arg(&owner)
        .arg(&job)
        .arg(body)
        .query_async::<i64>(&mut conn)
        .await
        .ok()?;
    if queued != 1 {
        return None;
    }
    let reply = format!("{base}:out:{owner}:{job}");
    let mut delay = 10;
    loop {
        sleep(Duration::from_millis(delay)).await;
        delay = (delay * 2).min(100);
        let (bytes, count): (Option<Vec<u8>>, Option<usize>) = redis::pipe()
            .cmd("LPOP")
            .arg(&reply)
            .cmd("GET")
            .arg(format!("{reply}:count"))
            .query_async(&mut conn)
            .await
            .ok()?;
        let Some(bytes) = bytes else {
            continue;
        };
        if let Some(count) = count {
            state
                .remote_streams
                .owner
                .remember(host, count.min(state.limits.fed_server_vconns_per_host));
        }
        let (status, body) = bytes.split_first_chunk::<2>()?;
        let status = StatusCode::from_u16(u16::from_be_bytes(*status)).ok()?;
        return Some(
            (
                status,
                [(header::CONTENT_TYPE, "application/proto")],
                body.to_vec(),
            )
                .into_response(),
        );
    }
}

fn encode(work: Work) -> Vec<u8> {
    let mut bytes = Vec::new();
    match work {
        Work::Realtime(req) => {
            bytes.push(0);
            req.encode(&mut bytes).expect("Vec grows");
        }
        Work::Push(req) => {
            bytes.push(1);
            req.encode(&mut bytes).expect("Vec grows");
        }
    }
    bytes
}

fn decode(raw: &[u8]) -> Option<Work> {
    match raw {
        [0, body @ ..] => Some(Work::Realtime(pb::decode_ranged(body, BODY).ok()?)),
        [1, body @ ..] => Some(Work::Push(pb::decode_ranged(body, max::BATCH).ok()?)),
        _ => None,
    }
}

async fn serve(state: AppState, worker: Arc<Worker>) {
    let Some(bus) = &state.bus else { return };
    let (mut conn, base) = redis_bus(bus);
    let live = format!("{base}:live:{}", worker.id);
    let queue = format!("{base}:queue:{}", worker.id);
    let jobs = format!("{base}:in:{}:", worker.id);
    let mut pending = JoinSet::new();
    let mut delay = 10;
    loop {
        while pending.try_join_next().is_some() {}
        if worker.touched.lock().unwrap().elapsed() >= Duration::from_secs(120) {
            break;
        }
        if pending.len() >= 32 {
            let _ = pending.join_next().await;
            continue;
        }
        let mut command = redis::cmd("EVAL");
        command
            .arg(RECEIVE)
            .arg(2)
            .arg(&live)
            .arg(&queue)
            .arg(TTL.as_secs())
            .arg(&jobs);
        let Ok(Ok(answer)) = timeout(
            Duration::from_secs(3),
            command.query_async::<Vec<redis::Value>>(&mut conn),
        )
        .await
        else {
            break;
        };
        match answer.as_slice() {
            [redis::Value::Int(1)] => {
                sleep(Duration::from_millis(delay)).await;
                delay = (delay * 2).min(150);
            }
            [
                redis::Value::Int(2),
                redis::Value::BulkString(job),
                redis::Value::BulkString(raw),
            ] => {
                delay = 10;
                *worker.touched.lock().unwrap() = Instant::now();
                let Ok(job) = String::from_utf8(job.clone()) else {
                    continue;
                };
                let raw = raw.clone();
                let state = state.clone();
                let worker = worker.clone();
                pending.spawn(async move {
                    let _ = timeout(
                        Duration::from_millis(3500),
                        respond(&state, &worker, &job, raw),
                    )
                    .await;
                });
            }
            _ => break,
        }
    }
    pending.abort_all();
    let owner = &state.remote_streams.owner;
    let _guard = owner.start.lock().await;
    worker.stop.send_replace(true);
    state.remote_streams.streams.lock().unwrap().clear();
    state.remote_streams.cursors.lock().unwrap().clear();
    owner.counts.lock().unwrap().clear();
    owner.active.lock().unwrap().take();
    // Key expiry also handles process death or an unavailable Redis.
    let _ = redis::cmd("DEL")
        .arg(live)
        .arg(queue)
        .query_async::<usize>(&mut conn)
        .await;
}

async fn respond(state: &AppState, worker: &Worker, job: &str, raw: Vec<u8>) -> Option<()> {
    let (_, host) = job.split_once(':')?;
    let peer = Peer(peers::origin(host)?);
    let bus = state.bus.as_ref()?;
    let (mut conn, base) = redis_bus(bus);
    let owner = redis::cmd("GET")
        .arg(format!("{base}:peer:{host}"))
        .query_async::<String>(&mut conn)
        .await
        .ok()?;
    if owner != worker.id {
        return None;
    }
    let plain = if frames::is_sealed(&raw) {
        bus.frames()
            .open(Stream::Jobs, &format!("{base}:in:{owner}:{job}"), &raw)
            .await
            .ok()?
    } else {
        raw
    };
    let work = decode(&plain)?;
    let method = match work {
        Work::Realtime(_) => REALTIME,
        Work::Push(_) => PUSH,
    };
    permitted(&state.db, &peer.0, method, Dir::In).await.ok()?;
    let reply = work.apply(state, &peer).await;
    let mut bytes = reply.status().as_u16().to_be_bytes().to_vec();
    bytes.extend_from_slice(
        &axum::body::to_bytes(reply.into_body(), max::FRAME)
            .await
            .ok()?,
    );
    let key = format!("{base}:out:{owner}:{job}");
    redis::pipe()
        .atomic()
        .cmd("SET")
        .arg(format!("{key}:count"))
        .arg(live_members(state, host))
        .arg("EX")
        .arg(5)
        .ignore()
        .cmd("RPUSH")
        .arg(&key)
        .arg(bytes)
        .ignore()
        .cmd("EXPIRE")
        .arg(&key)
        .arg(5)
        .ignore()
        .query_async::<()>(&mut conn)
        .await
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn forwarding_counts_expire_and_are_scoped_to_a_single_peer() {
        let owner = Owner::default();
        owner.remember("team.example", 7);
        assert_eq!(owner.hint("other.example"), 0);
        assert_eq!(owner.hint("team.example"), 7);
        tokio::time::advance(Duration::from_secs(60)).await;
        assert_eq!(owner.hint("team.example"), 0);
        owner.remember("team.example", 3);
        owner.remember("team.example", 0);
        assert_eq!(owner.hint("team.example"), 0);
    }

    fn push(seq: u64) -> Work {
        Work::Push(pb::PushRequest {
            stream: vec![2; 16],
            epoch: 1,
            resync: seq == 0,
            items: if seq == 0 {
                vec![]
            } else {
                vec![pb::Item {
                    seq,
                    to: vec![vec![9; 8]],
                    event: br#"{"type":"changed","channel_id":7}"#.to_vec(),
                }]
            },
        })
    }

    #[test]
    fn handoff_rechecks_ranges_and_keeps_the_service_distinct() {
        assert!(matches!(decode(&encode(push(4))),Some(Work::Push(msg)) if msg.items[0].seq==4));
        let frame = pb::Frame {
            username: "alice".into(),
            conn: vec![8; 8],
            msg: br#"{"channel":7,"msg":{"type":"subscribe"}}"#.to_vec(),
        };
        let wire = encode(Work::Realtime(pb::RealtimeRequest {
            frames: vec![frame],
        }));
        assert!(
            matches!(decode(&wire),Some(Work::Realtime(msg)) if msg.frames[0].username=="alice")
        );
        assert!(decode(&[9, 1]).is_none());
        assert!(decode(&encode(Work::Push(pb::PushRequest::default()))).is_none());
        assert!(
            decode(&encode(Work::Realtime(pb::RealtimeRequest {
                frames: vec![pb::Frame::default()]
            })))
            .is_none()
        );
    }

    #[tokio::test]
    #[ignore = "needs a Redis-protocol server at REDIS_URL"]
    async fn different_workers_share_a_cursor_and_request_reset_after_owner_loss() {
        use crate::{
            api::test_util::{done, temp_state},
            bus::{DEFAULT_HUB_MAXLEN, connect},
            config::Roles,
        };
        let Some(url) = crate::config::test_env("REDIS_URL") else {
            return;
        };
        let prefix = format!("rchat-stream-test-{}", nonce().unwrap());
        let (mut a, ap) = temp_state("stream_copy_a").await;
        let (mut b, bp) = temp_state("stream_copy_b").await;
        for state in [&mut a, &mut b] {
            let (hub, bus) = connect(
                &url,
                &prefix,
                DEFAULT_HUB_MAXLEN,
                Roles::ALL,
                Arc::new(frames::Frames::plain()),
            )
            .await
            .unwrap();
            state.hub = hub;
            state.bus = Some(bus);
        }
        let peer = Peer(peers::origin("holder.example").unwrap());
        let accept = async |state: &AppState, seq: u64| {
            let reply = route(state, &peer, push(seq)).await;
            assert_eq!(reply.status(), StatusCode::OK);
            pb::decode::<pb::PushResponse>(
                &axum::body::to_bytes(reply.into_body(), 1024).await.unwrap(),
                1024,
            )
            .unwrap()
        };
        assert!(!accept(&a, 0).await.unknown_epoch);
        assert_eq!(accept(&b, 1).await.acked, 1);
        assert_eq!(accept(&a, 2).await.acked, 2);
        assert!(b.remote_streams.cursors.lock().unwrap().is_empty());
        let (mut conn, base) = redis_bus(a.bus.as_ref().unwrap());
        let remove = async |state: &AppState| {
            let id = state.remote_streams.owner.live().unwrap().id.clone();
            let _: usize = redis::cmd("DEL")
                .arg(format!("{base}:live:{id}"))
                .query_async(&mut conn.clone())
                .await
                .unwrap();
            timeout(Duration::from_secs(3), lost(state)).await.unwrap();
        };
        remove(&a).await;
        assert!(accept(&b, 3).await.unknown_epoch);
        remove(&b).await;
        for state in [&a, &b] {
            state.bus.as_ref().unwrap().stop();
        }
        let _: usize = redis::cmd("DEL")
            .arg(format!("{base}:peer:holder.example"))
            .arg(format!("{prefix}:hub"))
            .arg(format!("{prefix}:hub:snapshot"))
            .query_async(&mut conn)
            .await
            .unwrap();
        done(a, ap).await;
        done(b, bp).await;
    }
}
