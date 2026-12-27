//! The public signaling socket stays on the authenticating process. The
//! chosen SFU owns all media and supplies its ordinary ICE answer. A remote
//! participant is addressed by a random per-join seat, never by a client SID.
mod owner;
#[cfg(test)]
mod tests;
mod transport;
mod wire;

use super::{Admitted, Refusal, ServerFrame, SfuTarget, Sid, Signal};
use crate::infrastructure::placement::voice::Lease;
use crate::sfu::{Layers, SIGNALS, Sfu, subscriptions::Binding};
use crate::state::AppState;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout, timeout_at};
use transport::Pipe;
pub(crate) use transport::{Routes, follow};
pub(super) use wire::Control;
use wire::{Body, Open, Reply};

// Rechecks are sent every five seconds. Neither endpoint keeps an abandoned
// call alive merely because its peer is still making negotiation requests.
const SILENCE: Duration = Duration::from_secs(12);
const JOIN_WAIT: Duration = Duration::from_secs(7);

fn forwarding(state: &AppState) -> bool {
    state.bus.as_ref().is_some_and(|bus| bus.frames().sealed())
        && state.hub.placement().voice.ready()
        && state.hub.ready()
}

pub(super) fn capacity(state: &AppState) -> Option<usize> {
    if let Some(sfu) = &state.sfu {
        Some(sfu.max_participants)
    } else if state.limits.sfu_enabled && forwarding(state) {
        Some(state.limits.sfu_max_participants as usize)
    } else {
        None
    }
}

struct Local {
    sfu: Arc<Sfu>,
    sid: Sid,
    signals: mpsc::Receiver<Signal>,
    lease: Option<Lease>,
    closed: bool,
}

impl Drop for Local {
    fn drop(&mut self) {
        // Cancellation of a bus task must release its media seat too. No
        // dependency on a live Redis connection for media cleanup.
        if !self.closed
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let sfu = self.sfu.clone();
            let sid = self.sid;
            runtime.spawn(async move {
                sfu.leave(sid).await;
            });
        }
    }
}

impl Local {
    async fn join(
        state: &AppState,
        lease: Option<Lease>,
        admitted: Admitted,
        offer: String,
        subscriptions: bool,
    ) -> Result<(Self, String), Refusal> {
        let sfu = state.sfu.clone().ok_or(Refusal::Full)?;
        let (out, signals) = mpsc::channel(sfu.signal_room());
        match sfu.join(admitted, offer, subscriptions, out).await {
            Ok((sid, answer)) => Ok((
                Self {
                    sfu,
                    sid,
                    signals,
                    lease,
                    closed: false,
                },
                answer,
            )),
            Err(error) => {
                if let Some(lease) = lease {
                    lease.release(state).await;
                }
                Err(error)
            }
        }
    }

    async fn next(&mut self) -> Option<String> {
        let signal = self.signals.recv().await?;
        if signal == Signal::Left {
            return None;
        }
        let mut refused = None;
        serde_json::to_string(&ServerFrame::of(&signal, &mut refused)).ok()
    }

    async fn command(&self, control: Control) {
        match control {
            Control::Answer(sdp) => self.sfu.answer(self.sid, sdp).await,
            Control::Offer(sdp, bindings) => self.sfu.offer(self.sid, sdp, bindings).await,
            Control::Layers { last, rest, want } => {
                let layers = Layers::parse(last.as_ref(), rest.as_ref(), want.as_ref());
                self.sfu.layers(self.sid, layers).await;
            }
            Control::Leave | Control::Refresh => {}
        }
    }

    async fn renew(&self, state: &AppState, admitted: Admitted) -> bool {
        if let Some(lease) = &self.lease
            && !lease.renew(state).await
        {
            return false;
        }
        self.sfu.readmit(self.sid, admitted).await;
        true
    }

    async fn leave(mut self, state: &AppState) {
        self.sfu.leave(self.sid).await;
        self.closed = true;
        if let Some(lease) = self.lease.take() {
            lease.release(state).await;
        }
    }
}

enum Destination {
    Local(Local),
    Remote { pipe: Pipe, until: Instant },
}

pub(super) struct Peer {
    pub(super) sid: Sid,
    destination: Destination,
}

impl Peer {
    pub(super) async fn join(
        state: &AppState,
        token: &str,
        uid: i64,
        admitted: Admitted,
        offer: String,
        subscriptions: bool,
    ) -> Result<(Self, String), Refusal> {
        if state.hub.draining() || !state.hub.ready() {
            return Err(Refusal::Full);
        }
        let relay = forwarding(state);
        let lease = Lease::claim(state, &admitted, relay).await?;
        if let Some(lease) = &lease
            && lease.owner != state.hub.instance()
        {
            // Only the worker can release a remotely accepted seat. A lost
            // answer does not prove that it failed to start the media.
            return Self::remote(state, lease, token, uid, admitted, offer, subscriptions).await;
        }
        if let Some(lease) = &lease
            && !lease.renew(state).await
        {
            return Err(Refusal::Full);
        }
        let (local, answer) = Local::join(state, lease, admitted, offer, subscriptions).await?;
        Ok((
            Self {
                sid: local.sid,
                destination: Destination::Local(local),
            },
            answer,
        ))
    }

    async fn remote(
        state: &AppState,
        lease: &Lease,
        token: &str,
        uid: i64,
        admitted: Admitted,
        offer: String,
        subscriptions: bool,
    ) -> Result<(Self, String), Refusal> {
        let prepared = async {
            if !forwarding(state) {
                return Err(Refusal::Full);
            }
            // Resolve the public session handle here. Neither the bearer nor its
            // database lookup key may appear on the signaling bus.
            let handle: Option<String> =
                sqlx::query_scalar("SELECT session_id FROM tokens WHERE token=$1 AND username=$2")
                    .bind(crate::db::secret_key(token))
                    .bind(admitted.user())
                    .fetch_optional(&state.db)
                    .await
                    .map_err(|_| Refusal::Full)?
                    .flatten();
            let open = Open {
                handle: handle.ok_or(Refusal::NotFound)?,
                uid,
                target: admitted.target().clone(),
                offer,
                subscriptions,
            };
            let room = SIGNALS + 2 * state.limits.sfu_max_participants as usize;
            let pipe = state
                .hub
                .placement()
                .voice
                .reserve(lease.owner, lease.seat.clone(), true, room)
                .ok_or(Refusal::Full)?;
            Ok((pipe, open))
        }
        .await;
        let (mut pipe, open) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                // No open has been dispatched so there is no media to fence.
                lease.release(state).await;
                return Err(error);
            }
        };
        pipe.send(state, Body::Open(open)).await?;
        match timeout(JOIN_WAIT, pipe.recv()).await {
            Ok(Some(Body::Response(Reply::Joined(sid, answer)))) => {
                let destination = Destination::Remote {
                    pipe,
                    until: Instant::now() + SILENCE,
                };
                Ok((Self { sid, destination }, answer))
            }
            Ok(Some(Body::Response(Reply::Rejected(error)))) => {
                lease.release(state).await;
                Err(error)
            }
            _ => {
                let _ = pipe.send(state, Body::Command(Control::Leave)).await;
                Err(Refusal::Full)
            }
        }
    }

    pub(super) async fn next(&mut self) -> Option<String> {
        match &mut self.destination {
            Destination::Local(local) => local.next().await,
            Destination::Remote { pipe, until } => loop {
                match timeout_at(*until, pipe.recv()).await {
                    Ok(Some(Body::Response(Reply::Event(text)))) => return Some(text),
                    Ok(Some(Body::Response(Reply::Refreshed))) => *until = Instant::now() + SILENCE,
                    _ => return None,
                }
            },
        }
    }

    pub(super) async fn command(&mut self, state: &AppState, control: Control) -> bool {
        match &mut self.destination {
            Destination::Local(local) => {
                local.command(control).await;
                true
            }
            Destination::Remote { pipe, .. } => {
                pipe.send(state, Body::Command(control)).await.is_ok()
            }
        }
    }

    pub(super) async fn renew(&mut self, state: &AppState, admitted: Admitted) -> bool {
        match &mut self.destination {
            Destination::Local(local) => local.renew(state, admitted).await,
            Destination::Remote { pipe, .. } => {
                state.hub.ready()
                    && pipe
                        .send(state, Body::Command(Control::Refresh))
                        .await
                        .is_ok()
            }
        }
    }

    pub(super) async fn leave(self, state: &AppState) {
        match self.destination {
            Destination::Local(local) => local.leave(state).await,
            Destination::Remote { mut pipe, .. } => {
                let _ = pipe.send(state, Body::Command(Control::Leave)).await;
            }
        }
    }
}
