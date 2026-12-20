//! Messages shared by the server and clients.
pub mod backoff;
pub mod bounded;
mod client;
pub mod close;
mod error;
pub mod peerjs;

pub use client::*;
pub use error::*;

pub const SCHEMAS: &[&str] = &[
    "ApiErrorBody",
    "CallKind",
    "CallPhase",
    "ClientMsg",
    "Problem",
    "Reason",
    "ReasonKind",
    "RefusedRequest",
    "RelaySet",
    "SecondFactorStep",
];
