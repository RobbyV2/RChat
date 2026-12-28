//! The P2P protocol as pure, synchronous code: what peers send each other and how it is read.
//! Nothing here reads a clock, draws randomness on its own or touches storage; the caller hands
//! in the time and a [`rng::Rng`].
//!
//! Peers of other versions are part of the protocol. A reader answers [`parse::Read::Newer`] for
//! a format, layer, op or kind it does not know, which costs the sender nothing, and a
//! [`parse::Strike`] only for what the four constructors of [`parse::Strike`] name.

pub mod acl_content;
pub mod application;
pub mod bridge;
pub mod bytes;
pub mod canonical;
pub mod card;
pub mod chain;
pub mod claims;
pub mod content;
pub mod event1;
pub mod event2;
pub mod frames;
pub mod handshake;
pub mod hashing;
pub mod hosted;
pub mod keys;
pub mod limits;
pub mod parse;
pub mod pictures;
pub mod presence;
pub mod protection;
pub mod purge;
pub mod reconcile;
pub mod registers;
pub mod rng;
pub mod session;
pub mod signal;
pub mod voice;
