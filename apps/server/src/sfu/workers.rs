use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock, Weak};

use str0m::ice::StunMessage;
use tokio::net::UdpSocket;
use tokio::sync::{Semaphore, mpsc};

use super::forward::Budget;
use super::{Refusal, SfuTarget, Sid};

/// A new call starts on a worker with the fewest calls. Its participants keep it there
/// through joins, reconnections, and the last leave.
#[derive(Default)]
pub(super) struct Placement(Mutex<HashMap<SfuTarget, Weak<usize>>>);

impl Placement {
    pub fn assign(&self, target: &SfuTarget, count: usize) -> Arc<usize> {
        let mut rooms = self.0.lock().expect("media workers");
        if let Some(worker) = rooms.get(target).and_then(Weak::upgrade) {
            return worker;
        }
        let mut loads = vec![0; count];
        rooms.retain(|_, worker| {
            if let Some(worker) = worker.upgrade() {
                loads[*worker] += 1;
                true
            } else {
                false
            }
        });
        let worker = Arc::new((0..count).min_by_key(|i| loads[*i]).unwrap_or(0));
        rooms.insert(target.clone(), Arc::downgrade(&worker));
        worker
    }
}

#[derive(Clone, Copy)]
pub(super) struct Worker {
    pub index: usize,
    pub count: usize,
}

pub(super) struct Shared {
    pub streams: Arc<Semaphore>,
    pub routes: RwLock<Routes>,
    accounts: Mutex<HashMap<String, Weak<Mutex<Budget>>>>,
    per_sec: f64,
}

impl Shared {
    pub fn new(streams: usize, per_sec: f64) -> Self {
        Self {
            streams: Arc::new(Semaphore::new(streams)),
            routes: RwLock::default(),
            accounts: Mutex::default(),
            per_sec,
        }
    }

    /// Each live session holds one reference to its account's bandwidth bucket.
    pub fn account(&self, user: &str) -> Result<Arc<Mutex<Budget>>, Refusal> {
        let mut accounts = self.accounts.lock().expect("media accounts");
        let entry = accounts.entry(user.to_owned()).or_default();
        if entry.strong_count() >= super::room::USER_SESSIONS {
            return Err(Refusal::TooMany);
        }
        if let Some(bucket) = entry.upgrade() {
            return Ok(bucket);
        }
        let bucket = Arc::new(Mutex::new(Budget::new(self.per_sec)));
        *entry = Arc::downgrade(&bucket);
        Ok(bucket)
    }

    pub fn left(&self, user: &str) {
        let mut accounts = self.accounts.lock().expect("media accounts");
        if accounts.get(user).is_some_and(|b| b.strong_count() == 0) {
            accounts.remove(user);
        }
    }
}

#[derive(Default)]
pub(super) struct Routes {
    ice: HashMap<String, Sid>,
    names: HashMap<Sid, String>,
    sources: HashMap<SocketAddr, Sid>,
    /// Most recently authenticated candidate addresses of each participant.
    candidates: HashMap<Sid, VecDeque<SocketAddr>>,
}

impl Routes {
    pub fn credentials(&mut self, sid: Sid, name: String) {
        if self.names.get(&sid) == Some(&name) {
            return;
        }
        if let Some(old) = self.names.insert(sid, name.clone()) {
            self.ice.remove(&old);
        }
        self.ice.insert(name, sid);
    }

    pub fn authenticated(&mut self, sid: Sid, addr: SocketAddr) {
        let recent = self.candidates.entry(sid).or_default();
        recent.retain(|a| *a != addr);
        recent.push_back(addr);
        if recent.len() > 8
            && let Some(old) = recent.pop_front()
            && self.sources.get(&old) == Some(&sid)
        {
            self.sources.remove(&old);
        }
        self.sources.insert(addr, sid);
    }

    pub fn remove(&mut self, sid: Sid) {
        if let Some(name) = self.names.remove(&sid) {
            self.ice.remove(&name);
        }
        if let Some(addrs) = self.candidates.remove(&sid) {
            for addr in addrs {
                if self.sources.get(&addr) == Some(&sid) {
                    self.sources.remove(&addr);
                }
            }
        }
    }

    fn receiver(&self, from: SocketAddr, data: &[u8]) -> Option<Sid> {
        // A binding request can introduce a new address, or reuse one from a previous call.
        if data.starts_with(&[0, 1]) {
            let stun = StunMessage::parse(data).ok()?;
            return self.ice.get(stun.split_username()?.0).copied();
        }
        self.sources.get(&from).copied()
    }
}

pub(super) struct Packet {
    sid: Sid,
    from: SocketAddr,
    data: Box<[u8]>,
}

/// The first worker reads the public port itself. A single call needs neither a
/// copy nor a task wake per packet. Other workers only queue packets for their own calls.
pub(super) enum Inlet {
    Port {
        socket: Arc<UdpSocket>,
        shared: Arc<Shared>,
        others: Vec<mpsc::Sender<Packet>>,
    },
    Routed(mpsc::Receiver<Packet>),
}

impl Inlet {
    pub async fn receive(&mut self, core: &mut super::room::Core) -> bool {
        match self {
            Self::Port {
                socket,
                shared,
                others,
            } => {
                if socket.readable().await.is_err() {
                    return false;
                }
                let mut buf = [0u8; 2048];
                let routes = shared.routes.read().expect("media routes");
                for _ in 0..super::BATCH {
                    let Ok((n, from)) = socket.try_recv_from(&mut buf) else {
                        break;
                    };
                    let data = &buf[..n];
                    let Some(sid) = routes.receiver(from, data) else {
                        continue;
                    };
                    let worker = (sid % (others.len() + 1) as Sid) as usize;
                    if worker == 0 {
                        core.datagram(sid, from, data);
                    } else if let Ok(slot) = others[worker - 1].try_reserve() {
                        slot.send(Packet {
                            sid,
                            from,
                            data: data.into(),
                        });
                    }
                }
            }
            Self::Routed(packets) => {
                let Some(packet) = packets.recv().await else {
                    return false;
                };
                core.datagram(packet.sid, packet.from, &packet.data);
                for _ in 1..super::BATCH {
                    let Ok(packet) = packets.try_recv() else {
                        break;
                    };
                    core.datagram(packet.sid, packet.from, &packet.data);
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_keeps_a_call_together_and_reuses_the_least_busy_worker() {
        let calls = Placement::default();
        let target = |channel_id| SfuTarget::Voice { channel_id };
        let first = calls.assign(&target(1), 2);
        let next = calls.assign(&target(2), 2);
        assert_ne!(*first, *next);
        let same = calls.assign(&target(1), 2);
        assert!(Arc::ptr_eq(&first, &same));
        drop(first);
        let third = calls.assign(&target(3), 2);
        assert_eq!(*third, *same);
        let fourth = calls.assign(&target(4), 2);
        assert_eq!(*fourth, *next);
        drop(next);
        assert_eq!(*calls.assign(&target(5), 2), *fourth);
    }

    #[test]
    fn binding_requests_route_by_ice_name_and_media_only_by_authenticated_address() {
        let mut routes = Routes::default();
        let addr = |port| SocketAddr::from(([127, 0, 0, 1], port));
        let mut bytes = [0u8; 512];
        let n = StunMessage::binding_request(
            "our-name:their-name",
            str0m::ice::TransId::new(),
            true,
            1,
            2,
            true,
        )
        .to_bytes(Some(b"test"), &mut bytes, |_, _| [0; 20])
        .expect("binding request");
        let request = &bytes[..n];
        assert_eq!(routes.receiver(addr(1), request), None);
        routes.credentials(1, "our-name".into());
        assert_eq!(routes.receiver(addr(1), request), Some(1));
        let media = &[128, 42];
        assert_eq!(routes.receiver(addr(1), media), None);
        for i in 1..=9 {
            routes.authenticated(1, addr(i));
        }
        assert_eq!(routes.receiver(addr(1), media), None);
        assert_eq!(routes.receiver(addr(2), media), Some(1));
        routes.authenticated(2, addr(2));
        assert_eq!(routes.receiver(addr(2), request), Some(1));
        routes.credentials(1, "rotated".into());
        assert_eq!(routes.receiver(addr(2), request), None);
        routes.remove(1);
        assert_eq!(routes.receiver(addr(2), media), Some(2));
        assert_eq!(routes.receiver(addr(9), media), None);
    }
}
