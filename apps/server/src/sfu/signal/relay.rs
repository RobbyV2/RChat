//! SFU access for one already-authenticated federation voice seat. The
//! protocol has no auth frame, selectable target, user or client-provided SID.
use super::{Admitted, FRAME_BURST, FRAMES_PER_SEC, RECHECK_EVERY, ServerFrame, SfuTarget, admit};
use crate::{
    api::{ApiError, access::not_found},
    db::User,
    hub::Hub,
    infrastructure::placement::voice::Lease,
    limits::bucket::{Policy, Single},
    sfu::{Layers, Sfu, Sid, Signal, subscriptions::Binding},
    state::AppState,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::Weak;
use tokio::{sync::mpsc, time::Instant};

mod protobuf;
pub(crate) use protobuf::{decode_command, decode_event, encode_command, encode_event};

// Leave room for the authenticated stream and WebSocket envelopes.
pub(crate) const MAX_CONTROL: usize = rchat_fed::limits::relay::FRAME - 2048;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    #[serde(rename = "type")]
    kind: String,
    pub(crate) channel_id: i64,
    pub(crate) link: String,
    pub(crate) frame: Frame,
    #[serde(default)]
    pub(crate) camera: bool,
    #[serde(default)]
    pub(crate) screen: bool,
}

fn valid_link(link: &str) -> bool {
    link.len() == 16 && link.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Request {
    pub(crate) fn parse(value: &Value) -> Option<Self> {
        let request = Self::deserialize(value).ok()?;
        request.valid().then_some(request)
    }

    fn valid(&self) -> bool {
        self.kind == "voice_sfu"
            && self.channel_id > 0
            && valid_link(&self.link)
            && self.frame.valid()
            && serde_json::to_vec(self).is_ok_and(|bytes| bytes.len() <= MAX_CONTROL)
    }
}

pub(crate) const RECHECK: std::time::Duration = RECHECK_EVERY;
// A screen can carry audio. Keep the same allowance for recent speakers as
// the receiver negotiation in the hosted client.
pub(super) const MAX_BINDINGS: usize =
    2 * crate::sfu::video::WANT_MAX + 2 * crate::sfu::forward::LOUDEST;

pub(crate) fn pace() -> Single {
    Single::new(
        Policy::Tokens {
            burst: FRAME_BURST,
            per_sec: FRAMES_PER_SEC,
        },
        Instant::now(),
    )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Wish {
    sid: Sid,
    q: String,
    #[serde(default)]
    screen: bool,
}

/// Only the subscription protocol is offered here. A receiver cannot name
/// another call, publish on behalf of a SID or request every video at once.
#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Frame {
    Join { sdp: String },
    Offer { sdp: String, bindings: Vec<Binding> },
    Answer { sdp: String },
    Layers { want: Vec<Wish> },
    Keep,
    Leave,
}

impl Frame {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::Join { sdp } | Self::Answer { sdp } => !sdp.is_empty(),
            Self::Offer { sdp, bindings } => !sdp.is_empty() && bindings.len() <= MAX_BINDINGS,
            Self::Layers { want } => {
                want.len() <= crate::sfu::video::WANT_MAX
                    && want
                        .iter()
                        .all(|w| w.sid != 0 && matches!(w.q.as_str(), "l" | "m" | "h" | "off"))
            }
            Self::Keep | Self::Leave => true,
        }
    }
}

pub(crate) struct Seat {
    pub conn: u64,
    pub owner: Weak<()>,
    pub speak: bool,
    pub camera: bool,
    pub screen: bool,
}

/// The virtual socket is the sole strong owner. Failing to renew the grant
/// (including a stalled database read) stops media in both directions.
pub(super) struct Grant {
    hub: Hub,
    seat: Seat,
    until: Instant,
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Remote voice seat")
    }
}

impl Admitted {
    pub(in crate::sfu) fn current_seat(&self) -> bool {
        let Some(grant) = &self.relay else {
            return true;
        };
        matches!(&self.target, SfuTarget::Voice {channel_id}
            if grant.seat.owner.strong_count() != 0
                && Instant::now() < grant.until
                && grant.hub.ready()
                && grant.hub.owns_voice(&self.user, *channel_id, grant.seat.conn))
    }

    pub(in crate::sfu) fn may_speak(&self) -> bool {
        self.relay.as_ref().is_none_or(|grant| grant.seat.speak)
    }
}

/// Apply the existing holder admission as well as the signed connection's
/// current, primary-read rights. A remote actor cannot supply a local session.
pub(crate) async fn authorize(
    state: &AppState,
    actor: &User,
    channel_id: i64,
    seat: Seat,
) -> Result<Admitted, ApiError> {
    if actor.uid != 0
        || actor.staff().is_some()
        || !state.hub.owns_voice(&actor.username, channel_id, seat.conn)
    {
        return Err(not_found());
    }
    let mut permit = admit(state, Some(actor), SfuTarget::Voice { channel_id }).await?;
    permit.sends.camera &= seat.camera;
    permit.sends.screen &= seat.screen;
    permit.relay = Some(Grant {
        hub: state.hub.clone(),
        seat,
        until: Instant::now() + RECHECK * 2,
    });
    if !permit.current_seat() {
        return Err(not_found());
    }
    Ok(permit)
}

/// The media worker, never a client frame, chooses this participant's SID.
pub(crate) struct Participant {
    sid: Sid,
    signals: mpsc::Receiver<Signal>,
    lease: Option<Lease>,
}

impl Participant {
    pub(crate) async fn join(
        state: &AppState,
        sfu: &Sfu,
        admitted: Admitted,
        sdp: String,
    ) -> Option<(Self, Value)> {
        if state.hub.draining()
            || !state.hub.ready()
            || admitted.relay.is_none()
            || !admitted.current_seat()
        {
            return None;
        }
        // Respect the same call owner as local sockets. A different worker
        // requires a local account handle. Never substitute a remote name
        // or create a second SFU room for the same channel.
        let lease = Lease::claim(state, &admitted, false).await.ok()?;
        if let Some(lease) = &lease
            && lease.owner != state.hub.instance()
        {
            lease.release(state).await;
            return None;
        }
        let (out, signals) = mpsc::channel(sfu.signal_room());
        let Ok((sid, answer)) = sfu.join(admitted, sdp, true, out).await else {
            if let Some(lease) = lease {
                lease.release(state).await;
            }
            return None;
        };
        let result = serde_json::to_value(ServerFrame::Joined {
            sid,
            sdp: &answer,
            subscriptions: true,
        })
        .expect("SFU answer is JSON");
        Some((
            Self {
                sid,
                signals,
                lease,
            },
            result,
        ))
    }

    pub(crate) async fn next(&mut self) -> Option<Value> {
        let signal = self.signals.recv().await?;
        if matches!(signal, Signal::Left | Signal::Error(_)) {
            return None;
        }
        let mut refused = None;
        serde_json::to_value(ServerFrame::of(&signal, &mut refused)).ok()
    }

    pub(crate) async fn update(&self, sfu: &Sfu, grant: Admitted) {
        sfu.readmit(self.sid, grant).await;
    }

    pub(crate) async fn renew(&self, state: &AppState) -> bool {
        match &self.lease {
            Some(lease) => lease.renew(state).await,
            None => true,
        }
    }

    pub(crate) async fn command(&self, sfu: &Sfu, frame: Frame) {
        match frame {
            Frame::Answer { sdp } => sfu.answer(self.sid, sdp).await,
            Frame::Offer { sdp, bindings } => sfu.offer(self.sid, sdp, bindings).await,
            Frame::Layers { want } => {
                let requests = serde_json::to_value(want).expect("layer requests are JSON");
                let layers = Layers::parse(None, Some(&Value::from("off")), Some(&requests));
                sfu.layers(self.sid, layers).await;
            }
            Frame::Join { .. } | Frame::Leave | Frame::Keep => {}
        }
    }

    pub(crate) async fn leave(self, state: &AppState, sfu: &Sfu) {
        sfu.leave(self.sid).await;
        if let Some(lease) = self.lease {
            lease.release(state).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn remote_admission_ends_with_the_stream_or_a_replaced_voice_seat() {
        let hub = Hub::new();
        let user = "alice@home.example";
        let _ = hub.voice_join(user, 11, "room", 23).await;
        let target = SfuTarget::Voice { channel_id: 23 };
        let make = |owner: &std::sync::Arc<()>| {
            let mut grant = Admitted::fixture(user, target.clone());
            grant.relay = Some(Grant {
                hub: hub.clone(),
                seat: Seat {
                    conn: 11,
                    owner: std::sync::Arc::downgrade(owner),
                    speak: false,
                    camera: false,
                    screen: false,
                },
                until: Instant::now() + RECHECK,
            });
            grant
        };
        let owner = std::sync::Arc::new(());
        let first = make(&owner);
        assert!(first.current_seat());
        assert!(!first.may_speak());
        drop(owner);
        assert!(!first.current_seat());
        let owner = std::sync::Arc::new(());
        let second = make(&owner);
        assert!(second.current_seat());
        let _ = hub.voice_join(user, 12, "room", 23).await;
        assert!(!second.current_seat());
        assert!(Admitted::fixture("bob", target).current_seat());
    }
}
