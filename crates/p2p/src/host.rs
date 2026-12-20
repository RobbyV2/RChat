//! What the core asks of whatever runs it.

use std::future::Future;

use crate::proto::parse::Strike;
pub use crate::proto::rng::Rng;

/// A failure on this side: storage, a link, a key that is not here. Never a peer's fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local(pub String);

impl Local {
    pub fn new(why: impl Into<String>) -> Local {
        Local(why.into())
    }
}

impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Local {}

/// Why handling what a peer sent stopped. Only a strike counts against the peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    Strike(Strike),
    Local(Local),
}

impl From<Strike> for Fault {
    fn from(strike: Strike) -> Fault {
        Fault::Strike(strike)
    }
}

impl From<Local> for Fault {
    fn from(local: Local) -> Fault {
        Fault::Local(local)
    }
}

/// Time. `now_ms` is the wall clock (Unix milliseconds); `elapsed_ms` only ever grows.
pub trait Clock {
    fn now_ms(&self) -> u64;
    fn elapsed_ms(&self) -> u64;
}

/// The one scheduler: every wait of the core is a sleep here, so a test that moves the clock
/// moves the core.
pub trait Timers {
    fn sleep(&self, ms: u64) -> impl Future<Output = ()> + 'static;
}

/// One reliable, ordered byte channel to a peer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LinkId(pub u64);

/// What a link carries: a session's frames, or the blocks of a file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Channel {
    Session,
    Bulk,
}

/// What happens on links, handed to the core in the order it happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkInput {
    /// A peer dialed us: `peer` is the id the signaling server reported.
    Opened {
        link: LinkId,
        peer: String,
        channel: Channel,
    },
    Data {
        link: LinkId,
        frames: Vec<Vec<u8>>,
    },
    /// The bytes waiting to go out fell below the low mark.
    Drained {
        link: LinkId,
    },
    Closed {
        link: LinkId,
    },
}

/// Links to peers. What arrives on them comes to the core as [`LinkInput`].
pub trait Links {
    /// Dials the peer id `to` from our id `from`.
    fn dial(
        &self,
        from: &str,
        to: &str,
        channel: Channel,
    ) -> impl Future<Output = Result<LinkId, Local>> + 'static;
    fn send(&self, link: LinkId, bytes: Vec<u8>) -> Result<(), Local>;
    /// Bytes handed to `send` that have not left yet.
    fn buffered(&self, link: LinkId) -> usize;
    fn close(&self, link: LinkId);
}

/// The signaling server: where a device registers the id peers dial.
pub trait Signal {
    /// Registers `id`. Fails when someone else holds it.
    fn listen(&self, id: &str) -> impl Future<Output = Result<(), Local>> + 'static;
    fn unlisten(&self, id: &str);
}

/// AES-256-GCM under a device key the core never sees (a browser keeps it where its bytes can't
/// be read). The core builds the record framing and the associated data.
pub trait Vault {
    /// The id of the key new records are sealed with.
    fn current(&self) -> impl Future<Output = Result<u32, Local>> + 'static;
    /// The ciphertext and tag of `plain` under key `key_id`.
    fn seal(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        plain: Vec<u8>,
    ) -> impl Future<Output = Result<Vec<u8>, Local>> + 'static;
    /// The plaintext, or nothing when the key, the associated data or the bytes do not match.
    fn open(
        &self,
        key_id: u32,
        nonce: [u8; 12],
        aad: Vec<u8>,
        sealed: Vec<u8>,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Local>> + 'static;
}

pub use crate::store::Store;

/// The calls the core makes to its instance.
pub trait Net {}

/// Where access evaluations run, off the core's thread. A room keeps its state across calls.
pub trait Eval {
    fn run(
        &self,
        request: serde_json::Value,
    ) -> impl Future<Output = Result<serde_json::Value, Local>>;
}

/// Voice and call media. A host without any answers that it has none.
pub trait Media {
    fn supported(&self) -> bool;
}

/// Everything a core runs on.
pub trait Host: 'static {
    type Store: Store;
    type Vault: Vault;
    type Links: Links;
    type Signal: Signal;
    type Net: Net;
    type Eval: Eval;
    type Media: Media;
    type Clock: Clock;
    type Timers: Timers;
    type Rng: Rng;

    fn store(&self) -> &Self::Store;
    fn vault(&self) -> &Self::Vault;
    fn links(&self) -> &Self::Links;
    fn signal(&self) -> &Self::Signal;
    fn net(&self) -> &Self::Net;
    fn eval(&self) -> &Self::Eval;
    fn media(&self) -> &Self::Media;
    fn clock(&self) -> &Self::Clock;
    fn timers(&self) -> &Self::Timers;
    fn rng(&self) -> &Self::Rng;
    /// Runs `task` on the core's thread.
    fn spawn(&self, task: impl Future<Output = ()> + 'static);
}
