//! Hosted forum configuration and post endpoints.
//!
//! Forum posts continue to use the ordinary message and thread storage. This module owns the
//! forum-specific channel configuration and tag registers so an upgraded server can expose a
//! forum without changing the text-message access gate.

pub mod config;
pub(crate) mod delivery;
pub mod edit;
pub mod interactions;
mod listing;
pub mod moderators;
pub(crate) mod notifications;
pub(crate) mod offline;
pub mod posts;
pub(crate) mod relocate;
pub mod tags;
pub(crate) mod wiki;

#[cfg(test)]
mod tests;
