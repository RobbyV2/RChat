//! Approving a new device of the account: what the pending device shows in its QR, and the
//! bundle an approved device seals to it with the account's key.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::runs::EpochsItem;
use crate::codec::{self, lp};

/// What a pending device's QR names: its account, its id, a hash of its keys and the code an
/// approving device must send back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApproveQr {
    pub username: String,
    pub device_id: String,
    /// The hash of the device's keys (`keys_hash`), base64url.
    pub keys: String,
    pub code: String,
}

/// What a pending device's QR names its keys by, as they are too long for one: SHA-256 over
/// `lp("rchat approve keys v1") || lp(signature_pub) || lp(history_pub)`, base64url.
pub fn keys_hash(signature_pub: &str, history_pub: &str) -> Option<String> {
    let sig = codec::unb64u(signature_pub)?;
    let history = codec::unb64u(history_pub)?;
    let mut input = Vec::new();
    lp(&mut input, b"rchat approve keys v1").ok()?;
    lp(&mut input, &sig).ok()?;
    lp(&mut input, &history).ok()?;
    Some(codec::b64u(&Sha256::digest(&input)))
}

fn b64u_of_len(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn qr_username(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|c| c.is_ascii_graphic() && !c.is_ascii_uppercase() && c != b'|' && c != b':')
}

impl ApproveQr {
    /// The text of the QR.
    pub fn text(&self) -> String {
        [
            "rchat-approve",
            "2",
            &self.username,
            &self.device_id,
            &self.keys,
            &self.code,
        ]
        .join(":")
    }

    pub fn parse(text: &str) -> Option<ApproveQr> {
        let parts: Vec<&str> = text.trim().split(':').collect();
        let [tag, v, username, device_id, keys, code] = parts.as_slice() else {
            return None;
        };
        let device = device_id.len() == 32
            && device_id
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        let shaped = *tag == "rchat-approve"
            && *v == "2"
            && qr_username(username)
            && device
            && b64u_of_len(keys, 43)
            && b64u_of_len(code, 22);
        shaped.then(|| ApproveQr {
            username: (*username).to_owned(),
            device_id: (*device_id).to_owned(),
            keys: (*keys).to_owned(),
            code: (*code).to_owned(),
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemsKey {
    pub version: i64,
    /// base64url
    pub key: String,
}

/// What an approved device leaves a pending one, sealed to its history key: the account's
/// identity key, the backup's keys, the trust records, and, when the account has no backup to
/// restore them from, the newest epochs it read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bundle {
    pub v: i64,
    pub code: String,
    pub identity_sk: String,
    pub identity_seq: i64,
    pub items_keys: Vec<ItemsKey>,
    #[serde(default)]
    pub backup_version: Option<i64>,
    #[serde(default)]
    pub phrase_pub: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust: Option<Vec<serde_json::Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<Vec<serde_json::Value>>,
}

/// Most list entries a received bundle may carry.
const LIST_MAX: usize = 10_000;

impl Bundle {
    /// The bytes of a bundle as a bundle of this version; `None` for anything else.
    pub fn read(plain: &[u8]) -> Option<Bundle> {
        let b: Bundle = serde_json::from_slice(plain).ok()?;
        let lists = [&b.trust, &b.history]
            .into_iter()
            .flatten()
            .all(|l| l.len() <= LIST_MAX);
        (b.v == 1 && lists).then_some(b)
    }

    /// The runs the bundle carries; the ones that do not read are left out.
    pub fn runs(&self) -> Vec<EpochsItem> {
        self.history
            .iter()
            .flatten()
            .filter_map(EpochsItem::read)
            .collect()
    }
}

/// The most an approval bundle carries of the approving device's epochs, as JSON text, when
/// the account has no key backup to restore them from.
pub const HISTORY_MAX: usize = 48 * 1024;

/// The newest runs, newest first by the start of their last epoch, up to `HISTORY_MAX` of JSON.
pub fn history_of(mut runs: Vec<EpochsItem>) -> Vec<EpochsItem> {
    let last_start = |r: &EpochsItem| r.epochs.last().map_or(0, |e| e.start);
    runs.sort_by_key(|r| std::cmp::Reverse(last_start(r)));
    let mut size = 0;
    let mut out = Vec::new();
    for r in runs {
        size += serde_json::to_string(&r).map_or(usize::MAX, |t| t.encode_utf16().count());
        if size > HISTORY_MAX {
            break;
        }
        out.push(r);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "000102030405060708090a0b0c0d0e0f";

    #[test]
    fn the_qr_round_trips_and_refuses_other_text() {
        let q = ApproveQr {
            username: "alice".into(),
            device_id: ID.into(),
            keys: "k".repeat(43),
            code: "c".repeat(22),
        };
        assert_eq!(
            ApproveQr::parse(&format!(" {} ", q.text())),
            Some(q.clone())
        );
        for bad in [
            q.text().replace("rchat-approve:2", "rchat-approve:1"),
            q.text().replace("alice", "Alice"),
            q.text().replace(ID, &ID.to_uppercase()),
            format!("{}:x", q.text()),
            q.text().replace(&"c".repeat(22), &"c".repeat(21)),
        ] {
            assert_eq!(ApproveQr::parse(&bad), None, "{bad}");
        }
    }
}
