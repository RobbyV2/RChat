//! The public socket and the sealed worker bus share typed media fields.
//! Only the public socket accepts an authentication frame.
use super::{ClientFrame, Reason, ServerFrame, SfuTarget};
use crate::sfu::{
    Layers,
    subscriptions::{Binding, Source, Subscription},
    video::{Layer, Role, WANT_MAX, Wish},
};
use prost::Message;
use rchat_fed::pb::sfu as pb;

pub(super) const PROTOCOL: &str = "rchat.sfu.v1";

impl From<SfuTarget> for pb::Target {
    fn from(target: SfuTarget) -> Self {
        use pb::target::Kind;
        let kind = match target {
            SfuTarget::Voice { channel_id } => Kind::ChannelId(channel_id),
            SfuTarget::Dm { dm_id } => Kind::DmId(dm_id),
            SfuTarget::P2p { rid } => Kind::Rid(rid.to_vec()),
        };
        Self { kind: Some(kind) }
    }
}

impl TryFrom<pb::Target> for SfuTarget {
    type Error = ();

    fn try_from(target: pb::Target) -> Result<Self, ()> {
        use pb::target::Kind;
        Ok(match target.kind.ok_or(())? {
            Kind::ChannelId(channel_id) => Self::Voice { channel_id },
            Kind::DmId(dm_id) => Self::Dm { dm_id },
            Kind::Rid(rid) => Self::P2p {
                rid: rid.try_into().map_err(|_| ())?,
            },
        })
    }
}

impl From<pb::Binding> for Binding {
    fn from(pb::Binding { sid, track, mid }: pb::Binding) -> Self {
        Self { sid, track, mid }
    }
}

impl From<Binding> for pb::Binding {
    fn from(Binding { sid, track, mid }: Binding) -> Self {
        Self { sid, track, mid }
    }
}

impl From<&Subscription> for pb::Subscription {
    fn from(track: &Subscription) -> Self {
        let source = match track.source {
            Source::Audio => pb::Source::Audio,
            Source::Camera => pb::Source::Camera,
            Source::Screen => pb::Source::Screen,
            Source::ScreenAudio => pb::Source::ScreenAudio,
        };
        Self {
            sid: track.sid,
            track: track.track.clone(),
            source: source.into(),
        }
    }
}

impl TryFrom<pb::Subscription> for Subscription {
    type Error = ();

    fn try_from(track: pb::Subscription) -> Result<Self, ()> {
        let source = match track.source() {
            pb::Source::Audio => Source::Audio,
            pb::Source::Camera => Source::Camera,
            pb::Source::Screen => Source::Screen,
            pb::Source::ScreenAudio => Source::ScreenAudio,
            pb::Source::Unspecified => return Err(()),
        };
        Ok(Self {
            sid: track.sid,
            track: track.track,
            source,
        })
    }
}

impl From<Wish> for pb::Quality {
    fn from(wish: Wish) -> Self {
        match wish {
            Wish::Off => Self::Off,
            Wish::Up(Layer::L) => Self::Low,
            Wish::Up(Layer::M) => Self::Medium,
            Wish::Up(Layer::H) => Self::High,
        }
    }
}

fn quality(q: i32) -> Option<Wish> {
    Some(match pb::Quality::try_from(q).ok()? {
        pb::Quality::Off => Wish::Off,
        pb::Quality::Low => Wish::Up(Layer::L),
        pb::Quality::Medium => Wish::Up(Layer::M),
        pb::Quality::High => Wish::Up(Layer::H),
        pb::Quality::Unspecified => return None,
    })
}

impl From<pb::Layers> for Layers {
    fn from(layers: pb::Layers) -> Self {
        let last = layers
            .last
            .map(|n| usize::try_from(n).unwrap_or(usize::MAX));
        let rest = layers.rest.map_or(Some(Wish::Up(Layer::H)), quality);
        let want = layers
            .want
            .into_iter()
            .take(WANT_MAX)
            .filter_map(|w| {
                let role = if w.screen { Role::Screen } else { Role::Camera };
                Some(((w.sid, role), quality(w.q)?))
            })
            .collect();
        Self {
            last: Some(last),
            rest,
            want: Some(want),
        }
    }
}

// Repeated empty submessages can allocate far more than the WebSocket byte
// limit. Count them across all occurrences before prost builds its vectors.
fn fields(mut bytes: &[u8], mut visit: impl FnMut(u32, &[u8]) -> Option<()>) -> Option<()> {
    use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};
    while !bytes.is_empty() {
        let (tag, kind) = decode_key(&mut bytes).ok()?;
        if kind == WireType::LengthDelimited {
            let n = usize::try_from(decode_varint(&mut bytes).ok()?).ok()?;
            let (payload, rest) = bytes.split_at_checked(n)?;
            visit(tag, payload)?;
            bytes = rest;
        } else {
            skip_field(kind, tag, &mut bytes, DecodeContext::default()).ok()?;
        }
    }
    Some(())
}

impl ClientFrame {
    pub(super) fn protobuf(bytes: &[u8]) -> Option<Self> {
        use pb::client_frame::Kind;
        let mut bindings = super::relay::MAX_BINDINGS;
        let mut wishes = WANT_MAX;
        fields(bytes, |tag, payload| {
            let (field, remaining) = match tag {
                4 => (2, &mut bindings), // Offer.bindings
                6 => (3, &mut wishes),   // Layers.want
                _ => return Some(()),
            };
            fields(payload, |tag, _| {
                if tag == field {
                    *remaining = remaining.checked_sub(1)?;
                }
                Some(())
            })
        })?;
        Some(match pb::ClientFrame::decode(bytes).ok()?.kind? {
            Kind::Auth(pb::Auth { token }) => Self::Auth { token },
            Kind::Join(join) => Self::Join {
                target: join.target.and_then(|t| t.try_into().ok()),
                sdp: join.sdp,
                subscriptions: join.subscriptions,
            },
            Kind::Answer(pb::Description { sdp }) => Self::Answer { sdp },
            Kind::Offer(offer) => Self::Offer {
                sdp: offer.sdp,
                bindings: offer.bindings.into_iter().map(Into::into).collect(),
            },
            Kind::Leave(_) => Self::Leave,
            Kind::Layers(layers) => Self::Layers(layers.into()),
        })
    }
}

fn error_reason(reason: &Reason) -> pb::Reason {
    // Share the API's snake_case reason names. Only public fields of the
    // reason belong on this wire, never setup or second-factor metadata.
    let serde_json::Value::String(kind) = serde_json::json!(reason.kind) else {
        unreachable!("reason kind is a unit enum");
    };
    pb::Reason {
        kind,
        control: reason.control.clone(),
        value: reason.value,
        retry_after: reason.retry_after,
        field: reason.field.clone(),
        until: reason.until,
        channel: reason.channel,
        problems: reason
            .problems
            .iter()
            .flatten()
            .map(|p| pb::Problem {
                path: p.path.clone(),
                reason: p.reason.clone(),
            })
            .collect(),
        device: reason.device.clone(),
        epoch: reason.epoch,
        detail: reason.detail.clone(),
    }
}

impl ServerFrame<'_> {
    pub(super) fn protobuf(&self) -> Vec<u8> {
        self.wire().encode_to_vec()
    }

    pub(super) fn wire(&self) -> pb::ServerFrame {
        use pb::server_frame::Kind;
        let kind = match *self {
            Self::Joined {
                sid,
                sdp,
                subscriptions,
            } => Kind::Joined(pb::Joined {
                sid,
                sdp: sdp.into(),
                subscriptions,
            }),
            Self::Offer { sdp } => Kind::Offer(pb::Description { sdp: sdp.into() }),
            Self::Answer { sdp } => Kind::Answer(pb::Description { sdp: sdp.into() }),
            Self::Peer {
                sid,
                user,
                subscriptions,
            } => Kind::Peer(pb::Peer {
                sid,
                user: user.map(str::to_owned),
                subscriptions,
            }),
            Self::Gone { sid } => Kind::Gone(pb::Gone { sid }),
            Self::Subscriptions { ref tracks } => Kind::Subscriptions(pb::Subscriptions {
                tracks: tracks.iter().map(Into::into).collect(),
            }),
            Self::Error {
                message,
                ref reason,
            } => Kind::Error(pb::Error {
                message: message.into(),
                reason: reason.as_deref().map(error_reason).map(Box::new),
            }),
            Self::Left => Kind::Left(pb::Empty {}),
        };
        pb::ServerFrame { kind: Some(kind) }
    }
}

#[cfg(test)]
mod tests;
