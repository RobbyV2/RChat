//! The cause chain of what a run does: the automations whose actions lead to an event, and the
//! member the run answers to. The executor sets it around each action and a `fanout` job around
//! the events it queues; every producer reads it, so the events an action causes carry it.

use std::future::Future;

use super::queue::Cause;

/// What an event an action causes carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Chain {
    pub cause: Cause,
    /// The member the run answers to (`access::actor`): the runs the event sets off answer to
    /// them too.
    pub answers: Option<String>,
}

impl Chain {
    /// Whether the chain comes from a run: then `answers` says whom the next runs answer to.
    pub fn caused(&self) -> bool {
        !self.cause.ids().is_empty()
    }
}

tokio::task_local! {
    static CHAIN: Chain;
}

/// The chain of the action being run; none outside one.
pub fn current() -> Chain {
    CHAIN.try_with(Clone::clone).unwrap_or_default()
}

/// Runs `f` with `chain` as the cause of every event it makes.
pub(super) async fn within<F: Future>(chain: Chain, f: F) -> F::Output {
    CHAIN.scope(chain, f).await
}
