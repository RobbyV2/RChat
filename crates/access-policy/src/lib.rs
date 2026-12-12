//! Per-account policy. Resolve stored options once and pass the resulting
//! effective policy to every account decision. A policy grants no membership,
//! server permissions or authority to look up another account.

#![forbid(unsafe_code)]

pub mod admins;
pub mod catalog;
pub mod decide;
pub mod registration;
pub mod resolve;
pub mod signon;

pub use catalog::{Limit, Switch};
pub use resolve::{Effective, Profile, Rows, Site};
