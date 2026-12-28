//! The worker repeats admission from its own database and replicated voice
//! state. The edge transfers neither transport permissions nor stage rights.
use super::{
    Admitted, Body, Control, Lease, Local, Open, Pipe, Refusal, Reply, SILENCE, SfuTarget,
};
use crate::api::user_for_handle;
use crate::infrastructure::domains::SocketDomain;
use crate::state::AppState;
use tokio::time::{Instant, timeout_at};

pub(super) struct Caller {
    pub(super) handle: String,
    pub(super) uid: i64,
    pub(super) target: SfuTarget,
}

impl Caller {
    pub(super) async fn admit(&self, state: &AppState) -> Result<Admitted, Refusal> {
        if !state.hub.ready() {
            return Err(Refusal::Full);
        }
        // Each refresh derives the address from the worker's live session row.
        // Neither the edge nor a previous seat supplies a policy decision.
        SocketDomain::capture(state)
            .run(async {
                let user = user_for_handle(state, &self.handle)
                    .await
                    .ok()
                    .flatten()
                    .filter(|user| user.uid == self.uid)
                    .ok_or(Refusal::NotFound)?;
                super::super::admit(state, Some(&user), self.target.clone())
                    .await
                    .map_err(|_| Refusal::NotFound)
            })
            .await
    }
}

async fn join(
    state: &AppState,
    caller: &Caller,
    pipe: &Pipe,
    offer: String,
    subscriptions: bool,
) -> Result<(Local, String), Refusal> {
    let admitted = caller.admit(state).await?;
    let lease = Lease::accept(state, &admitted, pipe.seat().to_owned())
        .await
        .ok_or(Refusal::NotFound)?;
    Local::join(state, Some(lease), admitted, offer, subscriptions).await
}

pub(super) async fn run(state: AppState, mut pipe: Pipe, open: Open) {
    let Open {
        handle,
        uid,
        target,
        offer,
        subscriptions,
    } = open;
    let caller = Caller {
        handle,
        uid,
        target,
    };
    let (mut local, answer) = match join(&state, &caller, &pipe, offer, subscriptions).await {
        Ok(answer) => answer,
        Err(why) => {
            let _ = pipe
                .send(&state, Body::Response(Reply::Rejected(why)))
                .await;
            return;
        }
    };
    let ready = Reply::Joined(local.sid, answer);
    if pipe.send(&state, Body::Response(ready)).await.is_ok() {
        serve(&state, &caller, &mut local, &mut pipe).await;
    }
    local.leave(&state).await;
    let _ = pipe.send(&state, Body::Response(Reply::Left)).await;
}

async fn serve(state: &AppState, caller: &Caller, local: &mut Local, pipe: &mut Pipe) {
    let mut until = Instant::now() + SILENCE;
    loop {
        let reply = tokio::select! {
            _ = tokio::time::sleep_until(until) => return,
            message = pipe.recv() => match message {
                Some(Body::Command(Control::Refresh)) => {
                    let renewed = timeout_at(until, async {
                        let Ok(admitted) = caller.admit(state).await else { return false };
                        local.renew(state, admitted).await
                    }).await;
                    if !matches!(renewed, Ok(true)) { return; }
                    until = Instant::now() + SILENCE;
                    Reply::Refreshed
                }
                Some(Body::Command(Control::Leave)) => return,
                Some(Body::Command(command)) => {
                    local.command(command).await;
                    continue;
                }
                _ => return,
            },
            event = local.next() => match event {
                Some(signal) => Reply::Event(signal),
                None => return,
            }
        };
        if pipe.send(state, Body::Response(reply)).await.is_err() {
            return;
        }
    }
}
