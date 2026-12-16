//! Rules for content in rooms and direct messages.
mod emoji;
pub mod expiry;
pub mod follows;
pub mod hooks;
pub mod links;
pub mod mentions;
pub mod polls;
pub mod reactions;
pub mod spoilers;
pub mod timers;

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
