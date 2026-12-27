//! Ephemeral SFU control traffic. No bearer, media datagrams, arbitrary
//! destination or client-selected session id crosses this boundary.
use super::{Binding, Refusal, SfuTarget, Sid};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Open {
    pub handle: String,
    pub uid: i64,
    pub target: SfuTarget,
    pub offer: String,
    pub subscriptions: bool,
}

#[derive(Serialize, Deserialize)]
pub(in crate::sfu::signal) enum Control {
    Answer(String),
    Offer(String, Vec<Binding>),
    Layers {
        last: Option<Value>,
        rest: Option<Value>,
        want: Option<Value>,
    },
    Refresh,
    Leave,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Refusal")]
enum Denied {
    NotFound,
    CallFull,
    Full,
    TooMany,
    BadOffer,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Joined(Sid, String),
    Rejected(#[serde(with = "Denied")] Refusal),
    Event(String),
    Refreshed,
    Left,
}

#[derive(Serialize, Deserialize)]
pub(super) enum Body {
    Open(Open),
    Command(Control),
    Response(Reply),
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Packet {
    pub from: u32,
    pub seat: String,
    pub seq: u64,
    pub at: i64,
    pub body: Body,
}

impl Packet {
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
