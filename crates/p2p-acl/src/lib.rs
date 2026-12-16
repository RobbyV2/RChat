//! Access in a P2P server: every replica holds the same signed events and decides alike who is a
//! member and what each member may do. Pure and synchronous. An engine is single-threaded
//! (`Rc`): each one is made on the thread that runs it.

pub use rchat_p2p_proto as proto;

pub mod evidence;
pub mod facts;
pub mod js;
pub mod limits;
pub mod profile;
pub mod reach;
pub mod rules;
pub mod switches;
