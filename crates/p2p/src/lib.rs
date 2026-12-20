//! The P2P core of one identity: what it stores, how it syncs and the places it is in. The core
//! is single-threaded and does no I/O of its own: a [`host::Host`] gives it time, randomness,
//! storage, links to peers and the instance's few calls, so the same code runs in a browser and
//! natively.

pub mod bridge;
pub mod calls;
pub mod dm;
pub mod files;
pub mod history;
pub mod host;
pub mod hosted;
pub mod inbox;
pub mod node;
pub mod server;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod store;
pub mod sync;
pub mod transfer;
pub mod voice;

pub use rchat_p2p_acl as acl;
pub use rchat_p2p_proto as proto;
