//! Permission rules shared by the server and by P2P devices: the bit registry, the masks, the
//! channel evaluator, the hierarchy, escalation checks, role order, how roles show, who sees a
//! server's member list, who makes and revokes invites, who appoints admins, what
//! visitors hold and the category-sync check.

pub mod admins;
pub mod delta;
pub mod eval;
pub mod hier;
pub mod invites;
pub mod looks;
pub mod masks;
pub mod members;
pub mod order;
pub mod registry;
pub mod rules;
pub mod sync;
pub mod visitor;

/// A permission mask in canonical (hosted) values. Every value is below 2^53.
pub type Mask = u64;
