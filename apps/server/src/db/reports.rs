//! Reports and their history: each is stored for the destination that was decided for it, and
//! read, changed and listed only within the scope the gate gave the viewer.

pub(crate) mod limits;
pub(crate) mod query;
pub(crate) mod snapshot;
pub(crate) mod store;
pub(crate) mod text;
