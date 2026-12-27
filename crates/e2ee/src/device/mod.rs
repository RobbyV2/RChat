//! A device of an account: its keys and storage, setting it up after sign-in, approving another
//! device of the account, and who may hold a leaf in its groups. Every step runs over what a
//! host gives it ([`host`]), so the browser and the client library run the same steps over the
//! same stored records.

pub mod api;
pub mod application;
pub mod approve;
pub mod content;
pub mod core;
pub mod groups;
pub mod host;
pub mod letters;
pub mod owner;
pub mod policy;
pub mod records;
pub mod runs;
pub mod sync;
pub mod trust;
pub mod turns;
pub mod windows;

#[cfg(test)]
mod sim;
#[cfg(test)]
mod sync_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod vectors;
