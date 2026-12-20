//! Rules for content in rooms and direct messages.
/// Length budgets on the wire count Unicode scalar values.
pub fn within_limit(text: &str, maximum: usize) -> bool {
    text.chars().nth(maximum).is_none()
}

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
