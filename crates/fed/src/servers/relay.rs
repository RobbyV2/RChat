//! Payloads of Frame.msg and Item.event. Match a closed subset of the
//! already projected realtime view. Keep presence and refresh hints separate
//! from the main socket's much broader set of commands and events.
//!
//! The application supplies the restricted media codec. It also checks the
//! actual seat, channel grants and account policy before dispatch.

use crate::{
    limits::relay::FRAME,
    negotiate::Payload,
    pb::{
        self, RelayChanged, RelayCommand, RelayEvent, RelayPresence, RelaySubscription,
        realtime::{Empty, client_frame::Command as Client, server_frame::Event as Server},
        relay_command::Msg,
        relay_event::Event,
    },
};
use prost::Message;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json, to_value};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub channel: i64,
    pub msg: Value,
}

fn subscription(msg: &Value) -> Option<RelaySubscription> {
    Some(RelaySubscription {
        visible: msg["visible"].as_bool()?,
        revision: msg["revision"].as_i64()?,
    })
}

fn scoped(channel: i64, view: &Value) -> bool {
    channel > 0
        && view["dm_id"].is_null()
        && view["dm_users"].is_null()
        && match view["type"].as_str() {
            Some("typing" | "typing_stop") => view["scope"] == format!("c{channel}"),
            _ => true,
        }
}

impl Command {
    pub fn kind(&self) -> &str {
        self.msg.get("type").and_then(Value::as_str).unwrap_or("")
    }

    fn valid(&self) -> bool {
        scoped(self.channel, &self.msg)
            && match self.kind() {
                "voice_join" | "voice_stage" | "rtc_signal" | "voice_sfu" => {
                    self.msg["channel_id"].as_i64() == Some(self.channel)
                }
                _ => true,
            }
    }

    pub fn encode(&self, format: Payload, media: fn(&Value) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        if format == Payload::Json {
            return serde_json::to_vec(self)
                .ok()
                .filter(|bytes| bytes.len() <= FRAME);
        }
        if !self.valid() {
            return None;
        }
        let msg = match self.kind() {
            "subscribe" => Msg::Subscribe(subscription(&self.msg)?),
            "keep" => Msg::Keep(subscription(&self.msg)?),
            "close" => Msg::Close(Empty {}),
            "voice_sfu" => Msg::VoiceSfu(pb::decode(&media(&self.msg)?, FRAME).ok()?),
            _ => match Client::deserialize(&self.msg).ok()? {
                Client::Typing(v) => Msg::Typing(v),
                Client::TypingStop(v) => Msg::TypingStop(v),
                Client::VoiceJoin(v) => Msg::VoiceJoin(v),
                Client::VoiceLeave(v) => Msg::VoiceLeave(v),
                Client::VoiceAudio(v) => Msg::VoiceAudio(v),
                Client::VoiceStage(v) => Msg::VoiceStage(v),
                Client::RtcSignal(v) => Msg::RtcSignal(v),
                _ => return None,
            },
        };
        let frame = RelayCommand {
            channel: self.channel,
            msg: Some(msg),
        };
        (frame.encoded_len() <= FRAME).then(|| frame.encode_to_vec())
    }

    pub fn decode(bytes: &[u8], media: fn(&[u8]) -> Option<Value>) -> Option<(Payload, Self)> {
        if bytes.len() > FRAME {
            return None;
        }
        let format = Payload::detect(bytes);
        if format == Payload::Json {
            return Some((format, serde_json::from_slice(bytes).ok()?));
        }
        let wire = RelayCommand::decode(bytes).ok()?;
        let msg = match wire.msg? {
            Msg::Subscribe(v) => {
                json!({"type":"subscribe","visible":v.visible,"revision":v.revision})
            }
            Msg::Keep(v) => json!({"type":"keep","visible":v.visible,"revision":v.revision}),
            Msg::Close(_) => json!({"type":"close"}),
            Msg::VoiceSfu(v) => media(&v.encode_to_vec())?,
            Msg::Typing(v) => to_value(Client::Typing(v)).ok()?,
            Msg::TypingStop(v) => to_value(Client::TypingStop(v)).ok()?,
            Msg::VoiceJoin(v) => to_value(Client::VoiceJoin(v)).ok()?,
            Msg::VoiceLeave(v) => to_value(Client::VoiceLeave(v)).ok()?,
            Msg::VoiceAudio(v) => to_value(Client::VoiceAudio(v)).ok()?,
            Msg::VoiceStage(v) => to_value(Client::VoiceStage(v)).ok()?,
            Msg::RtcSignal(v) => to_value(Client::RtcSignal(v)).ok()?,
        };
        let command = Self {
            channel: wire.channel,
            msg,
        };
        (command.valid() && serde_json::to_vec(&command).ok()?.len() <= FRAME)
            .then_some((format, command))
    }
}

/// Return the wire bytes and their cost when delivered over the internal bus.
pub fn encode_event(
    format: Payload,
    value: &Value,
    media: fn(&Value) -> Option<Vec<u8>>,
) -> Option<(Vec<u8>, usize)> {
    let projected = serde_json::to_vec(value).ok()?;
    let cost = projected.len();
    if cost > FRAME {
        return None;
    }
    if format == Payload::Json {
        return Some((projected, cost));
    }
    let channel_id = value["channel_id"].as_i64()?;
    if !scoped(channel_id, value) {
        return None;
    }
    let event = match value["type"].as_str()? {
        "changed" => Event::Changed(RelayChanged {
            head: value["head"].as_i64(),
        }),
        "resync" => Event::Resync(Empty {}),
        "presence" => Event::Presence(RelayPresence {
            server: value["server"].as_str()?.to_owned(),
            online_count: serde_json::from_value(value.get("online_count")?.clone()).ok()?,
        }),
        "voice_sfu" => Event::VoiceSfu(pb::decode(&media(value)?, FRAME).ok()?),
        _ => match Server::deserialize(value).ok()? {
            Server::Typing(v) => Event::Typing(v),
            Server::VoiceState(v) => Event::VoiceState(v),
            Server::VoiceMuted(v) => Event::VoiceMuted(v),
            Server::VoiceAudio(v) => Event::VoiceAudio(v),
            Server::VoiceStage(v) => Event::VoiceStage(v),
            Server::VoiceEnded(v) => Event::VoiceEnded(v),
            Server::RtcSignal(v) => Event::RtcSignal(v),
            _ => return None,
        },
    };
    let wire = RelayEvent {
        channel_id,
        event: Some(event),
    };
    if wire.encoded_len() > FRAME {
        return Some((projected, cost));
    }
    Some((wire.encode_to_vec(), cost.max(wire.encoded_len())))
}

pub fn decode_event(bytes: &[u8], media: fn(&[u8]) -> Option<Value>) -> Option<(Value, usize)> {
    if bytes.len() > FRAME {
        return None;
    }
    if Payload::detect(bytes) == Payload::Json {
        return Some((serde_json::from_slice(bytes).ok()?, bytes.len()));
    }
    let wire = RelayEvent::decode(bytes).ok()?;
    let channel = wire.channel_id;
    let value = match wire.event? {
        Event::Changed(v) => {
            let mut value = json!({"type":"changed","channel_id":channel});
            if let Some(head) = v.head {
                value["head"] = head.into();
            }
            value
        }
        Event::Resync(_) => json!({"type":"resync","channel_id":channel}),
        Event::Presence(v) => json!({"type":"presence","channel_id":channel,
            "server":v.server,"online_count":v.online_count}),
        Event::VoiceSfu(v) => media(&v.encode_to_vec())?,
        Event::Typing(v) => to_value(Server::Typing(v)).ok()?,
        Event::VoiceState(v) => to_value(Server::VoiceState(v)).ok()?,
        Event::VoiceMuted(v) => to_value(Server::VoiceMuted(v)).ok()?,
        Event::VoiceAudio(v) => to_value(Server::VoiceAudio(v)).ok()?,
        Event::VoiceStage(v) => to_value(Server::VoiceStage(v)).ok()?,
        Event::VoiceEnded(v) => to_value(Server::VoiceEnded(v)).ok()?,
        Event::RtcSignal(v) => to_value(Server::RtcSignal(v)).ok()?,
    };
    if !scoped(channel, &value) || value["channel_id"].as_i64() != Some(channel) {
        return None;
    }
    let cost = bytes.len().max(serde_json::to_vec(&value).ok()?.len());
    (cost <= FRAME).then_some((value, cost))
}

/// A delayed hint still tells a recipient to re-read history. Never replay
/// stale voice signalling, typing or rosters after a transport outage.
pub fn refresh_hint(bytes: &[u8]) -> bool {
    match Payload::detect(bytes) {
        Payload::Json => serde_json::from_slice::<Value>(bytes)
            .is_ok_and(|v| matches!(v["type"].as_str(), Some("changed" | "resync"))),
        Payload::Protobuf => pb::decode::<RelayEvent>(bytes, FRAME)
            .is_ok_and(|v| matches!(v.event, Some(Event::Changed(_) | Event::Resync(_)))),
    }
}
