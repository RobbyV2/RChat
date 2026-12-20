//! Which records are sealed and how they are indexed. Only the host's vault uses the device
//! key. The same record framing serves the WebCrypto and native vaults.

use crate::host::{Local, Rng, Vault};
use crate::proto::bytes::hex;
use rchat_crypto::hash::{Hash, hmac};
use rchat_crypto::record::{self, Header, Version};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub async fn seal(
    vault: &impl Vault,
    rng: &impl Rng,
    store: &str,
    key: &str,
    room: &str,
    plain: Vec<u8>,
) -> Result<Vec<u8>, Local> {
    let key_id = vault.current().await?;
    let nonce = rng.bytes();
    let sealed = vault
        .seal(key_id, nonce, record::device_aad(store, key, room), plain)
        .await?;
    record::frame(
        Header {
            version: Version::Device,
            key_id,
        },
        &nonce,
        &sealed,
    )
    .map_err(|_| Local::new("invalid device record"))
}

pub async fn open(
    vault: &impl Vault,
    store: &str,
    key: &str,
    room: &str,
    bytes: &[u8],
) -> Result<Option<Vec<u8>>, Local> {
    let Ok(parts) = record::parts(bytes) else {
        return Ok(None);
    };
    if parts.header.version != Version::Device {
        return Ok(None);
    }
    let nonce = parts
        .nonce
        .try_into()
        .map_err(|_| Local::new("invalid device nonce"))?;
    vault
        .open(
            parts.header.key_id,
            nonce,
            record::device_aad(store, key, room),
            parts.sealed.to_vec(),
        )
        .await
}

/// Word and prefix lengths use UTF-16 code units, with cuts only between code points.
pub fn search_row(key: &[u8], id: u32, room: &str, word: &str) -> String {
    let mac = hmac(
        Hash::Sha256,
        key,
        &[room.as_bytes(), b"\0", word.as_bytes()],
    );
    format!("#{id}.{}", hex(&mac[..16]))
}

pub fn search_rows(key: &[u8], id: u32, room: &str, word: &str, exact: usize) -> Vec<String> {
    let mut units = 0;
    let mut rows = Vec::new();
    for (i, c) in word.char_indices() {
        units += c.len_utf16();
        if units > exact {
            rows.push(search_row(key, id, room, &word[..i + c.len_utf8()]));
        }
    }
    if rows.is_empty() {
        rows.push(search_row(key, id, room, word));
    }
    rows
}

/// Local switch state, independent of which opaque key handles the host currently has.
#[derive(Default)]
pub struct Policy {
    all: bool,
    rooms: BTreeSet<String>,
}

impl Policy {
    pub fn new(all: bool, rooms: Vec<String>) -> Self {
        Self {
            all,
            rooms: rooms.into_iter().collect(),
        }
    }
    pub fn all(&self) -> bool {
        self.all
    }
    pub fn room(&self, id: &str) -> bool {
        self.rooms.contains(id)
    }
    pub fn set_all(&mut self, on: bool) {
        self.all = on;
    }
    pub fn set_room(&mut self, room: &str, on: bool) {
        if on {
            self.rooms.insert(room.to_owned());
        } else {
            self.rooms.remove(room);
        }
    }
    pub fn rooms(&self) -> Vec<&str> {
        let mut rooms: Vec<_> = self.rooms.iter().map(String::as_str).collect();
        rooms.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
        rooms
    }
    /// A record already read from sealed storage stays sealed when the room switch is off.
    pub fn writes_sealed(&self, room: &str, available: bool, was_sealed: bool) -> bool {
        available && (was_sealed || self.all || self.room(room))
    }
    /// None means look up the file's live references and check the room of each.
    pub fn file_sealed(&self, available: bool, room: Option<&str>) -> Option<bool> {
        if !available {
            return Some(false);
        }
        if self.all || room.is_some_and(|s| self.room(s)) {
            return Some(true);
        }
        self.rooms.is_empty().then_some(false)
    }
}

/// The record key used when sealing, opening and rekeying a stored block.
pub fn part_key(root: &str, block: u32) -> String {
    format!("{root}/{block}")
}

/// A phase ends only after its final page has committed. The caller keeps the last key
/// unchanged across the boundary, including compound keys of file blocks.
#[derive(Clone, Copy)]
pub enum Job {
    Earlier,
    Rekey,
}

impl Job {
    pub const BATCH: usize = 200;

    fn phases(self) -> &'static [&'static str] {
        match self {
            Self::Earlier => &["events", "search", "files", "done"],
            Self::Rekey => &["renew", "events", "search", "parts", "inbox", "done"],
        }
    }

    pub fn phase(self, current: &str, advance: bool) -> Option<&'static str> {
        let phases = self.phases();
        let Some(i) = phases.iter().position(|p| *p == current) else {
            return matches!(self, Self::Earlier).then_some("events");
        };
        Some(
            phases
                .get(i + usize::from(advance))
                .copied()
                .unwrap_or("done"),
        )
    }
}

/// Build the fields a server retains after the device loses its key. The host supplies the
/// previously joined members in their cached order and removes the sealed rows atomically.
pub fn resync(kept: &Value, joined: Vec<String>, now: f64) -> Value {
    let from: Vec<_> = joined.into_iter().take(32).collect();
    let mut out = json!({"kind":"server", "joining":{"at":now, "via":"resync", "from":from}});
    for field in ["name", "since", "prev", "next"] {
        if let Some(v) = kept.get(field) {
            out[field] = v.clone();
        }
    }
    out
}
