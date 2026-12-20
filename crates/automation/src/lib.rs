//! The pure rules of server onboarding and automations. Nothing here touches a database, a
//! clock or the network: ids are numbers on a hosted server and text in a P2P one, limits come
//! in as `validate::Caps`, and permissions are the masks of `rchat-perms`.

pub mod access;
pub mod budget;
pub mod card;
pub mod command;
pub mod counters;
pub mod detect;
pub mod dry;
mod entities;
pub mod eval;
pub mod fold;
mod fold_table;
pub mod giveaway;
pub mod grants;
pub mod guard;
pub mod keywords;
pub mod levels;
pub mod links;
pub mod model;
pub mod onboarding;
pub mod panel;
pub mod presets;
pub mod regex;
mod remap;
pub mod runner;
pub mod safety;
pub mod schedule;
pub mod template;
pub mod timing;
pub mod undo;
pub mod validate;
