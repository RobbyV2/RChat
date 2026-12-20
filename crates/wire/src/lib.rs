//! Messages shared by the server and clients.
pub mod bounded;
mod client;
pub mod close;
pub mod peerjs;

pub use client::*;

pub const SCHEMAS: &[&str] = &[
    "CallKind",
    "CallPhase",
    "ClientMsg",
    "RefusedRequest",
    "RelaySet",
];
