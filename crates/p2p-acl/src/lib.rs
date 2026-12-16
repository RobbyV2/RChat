//! Access in a P2P server: every replica holds the same signed events and decides alike who is a
//! member and what each member may do. Pure and synchronous, so an evaluation can run on any
//! thread.

pub use rchat_p2p_proto as proto;
