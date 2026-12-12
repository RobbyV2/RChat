//! Short encrypted messages shared by the hosted and room transports.
//! No node, gateway or network is opened here.

#![forbid(unsafe_code)]

pub mod airtime;
pub mod body;
pub mod budget;
mod codec;
pub mod forward;
pub mod frame;
pub mod gateway;
pub mod generation;
pub mod ids;
pub mod instance;
pub mod keys;
pub mod offgrid;
pub mod roots;
pub mod seal;

const SUITE: rchat_crypto::Suite = rchat_crypto::Suite::H1;
