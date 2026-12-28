// The combined CLI and server build instantiates deeply nested MQTT and
// storage futures on the Rust toolchain used by the container image.
#![recursion_limit = "256"]

pub(crate) mod activitypub;
pub mod api;
pub mod automations;
pub use rchat_wire::bounded;
pub mod bus;
pub mod cli;
pub mod clock;
pub mod config;
pub mod crypt;
pub mod db;
pub mod e2ee;
pub mod env_file;
pub mod fanout;
pub mod fed;
pub mod hub;
pub mod identity;
pub(crate) mod infrastructure;
pub mod instance;
pub mod limits;
pub mod log;
pub mod net_guard;
pub mod outbound;
pub mod p2p;
pub mod p2p_chain;
pub mod peerjs;
pub mod relay;
pub mod run;
pub mod running;
pub mod seasons;
pub mod secret;
pub mod server;
pub mod server_plugins;
pub mod sfu;
pub mod single_flight;
pub mod spoilers;
pub mod sso;
pub mod state;
pub mod stored;
pub mod threads;
pub mod ws;

/// Both ring and aws-lc are in the dependency graph. Select a provider before any client
/// asks rustls to infer one. An embedding process may already have made its choice.
pub fn install_tls_provider() {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    }
}
