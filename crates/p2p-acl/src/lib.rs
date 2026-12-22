#![recursion_limit = "256"]

//! Access in a P2P server: every replica holds the same signed events and decides alike who is a
//! member and what each member may do. Pure and synchronous. An engine is single-threaded
//! (`Rc`): each one is made on the thread that runs it.

pub use rchat_p2p_proto as proto;

pub mod admit;
pub mod binding;
pub mod cache;
pub mod checkpoint;
pub mod equivocation;
pub mod eval;
pub mod eval_store;
pub mod evidence;
pub mod facts;
pub mod follow;
pub mod js;
pub mod limits;
pub mod packed;
pub mod profile;
pub mod reach;
pub mod room;
pub mod room_checkpoint;
pub mod room_flows;
pub mod room_host;
pub mod room_storage;
pub mod rules;
pub mod state;
pub mod storage;
pub mod summary;
pub mod switches;
pub mod visibility;
pub mod wire;
pub mod worlds;
