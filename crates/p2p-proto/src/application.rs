//! Application protocol inside the authenticated peer and bulk channels.
//! The existing records and admission checks operate on `Value`s. Only the
//! transport adapts them to generated messages. Signed records retain the
//! precise canonical bytes over which the device signs or computes its id.

use crate::{
    bytes::{b64u, from_b64u},
    canonical::{canonical_bytes, int_at_least, parse_canonical_bytes},
    frames::{self, FrameError, MESSAGE_MAX},
};
use prost::Message;
use rchat_fed::pb::p2p::{self as pb, peer_frame::Body};
use serde_json::{Map, Value};
use std::collections::HashMap;

const CAP: &str = "pb1";

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Legacy,
    Protobuf,
}

impl Format {
    /// Only the encrypted, admitted hello can select the format, never an
    /// outer transport flag or a capability on an individual room link.
    pub fn advertises(hello: &Value) -> bool {
        hello["t"] == "hello"
            && frames::read_caps(hello.get("caps"))
                .is_some_and(|caps| caps.iter().any(|s| s == CAP))
    }

    pub fn advertise(hello: &mut Value) -> bool {
        if Self::advertises(hello) {
            return true;
        }
        let Some(mut caps) = frames::read_caps(hello.get("caps")) else {
            return false;
        };
        if caps.len() >= frames::CAPS_MAX || hello["t"] != "hello" {
            return false;
        }
        caps.push(CAP.into());
        hello["caps"] = Value::from(caps);
        true
    }

    pub fn encode(self, msg: &Value) -> Result<Vec<u8>, FrameError> {
        let bytes = match self {
            Self::Protobuf => {
                let Some(body) = encode_body(msg)? else {
                    // Keep host-defined extensions interoperable with the page.
                    return Self::Legacy.encode(msg);
                };
                pb::PeerFrame { body: Some(body) }.encode_to_vec()
            }
            Self::Legacy => {
                if !msg["t"]
                    .as_str()
                    .is_some_and(|t| t.encode_utf16().count() <= 32)
                {
                    return Err(FrameError::NoType);
                }
                serde_json::to_vec(msg).map_err(|_| FrameError::NotJson)?
            }
        };
        if bytes.len() > MESSAGE_MAX {
            return Err(FrameError::MessageTooLarge);
        }
        Ok(bytes)
    }

    /// A future oneof case is skipped at the ordinary session rate.
    pub fn decode(self, bytes: &[u8]) -> Result<Option<Value>, FrameError> {
        if bytes.len() > MESSAGE_MAX {
            return Err(FrameError::MessageTooLarge);
        }
        // An extension can keep its original JSON object. Its leading '{'
        // cannot be the tag of any length-delimited oneof case. A failed
        // Protobuf decode never retries another format.
        if self == Self::Legacy || bytes.first() == Some(&b'{') {
            return frames::decode_message(bytes).map(Some);
        }
        check_frame(bytes).ok_or(FrameError::BadProtobuf)?;
        let frame = pb::PeerFrame::decode(bytes).map_err(|_| FrameError::BadProtobuf)?;
        frame
            .body
            .map(|body| decode_body(body).ok_or(FrameError::BadProtobuf))
            .transpose()
    }
}

// Bound repeated allocations before prost constructs any vectors. In
// particular, many empty embedded messages could otherwise expand a single
// 1 MiB frame into hundreds of thousands of records. The largest page of
// hashes is 4096 entries. The application enforces its tighter per-link limits.
fn check_frame(mut wire: &[u8]) -> Option<()> {
    use prost::encoding::{WireType, decode_key, decode_varint};
    let (case, kind) = decode_key(&mut wire).ok()?;
    if kind != WireType::LengthDelimited
        || usize::try_from(decode_varint(&mut wire).ok()?).ok()? != wire.len()
    {
        return None;
    }
    let mut budget = 8192;
    check_fields(wire, Container::Body(case), &mut budget)
}

#[derive(Clone, Copy)]
enum Container {
    Body(u32),
    LetterBundle,
    IdRange,
    BlobMetadata,
    AnswerEntry,
    List,
}

fn check_fields(mut wire: &[u8], parent: Container, budget: &mut usize) -> Option<()> {
    use Container::*;
    use prost::encoding::{DecodeContext, WireType, decode_key, decode_varint, skip_field};
    while !wire.is_empty() {
        let (tag, kind) = decode_key(&mut wire).ok()?;
        // Count list elements in the envelope and in nested list wrappers.
        // Other fields are bounded by the frame length and skipped in place.
        if matches!(
            (parent, tag),
            (Body(8 | 39), 1 | 2)
                | (Body(12 | 13 | 15 | 38 | 40 | 41), 1)
                | (Body(21 | 32 | 42..=44 | 47 | 48 | 55), 2)
                | (Body(17 | 28), 3 | 4)
                | (
                    Body(18 | 19 | 23 | 24 | 29 | 30 | 34 | 35 | 48 | 61 | 64 | 85 | 86),
                    3
                )
                | (Body(50) | LetterBundle, 5)
                | (BlobMetadata, 3)
                | (List, 1)
        ) {
            *budget = budget.checked_sub(1)?;
        }
        let child = match (parent, tag) {
            (Body(14), 1) => LetterBundle,
            (LetterBundle, 7) | (Body(16 | 27), 2 | 5..=10) | (Body(21 | 32), 3..=5) => List,
            (Body(23 | 24 | 34 | 35), 3) => IdRange,
            (IdRange, 4) | (Body(38), 2) | (Body(39), 3) | (Body(57), 5) | (Body(59), 6) => List,
            (Body(48), 3) => BlobMetadata,
            (BlobMetadata, 4) | (Body(87), 3) | (Body(86), 4) => List,
            (Body(86), 3) => AnswerEntry,
            (AnswerEntry, 2) => List,
            _ => {
                skip_field(kind, tag, &mut wire, DecodeContext::default()).ok()?;
                continue;
            }
        };
        if kind != WireType::LengthDelimited {
            return None;
        }
        let size = usize::try_from(decode_varint(&mut wire).ok()?).ok()?;
        let (nested, rest) = wire.split_at_checked(size)?;
        check_fields(nested, child, budget)?;
        wire = rest;
    }
    Some(())
}

trait Field: Sized {
    fn take(value: &Value) -> Option<Self>;
    fn give(self) -> Option<Value>;
}

impl Field for String {
    fn take(value: &Value) -> Option<Self> {
        Some(value.as_str()?.into())
    }
    fn give(self) -> Option<Value> {
        Some(self.into())
    }
}

impl Field for bool {
    fn take(value: &Value) -> Option<Self> {
        value.as_bool()
    }
    fn give(self) -> Option<Value> {
        Some(self.into())
    }
}

impl Field for u32 {
    fn take(value: &Value) -> Option<Self> {
        int_at_least(value, 0)?.try_into().ok()
    }
    fn give(self) -> Option<Value> {
        Some(self.into())
    }
}

impl Field for u64 {
    fn take(value: &Value) -> Option<Self> {
        int_at_least(value, 0)?.try_into().ok()
    }
    fn give(self) -> Option<Value> {
        (self <= frames::COUNTER_MAX).then(|| self.into())
    }
}

impl Field for Vec<u8> {
    fn take(value: &Value) -> Option<Self> {
        from_b64u(value.as_str()?)
    }
    fn give(self) -> Option<Value> {
        Some(b64u(&self).into())
    }
}

impl<T: Field> Field for Option<T> {
    fn take(value: &Value) -> Option<Self> {
        if value.is_null() {
            Some(None)
        } else {
            Some(Some(T::take(value)?))
        }
    }
    fn give(self) -> Option<Value> {
        match self {
            Some(value) => value.give(),
            None => Some(Value::Null),
        }
    }
}

impl<T: Field> Field for Vec<T> {
    fn take(value: &Value) -> Option<Self> {
        value.as_array()?.iter().map(T::take).collect()
    }
    fn give(self) -> Option<Value> {
        self.into_iter()
            .map(Field::give)
            .collect::<Option<Vec<_>>>()
            .map(Value::Array)
    }
}

impl<T: Field> Field for HashMap<String, T> {
    fn take(value: &Value) -> Option<Self> {
        value
            .as_object()?
            .iter()
            .map(|(k, v)| Some((k.clone(), T::take(v)?)))
            .collect()
    }
    fn give(self) -> Option<Value> {
        self.into_iter()
            .map(|(k, v)| Some((k, v.give()?)))
            .collect::<Option<Map<_, _>>>()
            .map(Value::Object)
    }
}

impl Field for pb::CanonicalRecord {
    fn take(value: &Value) -> Option<Self> {
        Some(Self {
            preimage: canonical_bytes(value)?,
        })
    }
    fn give(self) -> Option<Value> {
        parse_canonical_bytes(&self.preimage)
    }
}

impl Field for pb::Cosignature {
    fn take(value: &Value) -> Option<Self> {
        if value.is_string() {
            Some(Self {
                signature: Field::take(value)?,
                identity_key: None,
            })
        } else {
            Some(Self {
                signature: Field::take(&value["s"])?,
                identity_key: Some(Field::take(&value["k"])?),
            })
        }
    }
    fn give(self) -> Option<Value> {
        let s = self.signature.give()?;
        match self.identity_key {
            Some(key) => Some(serde_json::json!({"s":s,"k":key.give()?})),
            None => Some(s),
        }
    }
}

// RecipientField is the sole enum. Unknown values must never fall through to
// an addressed recipient or a BCC pass.
impl Field for i32 {
    fn take(value: &Value) -> Option<Self> {
        use pb::RecipientField::*;
        Some(match value.as_str()? {
            "to" => To,
            "cc" => Cc,
            "bcc" => Bcc,
            _ => return None,
        } as i32)
    }
    fn give(self) -> Option<Value> {
        use pb::RecipientField::*;
        Some(
            match pb::RecipientField::try_from(self).ok()? {
                To => "to",
                Cc => "cc",
                Bcc => "bcc",
                Unspecified => return None,
            }
            .into(),
        )
    }
}

macro_rules! wrapper {
    ($name:ident, $field:ident) => {
        impl Field for pb::$name {
            fn take(value: &Value) -> Option<Self> {
                Some(Self {
                    $field: Field::take(value)?,
                })
            }
            fn give(self) -> Option<Value> {
                self.$field.give()
            }
        }
    };
}

wrapper!(TextList, values);
wrapper!(ByteList, values);
wrapper!(Application, fields);

macro_rules! tuple {
    ($name:ident { $($field:ident),+ }) => {
        impl Field for pb::$name {
            fn take(value: &Value) -> Option<Self> {
                let [$($field),+] = value.as_array()?.as_slice() else { return None; };
                Some(Self { $($field: Field::take($field)?),+ })
            }
            fn give(self) -> Option<Value> { Some(Value::Array(vec![$(self.$field.give()?),+])) }
        }
    };
}

tuple!(PictureFile { hash, size });
tuple!(PresenceEntry {
    identity,
    age,
    hops
});
tuple!(SignedClaim {
    identity,
    age,
    hops,
    stamp,
    device,
    signature
});

macro_rules! key {
    ($field:ident) => {
        stringify!($field)
    };
    ($field:ident => $key:literal) => {
        $key
    };
}

// Use generated field types for both directions. A missing optional is
// omitted, except where a handler explicitly distinguishes null from absent.
macro_rules! record {
    ($name:ident { $($field:ident $(=> $key:literal)?),+ } $(, null: $($null:literal),+)?) => {
        impl Field for pb::$name {
            fn take(value: &Value) -> Option<Self> {
                value.as_object()?;
                Some(Self { $($field: Field::take(&value[key!($field $(=> $key)?)])?),+ })
            }
            fn give(self) -> Option<Value> {
                let mut out = Map::new();
                $($(out.insert($null.into(), Value::Null);)+)?
                $(
                    let value = self.$field.give()?;
                    if !value.is_null() {
                        out.insert(key!($field $(=> $key)?).into(), value);
                    }
                )+
                Some(Value::Object(out))
            }
        }
    };
}

impl Field for pb::Empty {
    fn take(_: &Value) -> Option<Self> {
        Some(Self {})
    }
    fn give(self) -> Option<Value> {
        Some(Value::Object(Map::new()))
    }
}

record!(Rekey { handshake => "h" });
record!(Picture { small => "s", large => "l", animation => "a" });
record!(Profile { profile, binding, picture => "pic", reply_preference => "rpref" });
record!(Devices { certificates => "certs", revocations => "revs" });
record!(Verification { nonce => "n" });
record!(Sas { transaction => "txn", step => "f" });
record!(SasStep { kind, transaction => "txn", from_device, commit, responder_key => "B_eph_pub", initiator_key => "A_eph_pub", account_mac => "aek", device_mac => "device", reason });
record!(Wake { route });
record!(LetterHave { digest });
record!(LetterWant { ids });
record!(LetterAck { ids, unsupported });
record!(LetterPush { bundle });
record!(LetterBundle { id, to, via, start, objects, more, snapshots, snapshot_start => "snapshotStart", snapshot_more => "snapshotMore", carrier });
record!(SignedEvent { core => "ev", content => "c", device_signature => "sig", identity_signature => "isig", identity_key => "ikh" }, null: "c");
record!(Heads { room, caps, ask, digest => "hd", heads, state, heads_added => "ha", heads_removed => "hr", state_added => "sa", state_removed => "sr" });
record!(Want { room, rid, from, have, limit, have_filter => "hf", state, bulk });
record!(Get { room, rid, ids });
record!(Events { room, rid, events => "evs", more, denied });
record!(Push { room, event => "ev" });
record!(Ack {
    room,
    ids,
    drop,
    full,
    later
});
record!(Typing { room, on, thread });
record!(Ranges { room, rid, ranges });
record!(IdRange { lo, hi, fingerprint => "fp", ids }, null: "hi");
record!(CheckpointRequestPart { room, at });
record!(CheckpointPart { room, at, count => "n", data });
record!(Links { rooms, caps });
record!(LinkAnswer { rooms, busy, caps });
record!(Rooms { rooms });
record!(Presence { room, online => "on" });
record!(PresenceDelta { room, online => "on" });
record!(SignedPresence { room, online => "on" });
record!(ChannelTyping { room, channel => "ch", root, on, identity => "ik" });
record!(BlobHas { rid, hashes => "hs" });
record!(BlobHasAnswer {
    rid,
    have,
    metas,
    credit
});
record!(BlobMetadata { hash => "h", size, blocks, pictures });
record!(BlobMeta { rid, hash => "h", from });
record!(BlobMetaAnswer { rid, hash => "h", size, from, blocks, more, credit });
record!(BlobBlock { hash => "h", block });
record!(BlobRefusal { rid, hash => "h", block, reason => "why" });
record!(ReadPosts { request, id, before, image }, null: "id", "before");
record!(PostPage { request, items, next, thumbnail }, null: "next");
record!(Post { author, id, body, audience, created, edited, image }, null: "edited");
record!(PostImage { id, mime => "type", size, width, height });
record!(Call {
    room,
    id,
    op,
    video,
    relays
});
record!(Rtc { to, target, call, payload, guest => "g" });
record!(RtcTarget { room => "p2pRoom", channel => "ch" });
record!(RtcPayload { description, candidate, muted, cam, screen, restart, sid, rsid, preview, sources, watch, frame_key => "fk" });
record!(Description { kind => "type", sdp });
record!(Candidate { candidate, sdp_mid => "sdpMid", sdp_mline_index => "sdpMLineIndex", username_fragment => "usernameFragment" });
record!(Sources { camera, screen }, null: "camera", "screen");
record!(FrameKey { id, key => "k" });
record!(Voice { room, channel => "ch", on, stamp => "n", video, relays, identity => "ik", device => "dk", signature => "sig", audio => "aud", visual => "vid", seat, sfu });
record!(VoiceAudio { muted => "m", deafened => "d", signature => "sig" });
record!(VoiceVideo { camera => "c", screen => "s", signature => "sig" });
record!(VoiceSeat { joined, signature => "sig" });
record!(VoiceSfu { host, rid, sid, signature => "sig" });
record!(VoiceRefusal { room, channel => "ch", relays });
record!(Guest { room, channel => "ch", guest => "g", on, stamp => "n", hushed => "h" });
record!(VoiceKey { room, channel => "ch", id, key => "k" });
record!(Stage { room, channel => "ch", records => "recs" });
record!(StageRecord { record => "rec", device => "dk", signature => "sig" });
record!(Present { room, channel => "ch", identity => "ik", sid, device => "dk", stamp => "n", hand, digest => "dg", signature => "sig" });
record!(StagePull { room, channel => "ch", sid });
record!(Accept { room, channel => "ch", identity => "ik", sid, device => "dk", stamp => "n", invitation => "inv", signature => "sig" });
record!(Room { room });
record!(Redeem {
    room,
    code,
    secret,
    profile
});
record!(Join { room, profile, password_key => "pw" });
record!(PasswordSettings { salt, memory => "m", iterations => "t", parallelism => "p" });
record!(Admission { room, ok, why, event => "ev", password => "pw" });
record!(Invite { room, name, picture => "pic", event => "ev" });
record!(Bundle { room, genesis => "g" });
record!(Certificate { device_certificate => "dcert" });
record!(BundleAnswer { room, ok, bundle => "b" });
record!(TransferAnswer { room, ok, successor => "g" });
record!(Cosign { room, successor => "g", genesis });
record!(CosignAnswer { room, ok, signature => "sig" });
record!(Warning { room, id, reason });
record!(WarningAck { room, id });
record!(Report {
    room,
    id,
    form,
    reason,
    note,
    about,
    auto,
    aid,
    via
});
record!(ReportSubject { kind, id, channel => "ch", identity => "ik" });
record!(ReportSource { auto });
record!(ReportAnswer { room, id, ok });
record!(WidgetLink { frame, id, key });
record!(WidgetKeys { room, ok, frames });
record!(Onboarding { room, version => "v", answers, application });
record!(OnboardingAnswer { room, ok, left });

macro_rules! messages {
    ($($name:literal => $case:ident,)+) => {
        fn encode_body(value: &Value) -> Result<Option<Body>, FrameError> {
            Ok(Some(match value["t"].as_str().ok_or(FrameError::NoType)? {
                $($name => Body::$case(Field::take(value).ok_or(FrameError::BadProtobuf)?),)+
                _ => return Ok(None),
            }))
        }
        fn decode_body(body: Body) -> Option<Value> {
            let (kind, mut value) = match body {
                $(Body::$case(message) => ($name, message.give()?),)+
            };
            value["t"] = kind.into();
            Some(value)
        }
        #[cfg(test)]
        const TYPES: &[&str] = &[$($name,)+];
    };
}

messages! {
    "ping" => Ping,
    "pong" => Pong,
    "bye" => Bye,
    "rk1" => Rk1,
    "rk2" => Rk2,
    "rk3" => Rk3,
    "profile" => Profile,
    "yours" => Yours,
    "verified" => Verified,
    "sas" => Sas,
    "peer_wake_route" => PeerWakeRoute,
    "letter_have" => LetterHave,
    "letter_want" => LetterWant,
    "letter_push" => LetterPush,
    "letter_ack" => LetterAck,
    "heads" => Heads,
    "want" => Want,
    "get" => Get,
    "events" => Events,
    "push" => Push,
    "ack" => Ack,
    "typing" => Typing,
    "rs" => Rs,
    "rsa" => Rsa,
    "cpq" => Cpq,
    "cp" => Cp,
    "sheads" => Sheads,
    "swant" => Swant,
    "sget" => Sget,
    "sevents" => Sevents,
    "spush" => Spush,
    "sack" => Sack,
    "styping" => Styping,
    "srs" => Srs,
    "srsa" => Srsa,
    "scpq" => Scpq,
    "scp" => Scp,
    "grlink" => Grlink,
    "grlink_ok" => GrlinkOk,
    "grlink_drop" => GrlinkDrop,
    "ghide" => Ghide,
    "gpresence" => Gpresence,
    "gpd" => Gpd,
    "gps" => Gps,
    "gtyping" => Gtyping,
    "ttyping" => Ttyping,
    "blob_has" => BlobHas,
    "blob_has_ok" => BlobHasOk,
    "blob_meta" => BlobMeta,
    "blob_meta_ok" => BlobMetaOk,
    "blob_get" => BlobGet,
    "blob_cancel" => BlobCancel,
    "blob_no" => BlobNo,
    "posts_read" => PostsRead,
    "posts_page" => PostsPage,
    "posts_changed" => PostsChanged,
    "call" => Call,
    "rtc" => Rtc,
    "gvoice" => Gvoice,
    "gvrtc" => Gvrtc,
    "gvrefuse" => Gvrefuse,
    "gvguest" => Gvguest,
    "gvkey" => Gvkey,
    "gstage" => Gstage,
    "gpresent" => Gpresent,
    "gpull" => Gpull,
    "gaccept" => Gaccept,
    "gredeem" => Gredeem,
    "gredeemed" => Gredeemed,
    "gjoin" => Gjoin,
    "gjoined" => Gjoined,
    "ginvite" => Ginvite,
    "gmember" => Gmember,
    "gbundle" => Gbundle,
    "gbundled" => Gbundled,
    "gxfer" => Gxfer,
    "gxfered" => Gxfered,
    "gcosign" => Gcosign,
    "gcosigned" => Gcosigned,
    "gwarn" => Gwarn,
    "gwarned" => Gwarned,
    "greport" => Greport,
    "greported" => Greported,
    "wbkey" => Wbkey,
    "wbkeyed" => Wbkeyed,
    "onb_answer" => OnbAnswer,
    "onb_answered" => OnbAnswered,
}

#[cfg(test)]
mod tests;
