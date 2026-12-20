//! Authorization rules for delegated and personal access tokens.

pub(crate) mod admin_scope;
pub(crate) mod authorize;
pub(crate) mod backchannel;
pub(crate) mod cimd;
pub(crate) mod client;
pub(crate) mod device;
pub(crate) mod discovery;
pub(crate) mod id_token;
pub(crate) mod introspect;
pub mod keys;
pub(crate) mod logout;
pub(crate) mod narrow;
pub mod principal;
pub(crate) mod proxy;
pub(crate) mod register;
pub(crate) mod requests;
pub mod scope_map;
pub(crate) mod servers;
pub(crate) mod token;
pub(crate) mod userinfo;
