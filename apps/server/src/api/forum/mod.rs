//! Hosted forum configuration and post endpoints.
//!
//! Forum posts continue to use the ordinary message and thread storage. This module owns the
//! forum-specific channel configuration and tag registers so an upgraded server can expose a
//! forum without changing the text-message access gate.

pub mod config;
pub mod moderators;
pub mod posts;
pub mod tags;
