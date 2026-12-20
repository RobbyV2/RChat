//! The node of one P2P identity. Transport, socket handles and timers stay on the host.
//! Contacts, session policy, introductions and verification state are shared by all hosts.

pub mod contacts;
pub mod dial;
pub mod hello;

use crate::proto::{bytes::b64u, keys::key_bytes};
use contacts::{Row, State};
use rchat_crypto::hash::{Hash, digest};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

const DM_TAG: &[u8] = b"rchat-p2p-dm1\0";

pub fn room_id(a: &str, b: &str) -> Option<String> {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    Some(b64u(&digest(
        Hash::Sha256,
        &[DM_TAG, &key_bytes(lo)?, &key_bytes(hi)?],
    )))
}

/// Pinned conversations follow this device's pin order. Only mutual contacts may
/// contribute a row. The host applies its locale's name collation and list preferences.
pub fn conversations(me: &str, contacts: &[Row], pins: &[String]) -> Option<Value> {
    let keys: HashSet<_> = pins.iter().collect();
    let mut pinned = HashMap::new();
    let mut rows = Vec::new();
    for (i, c) in contacts.iter().enumerate() {
        if c.state != State::Mutual || c.ignored {
            continue;
        }
        let id = room_id(me, &c.ik)?;
        if keys.contains(&id) {
            pinned.insert(id, i);
        } else {
            rows.push((i, id));
        }
    }
    let pinned: Vec<_> = pins.iter().filter_map(|id| pinned.get(id)).collect();
    Some(json!({"pinned":pinned,"rows":rows}))
}

pub fn pipe_ask(payload: &Value) -> Option<Value> {
    let n = crate::proto::canonical::int_at_least(&payload["n"], 0)?;
    let mut ask = json!({"n":n});
    if payload["kind"] == "bulk" {
        ask["kind"] = "bulk".into();
    }
    Some(ask)
}

#[cfg(test)]
mod tests;
