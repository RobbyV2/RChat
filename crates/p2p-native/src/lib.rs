//! The host that runs the P2P core outside a browser.

pub use rchat_p2p as core;

pub mod bridge;
mod eval;
mod files;
mod holder;
pub mod hosted;
pub mod peerjs;
pub mod rtc;
mod runner;
pub mod session;
mod socket;
mod store;
mod vault;
pub use eval::EvalPool;
pub use files::Manifest;
pub use holder::Holder;
pub use runner::{NativeHost, run_identity};
pub use store::RedbStore;
pub use vault::{DeviceKeyProtection, FileVault, IdentityStorage};

use core::host::Local;

fn local(e: impl std::fmt::Display) -> Local {
    Local::new(e.to_string())
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, Local> + Send + 'static,
) -> Result<T, Local> {
    tokio::task::spawn_blocking(f).await.map_err(local)?
}
