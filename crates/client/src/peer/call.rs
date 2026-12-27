//! Direct call signaling stays on the authenticated DM session. A call has
//! its own command and event queues. Closing the handle cancels that call,
//! and an old handle cannot affect a subsequent call on the same identity.
use super::{Error, Identity, Reply, Request, Result};
use rchat_p2p_native::peerjs::MediaPlan;
use serde_json::Value;
use tokio::sync::{mpsc, oneshot};

/// Media never travels on this queue. The accepted plan is bound to the
/// identity's interface and relay policy. Treat signaling as private.
pub enum PeerCallEvent {
    Incoming { video: bool },
    Accepted(Box<MediaPlan>),
    Signal(Value),
    Declined,
    Busy,
    RelayDenied,
    TimedOut,
    Ended,
}

pub(super) enum Command {
    Accept,
    Signal(Value),
    Hangup,
}

pub(super) type Control = (Command, Reply<()>);

/// One call to a saved mutual contact. Dropping this handle ends the call.
pub struct PeerCall {
    pub(super) peer: String,
    pub(super) commands: mpsc::Sender<Control>,
    pub(super) events: mpsc::Receiver<PeerCallEvent>,
    pub(super) incoming: bool,
    pub(super) active: bool,
}

impl Identity {
    /// Start an audio call, or wait for this contact to ring. Waiting never
    /// dials or auto-answers. No microphone or media transport is opened here.
    pub async fn call(&self, room: &str, answer_only: bool) -> Result<PeerCall> {
        if !answer_only {
            self.connect(room).await?;
        }
        self.ask(|answer| Request::Call {
            room: room.into(),
            answer_only,
            answer,
        })
        .await
    }
}

impl PeerCall {
    /// The contact's identity key, never a display name or signaling address.
    pub fn peer(&self) -> &str {
        &self.peer
    }

    /// A closed channel means the authenticated session is gone. Stop media
    /// immediately, including when signaling is lost during negotiation.
    pub async fn next(&mut self) -> Option<PeerCallEvent> {
        while let Some(event) = self.events.recv().await {
            self.incoming = matches!(event, PeerCallEvent::Incoming { .. });
            self.active = matches!(event, PeerCallEvent::Accepted(_) | PeerCallEvent::Signal(_));
            // The call can end while a ring or signal is queued. Discard
            // stale work, but still deliver the final hangup or timeout.
            if (self.incoming || self.active) && self.commands.is_closed() {
                continue;
            }
            return Some(event);
        }
        self.incoming = false;
        self.active = false;
        None
    }

    async fn command(&self, command: Command) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        self.commands
            .try_send((command, tx))
            .map_err(|_| Error::Peer)?;
        rx.await.map_err(|_| Error::Peer)?
    }

    /// Only after presenting the incoming ring and obtaining local consent.
    pub async fn accept(&mut self) -> Result<()> {
        if !self.incoming {
            return Err(Error::Peer);
        }
        self.incoming = false;
        self.command(Command::Accept).await
    }

    /// Send one validated RTC payload to the bound device.
    pub async fn signal(&self, payload: Value) -> Result<()> {
        if !self.active {
            return Err(Error::Peer);
        }
        self.command(Command::Signal(payload)).await
    }

    /// Decline a pending incoming ring or end an existing call.
    pub async fn hangup(self) -> Result<()> {
        self.command(Command::Hangup).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_closed_call_skips_stale_events_without_losing_the_reason() {
        for terminal in [
            Some(PeerCallEvent::TimedOut),
            Some(PeerCallEvent::Ended),
            None,
        ] {
            let (commands, controls) = mpsc::channel(1);
            let (tx, events) = mpsc::channel(3);
            let mut call = PeerCall {
                peer: "contact".into(),
                commands,
                events,
                incoming: false,
                active: false,
            };
            assert!(
                tx.try_send(PeerCallEvent::Incoming { video: false })
                    .is_ok()
            );
            assert!(tx.try_send(PeerCallEvent::Signal(Value::Null)).is_ok());
            let expected = terminal.as_ref().map(std::mem::discriminant);
            if let Some(event) = terminal {
                assert!(tx.try_send(event).is_ok());
            }
            drop(controls);
            drop(tx);
            assert_eq!(
                call.next().await.as_ref().map(std::mem::discriminant),
                expected
            );
            assert!(!call.active && !call.incoming);
            assert!(call.next().await.is_none());
        }
    }
}
