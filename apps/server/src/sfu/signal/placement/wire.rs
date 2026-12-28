//! Ephemeral SFU control traffic. No bearer, media datagrams, arbitrary
//! destination or client-selected session id crosses this boundary.
use super::{Binding, Layers, Refusal, SfuTarget, Sid, Signal};
use crate::sfu::video::Role;
use prost::Message;
use rchat_fed::pb::sfu::{self as pb, worker_packet::Body as Wire};

pub(super) struct Open {
    pub handle: String,
    pub uid: i64,
    pub target: SfuTarget,
    pub offer: String,
    pub subscriptions: bool,
}

pub(in crate::sfu::signal) enum Control {
    Answer(String),
    Offer(String, Vec<Binding>),
    Layers(Layers),
    Refresh,
    Leave,
}

pub(super) enum Reply {
    Joined(Sid, String),
    Rejected(Refusal),
    Event(Signal),
    Refreshed,
    Left,
}

pub(super) enum Body {
    Open(Open),
    Command(Control),
    Response(Reply),
}

pub(super) struct Packet {
    pub from: u32,
    pub seat: String,
    pub seq: u64,
    pub at: i64,
    pub body: Body,
}

impl Packet {
    pub fn encode(self) -> Vec<u8> {
        pb::WorkerPacket {
            from: self.from,
            seat: self.seat,
            seq: self.seq,
            at: self.at,
            body: Some(self.body.into()),
        }
        .encode_to_vec()
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let packet = pb::WorkerPacket::decode(bytes).ok()?;
        Some(Self {
            from: packet.from,
            seat: packet.seat,
            seq: packet.seq,
            at: packet.at,
            body: Body::decode(packet.body?)?,
        })
    }

    pub fn valid(&self, here: u32, now: i64) -> bool {
        self.from != here
            && self.seat.len() == 32
            && self.seat.bytes().all(|b| b.is_ascii_hexdigit())
            && (-2_000..10_000).contains(&now.saturating_sub(self.at))
            && match &self.body {
                Body::Open(open) => {
                    self.seq == 0
                        && open.uid > 0
                        && open.handle.len() == 32
                        && open.handle.bytes().all(|b| b.is_ascii_hexdigit())
                }
                Body::Command(_) => self.seq > 0,
                Body::Response(_) => true,
            }
    }
}

impl From<Refusal> for pb::Refusal {
    fn from(reason: Refusal) -> Self {
        match reason {
            Refusal::NotFound => Self::NotFound,
            Refusal::CallFull => Self::CallFull,
            Refusal::Full => Self::Full,
            Refusal::TooMany => Self::TooMany,
            Refusal::BadOffer => Self::BadOffer,
        }
    }
}

fn refusal(code: i32) -> Option<Refusal> {
    Some(match pb::Refusal::try_from(code).ok()? {
        pb::Refusal::NotFound => Refusal::NotFound,
        pb::Refusal::CallFull => Refusal::CallFull,
        pb::Refusal::Full => Refusal::Full,
        pb::Refusal::TooMany => Refusal::TooMany,
        pb::Refusal::BadOffer => Refusal::BadOffer,
        pb::Refusal::Unspecified => return None,
    })
}

impl From<Layers> for pb::LayerUpdate {
    fn from(layers: Layers) -> Self {
        Self {
            keep_last: layers.last.is_none(),
            keep_rest: layers.rest.is_none(),
            keep_want: layers.want.is_none(),
            selection: Some(pb::Layers {
                last: layers.last.flatten().map(|n| n as u64),
                rest: layers.rest.map(|q| pb::Quality::from(q).into()),
                want: layers
                    .want
                    .into_iter()
                    .flatten()
                    .map(|((sid, role), q)| pb::Wish {
                        sid,
                        q: pb::Quality::from(q).into(),
                        screen: role == Role::Screen,
                    })
                    .collect(),
            }),
        }
    }
}

impl From<Body> for Wire {
    fn from(body: Body) -> Self {
        match body {
            Body::Open(open) => Self::Open(pb::Open {
                handle: open.handle,
                uid: open.uid,
                target: Some(open.target.into()),
                offer: open.offer,
                subscriptions: open.subscriptions,
            }),
            Body::Command(command) => match command {
                Control::Answer(sdp) => Self::Answer(pb::Description { sdp }),
                Control::Offer(sdp, bindings) => Self::Offer(pb::Offer {
                    sdp,
                    bindings: bindings.into_iter().map(Into::into).collect(),
                }),
                Control::Layers(layers) => Self::Layers(layers.into()),
                Control::Refresh => Self::Refresh(pb::Empty {}),
                Control::Leave => Self::Leave(pb::Empty {}),
            },
            Body::Response(reply) => match reply {
                Reply::Joined(sid, answer) => Self::Joined(pb::WorkerJoined { sid, answer }),
                Reply::Rejected(reason) => Self::Rejected(pb::Refusal::from(reason).into()),
                Reply::Refreshed => Self::Refreshed(pb::Empty {}),
                Reply::Left => Self::Left(pb::Empty {}),
                Reply::Event(signal) => match signal {
                    Signal::Offer(sdp) => Self::ServerOffer(pb::Description { sdp }),
                    Signal::Answer(sdp) => Self::ServerAnswer(pb::Description { sdp }),
                    Signal::Peer {
                        sid,
                        user,
                        subscriptions,
                    } => Self::Peer(pb::Peer {
                        sid,
                        user,
                        subscriptions,
                    }),
                    Signal::Gone { sid } => Self::Gone(pb::Gone { sid }),
                    Signal::Subscriptions(tracks) => Self::Subscriptions(pb::Subscriptions {
                        tracks: tracks.iter().map(Into::into).collect(),
                    }),
                    Signal::Error(reason) => Self::Error(pb::Refusal::from(reason).into()),
                    Signal::Left => Self::Left(pb::Empty {}),
                },
            },
        }
    }
}

impl Body {
    fn decode(message: Wire) -> Option<Self> {
        let event = |signal| Self::Response(Reply::Event(signal));
        Some(match message {
            Wire::Open(open) => Self::Open(Open {
                handle: open.handle,
                uid: open.uid,
                target: open.target?.try_into().ok()?,
                offer: open.offer,
                subscriptions: open.subscriptions,
            }),
            Wire::Answer(d) => Self::Command(Control::Answer(d.sdp)),
            Wire::Offer(offer) => Self::Command(Control::Offer(
                offer.sdp,
                offer.bindings.into_iter().map(Into::into).collect(),
            )),
            Wire::Layers(update) => {
                let mut layers = Layers::from(update.selection?);
                if update.keep_last {
                    layers.last = None;
                }
                if update.keep_rest {
                    layers.rest = None;
                }
                if update.keep_want {
                    layers.want = None;
                }
                Self::Command(Control::Layers(layers))
            }
            Wire::Refresh(_) => Self::Command(Control::Refresh),
            Wire::Leave(_) => Self::Command(Control::Leave),
            Wire::Joined(joined) => Self::Response(Reply::Joined(joined.sid, joined.answer)),
            Wire::Rejected(code) => Self::Response(Reply::Rejected(refusal(code)?)),
            Wire::Refreshed(_) => Self::Response(Reply::Refreshed),
            Wire::Left(_) => Self::Response(Reply::Left),
            Wire::ServerOffer(d) => event(Signal::Offer(d.sdp)),
            Wire::ServerAnswer(d) => event(Signal::Answer(d.sdp)),
            Wire::Peer(peer) => event(Signal::Peer {
                sid: peer.sid,
                user: peer.user,
                subscriptions: peer.subscriptions,
            }),
            Wire::Gone(gone) => event(Signal::Gone { sid: gone.sid }),
            Wire::Subscriptions(tracks) => event(Signal::Subscriptions(
                tracks
                    .tracks
                    .into_iter()
                    .map(TryInto::try_into)
                    .collect::<Result<_, _>>()
                    .ok()?,
            )),
            Wire::Error(code) => event(Signal::Error(refusal(code)?)),
        })
    }
}

#[cfg(test)]
mod tests;
