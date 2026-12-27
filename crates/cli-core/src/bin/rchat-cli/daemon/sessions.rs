//! An account can control only the worker the owner originally opened for it.
//! A bounded mailbox separates authenticated requests from gateway lifetimes.
use super::{Exit, Result, SessionAction, notifications::Progress};
use crate::name;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub account: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct View {
    pub account: String,
    pub connection: String,
}

pub(super) struct Handle {
    id: String,
    origin: String,
    state: watch::Receiver<Progress>,
    commands: mpsc::Sender<Change>,
}

pub(super) struct Worker {
    pub state: watch::Sender<Progress>,
    pub commands: mpsc::Receiver<Change>,
}

pub(super) struct Change {
    pub action: SessionAction,
    pub reply: oneshot::Sender<&'static str>,
}

impl Handle {
    pub fn new(id: String, origin: String) -> (Self, Worker) {
        let (sender, state) = watch::channel(Progress::connecting());
        let (commands, receiver) = mpsc::channel(4);
        (
            Self {
                id,
                origin,
                state,
                commands,
            },
            Worker {
                state: sender,
                commands: receiver,
            },
        )
    }

    pub fn view(&self) -> View {
        View {
            account: name(&self.id),
            connection: self.state.borrow().connection.into(),
        }
    }

    pub fn identities(&self) -> Vec<String> {
        self.state.borrow().identities.clone()
    }
}

pub(super) async fn apply(
    handles: &[Handle],
    target: Target,
    action: SessionAction,
) -> Result<View> {
    let handle = handles
        .iter()
        .find(|item| item.id == target.account)
        .ok_or(Exit::Missing)?;
    if target
        .instance
        .as_ref()
        .is_some_and(|site| site != &handle.origin)
    {
        return Err(Exit::Missing);
    }
    if action == SessionAction::Show {
        return Ok(handle.view());
    }
    let (reply, result) = oneshot::channel();
    handle
        .commands
        .try_send(Change { action, reply })
        .map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => Exit::Busy,
            mpsc::error::TrySendError::Closed(_) => Exit::SignIn,
        })?;
    let connection = result.await.map_err(|_| Exit::UnknownOutcome)?;
    Ok(View {
        account: name(&handle.id),
        connection: connection.into(),
    })
}
