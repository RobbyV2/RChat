use super::*;
use rchat_turn_stream::{Frame, OUTBOUND_QUEUE_MAX, SESSION_BUFFER_MAX, padded};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use turn::allocation::five_tuple::FiveTuple;

pub(super) struct Packet {
    pub bytes: Vec<u8>,
    _space: OwnedSemaphorePermit,
}

#[derive(Clone)]
pub(super) struct Output {
    tx: mpsc::Sender<Packet>,
    space: Arc<Semaphore>,
    pub closed: Arc<tokio::sync::Notify>,
}

impl Output {
    pub fn new() -> (Self, mpsc::Receiver<Packet>) {
        let (tx, rx) = mpsc::channel(1024);
        (
            Self {
                tx,
                space: Arc::new(Semaphore::new(OUTBOUND_QUEUE_MAX)),
                closed: Arc::default(),
            },
            rx,
        )
    }

    pub fn send(&self, bytes: Vec<u8>) -> bool {
        let Ok(space) = self
            .space
            .clone()
            .try_acquire_many_owned(bytes.len() as u32)
        else {
            return false;
        };
        self.tx
            .try_send(Packet {
                bytes,
                _space: space,
            })
            .is_ok()
    }
}

struct Pipe {
    shared: Arc<Shared>,
    tuple: FiveTuple,
    source: IpAddr,
    id: Option<u16>,
    output: Output,
    closed: AtomicBool,
}

#[async_trait]
impl Conn for Pipe {
    async fn connect(&self, _: SocketAddr) -> webrtc_util::Result<()> {
        Err(util_err("connection already open"))
    }
    async fn recv(&self, _: &mut [u8]) -> webrtc_util::Result<usize> {
        Err(util_err("packets arrive through the relay"))
    }
    async fn recv_from(&self, _: &mut [u8]) -> webrtc_util::Result<(usize, SocketAddr)> {
        Err(util_err("packets arrive through the relay"))
    }
    async fn send(&self, buf: &[u8]) -> webrtc_util::Result<usize> {
        self.send_to(buf, self.tuple.src_addr).await
    }
    async fn send_to(&self, buf: &[u8], target: SocketAddr) -> webrtc_util::Result<usize> {
        if self.closed.load(Ordering::Acquire) || target != self.tuple.src_addr {
            return Err(webrtc_util::Error::ErrClosedListener);
        }
        let bytes = match self.id {
            Some(id) => {
                // ChannelData from the TURN library includes stream padding.
                let Some((packet, used)) = rchat_turn_stream::next_packet(buf)
                    .map_err(|_| util_err("invalid TURN packet"))?
                else {
                    return Err(util_err("incomplete TURN packet"));
                };
                if used != buf.len() {
                    return Err(util_err("trailing TURN bytes"));
                }
                Frame::Data(id, packet).encode()
            }
            None => padded(buf),
        };
        if self.output.send(bytes) {
            self.shared.granted(buf, target);
            self.shared.issued(buf, target);
        }
        Ok(buf.len())
    }
    fn local_addr(&self) -> webrtc_util::Result<SocketAddr> {
        Ok(self.tuple.dst_addr)
    }
    fn remote_addr(&self) -> Option<SocketAddr> {
        Some(self.tuple.src_addr)
    }
    async fn close(&self) -> webrtc_util::Result<()> {
        if !self.closed.swap(true, Ordering::AcqRel) {
            self.output.closed.notify_one();
        }
        Ok(())
    }
    fn as_any(&self) -> &(dyn std::any::Any + Send + Sync) {
        self
    }
}

pub(in crate::relay) struct Input {
    pipe: Arc<Pipe>,
    bytes: Vec<u8>,
    done: oneshot::Sender<Option<String>>,
}

impl Input {
    pub(in crate::relay) async fn handle(
        self,
        manager: &Arc<Manager>,
        auth: &Arc<dyn AuthHandler + Send + Sync>,
    ) {
        let Self { pipe, bytes, done } = self;
        let addr = pipe.tuple.src_addr;
        if pipe.closed.load(Ordering::Acquire) {
            return;
        }
        match pipe.shared.inspect(&bytes, addr, pipe.source) {
            Ok(()) => dispatch(manager, auth, &pipe.shared, pipe.clone(), addr, bytes).await,
            Err(Some(raw)) => {
                let _ = pipe.send(&raw).await;
            }
            Err(None) => {}
        }
        let holder = pipe.shared.holders.lock().ok().and_then(|h| {
            h.get(&addr)
                .filter(|entry| entry.perms.strong_count() > 0)
                .map(|entry| entry.user.clone())
        });
        // The reader may have gone away during Allocate.
        if done.send(holder).is_err() || pipe.closed.load(Ordering::Acquire) {
            manager.delete_allocation(&pipe.tuple).await;
        }
    }
}

pub(super) struct Session {
    pipe: Arc<Pipe>,
    relay: Arc<Relay>,
    pub deadline: Option<Instant>,
    allocated: bool,
    started: bool,
}

impl Session {
    pub fn new(relay: &Arc<Relay>, output: &Output, source: IpAddr, id: Option<u16>) -> Self {
        // The TURN manager keys allocations on the entire tuple. A zero destination
        // port separates stream connections from the actual UDP listener.
        static SEQUENCE: AtomicU64 = AtomicU64::new(1);
        let serial = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let address = Ipv6Addr::from((0xfd_u128 << 120) | u128::from(serial));
        let tuple = FiveTuple {
            src_addr: SocketAddr::new(address.into(), 1),
            dst_addr: SocketAddr::new(relay.addr.ip(), 0),
            ..Default::default()
        };
        Self {
            pipe: Arc::new(Pipe {
                shared: relay.shared.clone(),
                tuple,
                source,
                id,
                output: output.clone(),
                closed: AtomicBool::new(false),
            }),
            relay: relay.clone(),
            deadline: Some(Instant::now() + EMPTY_SOCKET),
            allocated: false,
            started: false,
        }
    }

    pub async fn packet(&mut self, bytes: &[u8]) -> Result<Option<String>, ()> {
        if bytes.len() > SESSION_BUFFER_MAX {
            return Err(());
        }
        if !self.started {
            self.started = true;
            self.deadline = Some(Instant::now() + ALLOCATE_DEADLINE);
        }
        let (done, wait) = oneshot::channel();
        self.relay
            .streams
            .input
            .send(Input {
                pipe: self.pipe.clone(),
                bytes: bytes.to_vec(),
                done,
            })
            .await
            .map_err(|_| ())?;
        let holder = wait.await.map_err(|_| ())?;
        if holder.is_some() {
            self.allocated = true;
            self.deadline = None;
        } else if self.allocated {
            return Err(());
        }
        Ok(holder)
    }

    pub fn closed(&self) -> bool {
        self.pipe.closed.load(Ordering::Acquire)
    }

    pub fn pipe_addr(&self) -> SocketAddr {
        self.pipe.tuple.src_addr
    }

    pub async fn finish(self) {
        self.pipe.closed.store(true, Ordering::Release);
        self.relay.manager.delete_allocation(&self.pipe.tuple).await;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.pipe.closed.swap(true, Ordering::AcqRel)
            && self.pipe.shared.holds(self.pipe.tuple.src_addr)
        {
            let manager = self.relay.manager.clone();
            let tuple = self.pipe.tuple;
            tokio::spawn(async move {
                manager.delete_allocation(&tuple).await;
            });
        }
    }
}
