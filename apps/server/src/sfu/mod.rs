//! The optional media server (SFU): calls send their media once, and it forwards each frame,
//! unchanged, to the others in the call.

pub mod config;
mod forward;
mod peer;
mod room;
pub mod signal;
#[cfg(test)]
mod tests;
mod video;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::http::StatusCode;
use rchat_settings::items as st;
use tokio::net::UdpSocket;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::api::ApiError;
use crate::api::error::Cap;
pub use config::SfuConfig;
pub(crate) use signal::Admitted;
pub use signal::SfuTarget;
pub(crate) use video::Layers;

/// A participant's id in the media server, unique in the process.
pub type Sid = u64;

/// Refusals of the media server.
pub const FULL: &str = "The media server is full";
pub const CALL_FULL: &str = "This call is full";
pub const TOO_MANY: &str = "Too many calls at once";
pub const BAD_OFFER: &str = "The call could not start";

/// Why the media server refused a participant or a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    NotFound,
    CallFull,
    Full,
    TooMany,
    BadOffer,
}

impl Refusal {
    pub(crate) fn error(self) -> ApiError {
        match self {
            Refusal::NotFound => crate::api::access::not_found(),
            Refusal::CallFull => ApiError::capacity(
                StatusCode::SERVICE_UNAVAILABLE,
                CALL_FULL,
                &st::SFU_MAX_PARTICIPANTS,
                None,
            ),
            Refusal::Full => ApiError::capacity(
                StatusCode::SERVICE_UNAVAILABLE,
                FULL,
                &st::SFU_MAX_STREAMS,
                None,
            ),
            Refusal::TooMany => {
                ApiError::limit(StatusCode::TOO_MANY_REQUESTS, TOO_MANY, Cap::SfuCalls)
            }
            Refusal::BadOffer => ApiError::invalid(BAD_OFFER, "sdp"),
        }
    }
}

/// What the media server tells one participant.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Signal {
    Offer(String),
    Answer(String),
    Peer { sid: Sid, user: Option<String> },
    Gone { sid: Sid },
    Error(Refusal),
    Left,
}

/// What it counted since it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub forwarded: u64,
    pub video_forwarded: u64,
    pub layer_switches: u64,
    pub keyframe_requests: u64,
    pub dropped: u64,
    /// Video frames of participants their call's rules don't let publish it.
    pub withheld: u64,
    pub quiet: u64,
    pub refused_streams: u64,
    pub send_errors: u64,
}

type Joined = Result<(Sid, String), Refusal>;

enum Cmd {
    Join {
        admitted: Admitted,
        offer: String,
        out: mpsc::Sender<Signal>,
        reply: oneshot::Sender<Joined>,
    },
    Answer {
        sid: Sid,
        sdp: String,
    },
    Offer {
        sid: Sid,
        sdp: String,
    },
    Leave {
        sid: Sid,
    },
    Layers {
        sid: Sid,
        layers: Layers,
    },
    Readmit {
        sid: Sid,
        admitted: Admitted,
    },
    #[cfg(test)]
    Estimate {
        sid: Sid,
        bps: u64,
    },
    Counters {
        reply: oneshot::Sender<Counters>,
    },
}

/// The running media server: one UDP socket and the task that owns every call.
pub struct Sfu {
    tx: mpsc::Sender<Cmd>,
    /// The address the socket is bound to.
    pub local: SocketAddr,
    /// The address clients reach it on.
    pub public: SocketAddr,
    /// Most participants in one call (`SFU_MAX_PARTICIPANTS`).
    pub max_participants: usize,
    task: AbortHandle,
}

/// The media socket's buffers ask the system for this much, so a busy moment of the media task
/// doesn't drop datagrams. The system may give less.
const SOCKET_BUFFER: usize = 4 << 20;

/// Datagrams the media task takes in one turn before it polls the participants they touched, so
/// a participant that many of them reach is polled once or twice for all of them.
const BATCH: usize = 64;

/// Signals a participant's socket may hold before the participant is dropped, beside those a
/// whole call coming or going brings at once.
pub(crate) const SIGNALS: usize = 64;

impl Sfu {
    /// Binds its port and starts.
    pub async fn start(config: &SfuConfig) -> anyhow::Result<Sfu> {
        let socket = UdpSocket::bind(config.bind)
            .await
            .map_err(|e| anyhow::anyhow!("SFU_PORT {}: {e}", config.bind.port()))?;
        let buffers = socket2::SockRef::from(&socket);
        let _ = buffers.set_recv_buffer_size(SOCKET_BUFFER);
        let _ = buffers.set_send_buffer_size(SOCKET_BUFFER);
        let local = socket.local_addr()?;
        let public = match config.public.port() {
            0 => SocketAddr::new(config.public.ip(), local.port()),
            _ => config.public,
        };
        let crypto = Arc::new(str0m::crypto::from_feature_flags());
        let cert = crypto
            .dtls_provider
            .generate_certificate()
            .ok_or_else(|| anyhow::anyhow!("the media server could not make its certificate"))?;
        let socket = Arc::new(socket);
        let core = room::Core::new(config.clone(), public, Arc::clone(&socket), crypto, cert);
        let (tx, rx) = mpsc::channel(1024);
        let task = tokio::spawn(run(core, socket, rx)).abort_handle();
        Ok(Sfu {
            tx,
            local,
            public,
            max_participants: config.max_participants,
            task,
        })
    }

    /// How many signals a participant's socket may hold before the participant is dropped: a
    /// newcomer hears of everyone in its call at once, and everyone of a call that empties.
    pub(crate) fn signal_room(&self) -> usize {
        SIGNALS + 2 * self.max_participants
    }

    /// Adds a participant from its SDP offer; the answer comes back with its id.
    pub(crate) async fn join(
        &self,
        admitted: Admitted,
        offer: String,
        out: mpsc::Sender<Signal>,
    ) -> Joined {
        let (reply, answer) = oneshot::channel();
        let cmd = Cmd::Join {
            admitted,
            offer,
            out,
            reply,
        };
        if self.tx.send(cmd).await.is_err() {
            return Err(Refusal::Full);
        }
        answer.await.unwrap_or(Err(Refusal::Full))
    }

    pub(crate) async fn answer(&self, sid: Sid, sdp: String) {
        let _ = self.tx.send(Cmd::Answer { sid, sdp }).await;
    }

    pub(crate) async fn offer(&self, sid: Sid, sdp: String) {
        let _ = self.tx.send(Cmd::Offer { sid, sdp }).await;
    }

    pub(crate) async fn leave(&self, sid: Sid) {
        let _ = self.tx.send(Cmd::Leave { sid }).await;
    }

    /// Sets which video, and how good, the participant wants.
    pub(crate) async fn layers(&self, sid: Sid, layers: Layers) {
        let _ = self.tx.send(Cmd::Layers { sid, layers }).await;
    }

    /// Takes the participant's admission as the access rules give it now.
    pub(crate) async fn readmit(&self, sid: Sid, admitted: Admitted) {
        let _ = self.tx.send(Cmd::Readmit { sid, admitted }).await;
    }

    /// Holds the bandwidth estimate toward the participant at `bps`.
    #[cfg(test)]
    pub(crate) async fn estimate(&self, sid: Sid, bps: u64) {
        let _ = self.tx.send(Cmd::Estimate { sid, bps }).await;
    }

    /// What it counted so far.
    pub async fn counters(&self) -> Counters {
        let (reply, counters) = oneshot::channel();
        let _ = self.tx.send(Cmd::Counters { reply }).await;
        counters.await.unwrap_or_default()
    }

    /// Stops it, ending every call through it.
    pub fn close(&self) {
        self.task.abort();
    }
}

impl Drop for Sfu {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn run(mut core: room::Core, socket: Arc<UdpSocket>, mut rx: mpsc::Receiver<Cmd>) {
    let mut buf = vec![0u8; 2048];
    loop {
        let now = tokio::time::Instant::now().into_std();
        if core.next_wake(now) <= now {
            core.timeouts(now);
        }
        core.settle(now);
        let wake = core.next_wake(now);
        tokio::select! {
            biased;
            cmd = rx.recv() => match cmd {
                Some(cmd) => command(&mut core, cmd),
                None => return,
            },
            got = socket.recv_from(&mut buf) => {
                if let Ok((n, from)) = got {
                    core.datagram(&buf[..n], from, tokio::time::Instant::now().into_std());
                }
                for _ in 1..BATCH {
                    let Ok((n, from)) = socket.try_recv_from(&mut buf) else {
                        break;
                    };
                    core.datagram(&buf[..n], from, tokio::time::Instant::now().into_std());
                }
            }
            () = tokio::time::sleep_until(tokio::time::Instant::from_std(wake)) => {
                core.timeouts(tokio::time::Instant::now().into_std());
            }
        }
    }
}

fn command(core: &mut room::Core, cmd: Cmd) {
    match cmd {
        Cmd::Join {
            admitted,
            offer,
            out,
            reply,
        } => {
            let _ = reply.send(core.join(
                admitted,
                &offer,
                out,
                tokio::time::Instant::now().into_std(),
            ));
        }
        Cmd::Answer { sid, sdp } => core.answered(sid, &sdp),
        Cmd::Offer { sid, sdp } => core.offered(sid, &sdp),
        Cmd::Leave { sid } => core.remove(sid, false),
        Cmd::Layers { sid, layers } => core.layers(sid, layers),
        Cmd::Readmit { sid, admitted } => core.readmit(sid, admitted),
        #[cfg(test)]
        Cmd::Estimate { sid, bps } => core.fix_estimate(sid, bps),
        Cmd::Counters { reply } => {
            let _ = reply.send(core.counters);
        }
    }
}
