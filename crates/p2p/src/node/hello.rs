//! What a node may disclose in a hello, and what it accepts about another identity.
//! Only public records enter here. Private keys stay with the signer.

use super::contacts::State;
use crate::proto::{canonical::int_of, keys, pictures};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

#[derive(Default, Deserialize)]
pub struct Peer {
    pub state: Option<State>,
    #[serde(default)]
    pub ignored: bool,
    #[serde(default)]
    pub member: bool,
    #[serde(default)]
    pub invited: bool,
    pub intro: Option<String>,
}

impl Peer {
    pub fn relation(&self) -> &'static str {
        match self.state {
            Some(State::Incoming) => "pending",
            Some(State::Mutual) if !self.ignored => "mutual",
            Some(State::Outgoing) if !self.ignored => "request",
            _ => "none",
        }
    }

    pub fn binding(&self) -> bool {
        self.state != Some(State::Blocked)
            && (self.member || self.invited || matches!(self.relation(), "mutual" | "request"))
    }

    pub fn profile(&self, fields: &Value) -> Value {
        let mut msg = json!({"t":"profile","profile":fields["profile"]});
        if self.binding() && fields["binding"].is_string() {
            msg["binding"] = fields["binding"].clone();
        }
        if (self.state == Some(State::Mutual)
            || (self.state != Some(State::Blocked) && self.member))
            && let Some(pic) = pictures::parse_pic(&fields["pic"])
        {
            msg["pic"] = pic.wire();
        }
        if self.state == Some(State::Mutual) && !fields["rpref"].is_null() {
            msg["rpref"] = fields["rpref"].clone();
        }
        msg
    }

    pub fn hello(&self, fields: &Value, max: usize) -> Value {
        if !fields["moved"].is_null() {
            return json!({"t":"hello","v":1,"rel":"none","moved":fields["moved"]});
        }
        let mut msg = json!({"t":"hello","v":1,"rel":self.relation(),"profile":fields["profile"],
            "certs":first(&fields["certs"],max), "revs":last(&fields["revs"],max)});
        if self.binding() && fields["binding"].is_string() {
            msg["binding"] = fields["binding"].clone();
        }
        if self.relation() == "request"
            && let Some(intro) = self.intro.as_deref().filter(|s| !s.is_empty())
        {
            msg["intro"] = intro.into();
        }
        if !fields["succ"].is_null() {
            msg["succ"] = fields["succ"].clone();
        }
        if self.state.is_some() && self.state != Some(State::Blocked) && !fields["yours"].is_null()
        {
            msg["yours"] = fields["yours"].clone();
        }
        msg
    }
}

fn first(list: &Value, max: usize) -> &[Value] {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    &list[..max.min(list.len())]
}

fn last(list: &Value, max: usize) -> &[Value] {
    let list = list.as_array().map_or(&[][..], Vec::as_slice);
    &list[list.len().saturating_sub(max)..]
}

pub fn yours(certs: &Value, revs: &Value, max: usize) -> Value {
    json!({"certs":first(certs,max),"revs":last(revs,max.saturating_mul(2))})
}

fn devices(msg: &Value, ik: &str, max: usize, echoes: bool) -> (Vec<Value>, Vec<Value>) {
    let certs = first(&msg["certs"], max)
        .iter()
        .filter(|c| keys::verify_cert(c, Some(ik)))
        .cloned()
        .collect();
    let cap = if echoes { max.saturating_mul(2) } else { max };
    let revs = first(&msg["revs"], cap)
        .iter()
        .filter(|r| keys::verify_revocation(r, Some(ik)))
        .cloned()
        .collect();
    (certs, revs)
}

pub fn read(msg: &Value, ik: &str, dk: &str, remote_cert: Value, max: usize) -> Option<Value> {
    let rel = match msg["rel"].as_str()? {
        "request" => "request",
        "mutual" => "mutual",
        "none" => "none",
        _ => "pending",
    };
    let (mut certs, revs) = devices(msg, ik, max, false);
    if revs.iter().any(|r| r["dk"] == dk) {
        return None;
    }
    // This certificate was already checked in the handshake.
    if !certs.iter().any(|c| c["dk"] == dk) {
        certs.insert(0, remote_cert);
    }
    let profile = keys::verify_profile(&msg["profile"], Some(ik)).then_some(&msg["profile"]);
    let succ =
        (msg["succ"]["new"] == ik && keys::verify_succession(&msg["succ"])).then_some(&msg["succ"]);
    Some(
        json!({"rel":rel,"asks":matches!(rel,"request"|"mutual"),"certs":certs,
        "revs":revs,"profile":profile,"succ":succ}),
    )
}

pub fn conflict(me: &str, ours: &[Value], certs: &[Value], revs: &[Value]) -> bool {
    let mut moves = HashMap::new();
    let mut revoked = HashSet::new();
    for rev in ours.iter().chain(revs) {
        let Some(dk) = rev["dk"].as_str() else {
            continue;
        };
        revoked.insert(dk);
        if let Some(successor) = rev["successor"].as_str()
            && moves
                .insert(dk, successor)
                .is_some_and(|old| old != successor)
        {
            return true;
        }
    }
    certs
        .iter()
        .filter_map(|c| c["dk"].as_str())
        .any(|dk| dk != me && !revoked.contains(dk))
}

pub fn check_yours(msg: &Value, ik: &str, dk: &str, ours: &[Value], max: usize) -> Value {
    let (certs, revs) = devices(msg, ik, max, true);
    let moved = revs
        .iter()
        .find(|r| r["dk"] == dk && r["successor"].as_str().is_some_and(|next| next != dk));
    json!({"moved":moved,"conflict":moved.is_none() && conflict(dk,ours,&certs,&revs)})
}

pub fn offer_device(
    src: &str,
    to: &str,
    proof: &Value,
    relays: &[String],
    now: f64,
    skew: f64,
) -> Option<String> {
    let ts = int_of(&proof["ts"])?;
    if (now - ts as f64).abs() > skew {
        return None;
    }
    let dk = proof["dk"].as_str()?;
    if !keys::peer_ids(&keys::key_bytes(dk)?)
        .iter()
        .any(|id| id == src)
    {
        return None;
    }
    let body = json!({"from":src,"to":to,"relays":relays,"ts":ts});
    keys::verify_tagged(dk, keys::tag::OFFER, &body, &proof["sig"]).then(|| dk.to_owned())
}

pub fn sas_route(
    start: bool,
    live: bool,
    mutual: bool,
    same_peer: bool,
    same_txn: bool,
) -> &'static str {
    if start {
        if !live && mutual { "start" } else { "ignore" }
    } else if same_peer && same_txn {
        "continue"
    } else {
        "ignore"
    }
}
