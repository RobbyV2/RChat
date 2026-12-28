//! Only the holder's restricted command set can cross a signed relay.
//! Session, channel and publication rights are still verified by each end.
use super::{Frame, MAX_BINDINGS, MAX_CONTROL, Request, ServerFrame, Wish, valid_link};
use crate::sfu::subscriptions::Subscription;
use prost::Message;
use rchat_fed::pb::sfu::{self as pb, relay_command::Frame as Command, relay_event::Kind as Event};
use serde::Deserialize;
use serde_json::{Value, json};

fn encode_wish(w: Wish) -> Option<pb::Wish> {
    let quality = match w.q.as_str() {
        "off" => pb::Quality::Off,
        "l" => pb::Quality::Low,
        "m" => pb::Quality::Medium,
        "h" => pb::Quality::High,
        _ => return None,
    };
    Some(pb::Wish {
        sid: w.sid,
        q: quality.into(),
        screen: w.screen,
    })
}

fn decode_wish(w: pb::Wish) -> Option<Wish> {
    let q = match w.q() {
        pb::Quality::Off => "off",
        pb::Quality::Low => "l",
        pb::Quality::Medium => "m",
        pb::Quality::High => "h",
        pb::Quality::Unspecified => return None,
    };
    Some(Wish {
        sid: w.sid,
        q: q.into(),
        screen: w.screen,
    })
}

pub(crate) fn encode_command(value: &Value) -> Option<Vec<u8>> {
    let request = Request::parse(value)?;
    let frame = match request.frame {
        Frame::Join { sdp } => Command::Join(pb::Description { sdp }),
        Frame::Answer { sdp } => Command::Answer(pb::Description { sdp }),
        Frame::Offer { sdp, bindings } => Command::Offer(pb::Offer {
            sdp,
            bindings: bindings.into_iter().map(Into::into).collect(),
        }),
        Frame::Layers { want } => Command::Layers(pb::RelayLayers {
            want: want.into_iter().map(encode_wish).collect::<Option<_>>()?,
        }),
        Frame::Keep => Command::Keep(pb::Empty {}),
        Frame::Leave => Command::Leave(pb::Empty {}),
    };
    Some(
        pb::RelayCommand {
            channel_id: request.channel_id,
            link: request.link,
            camera: request.camera,
            screen: request.screen,
            frame: Some(frame),
        }
        .encode_to_vec(),
    )
}

pub(crate) fn decode_command(bytes: &[u8]) -> Option<Value> {
    let command = rchat_fed::pb::decode::<pb::RelayCommand>(bytes, MAX_CONTROL).ok()?;
    let frame = match command.frame? {
        Command::Join(d) => Frame::Join { sdp: d.sdp },
        Command::Answer(d) => Frame::Answer { sdp: d.sdp },
        Command::Offer(offer) => Frame::Offer {
            sdp: offer.sdp,
            bindings: offer.bindings.into_iter().map(Into::into).collect(),
        },
        Command::Layers(layers) => Frame::Layers {
            want: layers
                .want
                .into_iter()
                .map(decode_wish)
                .collect::<Option<_>>()?,
        },
        Command::Keep(_) => Frame::Keep,
        Command::Leave(_) => Frame::Leave,
    };
    let request = Request {
        kind: "voice_sfu".into(),
        channel_id: command.channel_id,
        link: command.link,
        camera: command.camera,
        screen: command.screen,
        frame,
    };
    if !request.valid() {
        return None;
    }
    serde_json::to_value(request).ok()
}

pub(crate) fn encode_event(value: &Value) -> Option<Vec<u8>> {
    let server = value.get("server")?.as_str()?;
    let channel_id = value.get("channel_id")?.as_i64()?;
    if value.get("type")? != "voice_sfu"
        || server.is_empty()
        || channel_id <= 0
        || serde_json::to_vec(value).ok()?.len() > MAX_CONTROL
    {
        return None;
    }
    let kind = if value.get("ready") == Some(&Value::Bool(true)) {
        if value.as_object()?.len() != 4 {
            return None;
        }
        Event::Ready(pb::Empty {})
    } else {
        let link = value.get("link")?.as_str()?;
        if !valid_link(link) || value.as_object()?.len() != 5 {
            return None;
        }
        let frame = ServerFrame::deserialize(value.get("frame")?).ok()?;
        if matches!(frame, ServerFrame::Error { .. }) {
            return None;
        }
        Event::Delivery(pb::Delivery {
            link: link.into(),
            frame: Some(frame.wire()),
        })
    };
    Some(
        pb::RelayEvent {
            server: server.into(),
            channel_id,
            kind: Some(kind),
        }
        .encode_to_vec(),
    )
}

fn received_frame(frame: pb::ServerFrame) -> Option<Value> {
    use pb::server_frame::Kind;
    let value = match frame.kind? {
        Kind::Joined(joined) => serde_json::to_value(ServerFrame::Joined {
            sid: joined.sid,
            sdp: &joined.sdp,
            subscriptions: joined.subscriptions,
        }),
        Kind::Offer(d) => serde_json::to_value(ServerFrame::Offer { sdp: &d.sdp }),
        Kind::Answer(d) => serde_json::to_value(ServerFrame::Answer { sdp: &d.sdp }),
        Kind::Peer(peer) => serde_json::to_value(ServerFrame::Peer {
            sid: peer.sid,
            user: peer.user.as_deref(),
            subscriptions: peer.subscriptions,
        }),
        Kind::Gone(gone) => serde_json::to_value(ServerFrame::Gone { sid: gone.sid }),
        Kind::Subscriptions(group) => {
            if group.tracks.len() > MAX_BINDINGS {
                return None;
            }
            let tracks = group
                .tracks
                .into_iter()
                .map(Subscription::try_from)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            serde_json::to_value(ServerFrame::Subscriptions {
                tracks: tracks.into(),
            })
        }
        Kind::Left(_) => serde_json::to_value(ServerFrame::Left),
        // The holder terminates a refused seat with Left.
        Kind::Error(_) => return None,
    };
    value.ok()
}

pub(crate) fn decode_event(bytes: &[u8]) -> Option<Value> {
    let event = rchat_fed::pb::decode::<pb::RelayEvent>(bytes, MAX_CONTROL).ok()?;
    if event.server.is_empty() || event.channel_id <= 0 {
        return None;
    }
    let mut value = json!({"type":"voice_sfu","server":event.server,"channel_id":event.channel_id});
    match event.kind? {
        Event::Ready(_) => value["ready"] = true.into(),
        Event::Delivery(delivery) => {
            if !valid_link(&delivery.link) {
                return None;
            }
            value["link"] = delivery.link.into();
            value["frame"] = received_frame(delivery.frame?)?;
        }
    }
    (serde_json::to_vec(&value).ok()?.len() <= MAX_CONTROL).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(frame: Value) -> Value {
        json!({"type":"voice_sfu","channel_id":7,"link":"0123456789abcdef","camera":true,"screen":false,"frame":frame})
    }

    #[test]
    fn restricted_control_types_roundtrip_without_auth_target_or_publishing_sid() {
        for frame in [
            json!({"type":"join","sdp":"v=0\r\n"}),
            json!({"type":"offer","sdp":"v=0","bindings":[{"sid":1,"track":"2","mid":"1"}]}),
            json!({"type":"answer","sdp":"v=0"}),
            json!({"type":"layers","want":[{"sid":1,"q":"h","screen":true}]}),
            json!({"type":"keep"}),
            json!({"type":"leave"}),
        ] {
            let value = command(frame);
            let bytes = encode_command(&value).unwrap();
            assert_eq!(decode_command(&bytes), Some(value));
        }
        for frame in [
            json!({"type":"auth","token":"secret"}),
            json!({"type":"join","sdp":"v=0","target":{"kind":"dm","dm_id":7}}),
            json!({"type":"offer","sdp":"v=0","sid":7,"bindings":[]}),
            json!({"type":"layers","rest":"h","want":[]}),
        ] {
            assert!(encode_command(&command(frame)).is_none());
        }
        let mut bad = pb::RelayCommand::decode(
            encode_command(&command(json!({"type":"keep"})))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        bad.frame = Some(Command::Layers(pb::RelayLayers {
            want: vec![pb::Wish {
                sid: 1,
                q: 999,
                screen: false,
            }],
        }));
        assert!(decode_command(&bad.encode_to_vec()).is_none());
        bad.frame = Some(Command::Leave(pb::Empty {}));
        bad.link = "bad".into();
        assert!(decode_command(&bad.encode_to_vec()).is_none());
        assert!(decode_command(&vec![0; MAX_CONTROL + 1]).is_none());
    }

    #[test]
    fn holder_events_preserve_the_verified_channel_and_link() {
        let ready = json!({"type":"voice_sfu","server":"room","channel_id":7,"ready":true});
        assert_eq!(decode_event(&encode_event(&ready).unwrap()), Some(ready));
        let cases: Value = serde_json::from_str(include_str!("../protobuf/frames.json")).unwrap();
        for case in cases["server"].as_array().unwrap() {
            let event = json!({"type":"voice_sfu","server":"room","channel_id":7,
                "link":"0123456789abcdef","frame":case["frame"]});
            if case["frame"]["type"] == "error" {
                assert!(encode_event(&event).is_none());
            } else {
                assert_eq!(decode_event(&encode_event(&event).unwrap()), Some(event));
            }
        }
    }
}
