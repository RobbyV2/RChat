//! What a device keeps, as its storage holds it: one record per name in the meta store, and
//! secrets sealed under a local key, each bound to what it is. The field names are the stored
//! ones; a record of another version reads as absent.

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::host::Sealed;

/// The version every record of this layout carries: it reads only as 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct One;

impl Serialize for One {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(1)
    }
}

impl<'de> Deserialize<'de> for One {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<One, D::Error> {
        match f64::deserialize(d)? {
            1.0 => Ok(One),
            _ => Err(serde::de::Error::custom("a record of another version")),
        }
    }
}

/// Names of the meta store's records.
pub mod meta {
    pub const DEVICE: &str = "device";
    pub const APPLICATIONS: &str = "application chats";
    pub const APPLICATION_OWNER: &str = "application owner";
    pub const IDENTITY: &str = "identity";
    pub const MARKS: &str = "marks";
    pub const BACKUP: &str = "backup";
    pub const UPLOADED: &str = "uploaded";
    pub const ASK: &str = "approval code";
    /// A name an earlier layout used for the approval request.
    pub const OLD_ASK: &str = "ask";
}

/// The device as stored: who it is, its public keys, and its secrets sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRow {
    pub v: One,
    pub id: String,
    pub username: String,
    pub signature_pub: String,
    pub history_pub: String,
    pub shared: bool,
    pub secret: Sealed,
    pub history: Sealed,
    pub packages: Sealed,
}

/// The account's identity key as this device holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityRow {
    pub v: One,
    #[serde(rename = "pub")]
    pub public: String,
    pub seq: u32,
    pub sk: Sealed,
}

/// The highest account values this device has seen for its own account, and the newest key
/// backup it saw with the key that backup is sealed to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Marks {
    pub v: One,
    pub identity_seq: u32,
    pub account_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phrase_pub: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemsKeyRow {
    pub version: u32,
    pub key: Sealed,
}

/// The account's key backup as this device holds it: the newest header version it knows, the
/// key that header is sealed to, and every items key, sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BackupRow {
    pub v: One,
    pub version: u32,
    pub phrase_pub: String,
    pub keys: Vec<ItemsKeyRow>,
}

/// Up to where a group's epochs were backed up: the newest epoch sent, and the newest one whose
/// end was sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Upto {
    pub sent: i64,
    pub ended: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadedRow {
    pub v: One,
    pub groups: BTreeMap<String, Upto>,
    pub trust: String,
}

/// A pending device's request to be approved: the code an approving device must send back.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AskRow {
    pub v: One,
    pub code: Sealed,
}

/// One epoch's secrets of a group as stored, each sealed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredExport {
    pub gid: String,
    pub epoch: u64,
    pub content: Sealed,
    pub ephemeral: Sealed,
    pub call: Sealed,
    pub start: i64,
    pub end: Option<i64>,
}

fn bound(what: &str, parts: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    // Labels are short constants.
    let _ = crate::codec::lp(&mut out, what.as_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

/// What a device secret is bound to: `lp("rchat device <field>") || device id`.
pub fn device_aad(field: &str, device: &str) -> Vec<u8> {
    bound(&format!("rchat device {field}"), &[device.as_bytes()])
}

/// What a group secret is bound to: `lp("rchat group <field>") || gid || u64 epoch`.
pub fn group_aad(field: &str, gid: &str, epoch: u64) -> Vec<u8> {
    bound(
        &format!("rchat group {field}"),
        &[gid.as_bytes(), &epoch.to_be_bytes()],
    )
}

/// What a window key of disappearing messages is bound to.
pub fn window_aad(gid: &str, epoch: u64, timer: u64, window: u64) -> Vec<u8> {
    bound(
        "rchat group window",
        &[
            gid.as_bytes(),
            &epoch.to_be_bytes(),
            &timer.to_be_bytes(),
            &window.to_be_bytes(),
        ],
    )
}

/// What a backup's items key is bound to.
pub fn items_aad(device: &str, version: u32) -> Vec<u8> {
    bound(
        "rchat device items key",
        &[device.as_bytes(), &u64::from(version).to_be_bytes()],
    )
}

/// What a shared computer's local key is made from, with the session's share:
/// `lp("rchat shared local v1") || share || 0x01`.
pub fn shared_key_input(share: &[u8]) -> Vec<u8> {
    bound("rchat shared local v1", &[share, &[1]])
}
