//! What a device asks of whatever runs it: storage shaped like the browser's, the key its
//! secrets are sealed with, the instance's routes, the clock and randomness.

use std::future::Future;

use serde::Serialize;
use serde::de::DeserializeOwned;

use super::api;

/// A failure on this side: storage, the network, a key that is not here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Local(pub String);

impl Local {
    pub fn new(why: impl Into<String>) -> Local {
        Local(why.into())
    }
}

impl std::fmt::Display for Local {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Local {}

/// The stores of a device's storage, as named there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StoreName {
    /// Single records under names: the device, its account key, marks, backup keys.
    Meta,
    /// One record per group, keyed by group id.
    Groups,
    /// One record per group and epoch.
    Exports,
    /// One record per account, keyed by username.
    Trust,
    /// One record per group, epoch and timer.
    Windows,
}

impl StoreName {
    pub const ALL: [StoreName; 5] = [
        StoreName::Meta,
        StoreName::Groups,
        StoreName::Exports,
        StoreName::Trust,
        StoreName::Windows,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            StoreName::Meta => "meta",
            StoreName::Groups => "groups",
            StoreName::Exports => "exports",
            StoreName::Trust => "trust",
            StoreName::Windows => "windows",
        }
    }
}

/// One part of a key: text, or a whole number.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(untagged)]
pub enum Part {
    Num(u64),
    Text(String),
}

/// A record's key: a name or id, or the parts of a compound key.
#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(untagged)]
pub enum Key {
    Text(String),
    Parts(Vec<Part>),
}

impl Key {
    pub fn text(t: impl Into<String>) -> Key {
        Key::Text(t.into())
    }
}

pub fn key_of(store: StoreName, v: &serde_json::Value) -> Result<Key, Local> {
    let text = |f: &str| v[f].as_str().map(|s| Part::Text(s.to_owned()));
    let num = |f: &str| v[f].as_u64().map(Part::Num);
    let parts = match store {
        StoreName::Groups => {
            return text("gid")
                .map(|p| match p {
                    Part::Text(t) => Key::Text(t),
                    Part::Num(_) => unreachable!(),
                })
                .ok_or_else(|| Local::new("no gid"));
        }
        StoreName::Trust => {
            return v["username"]
                .as_str()
                .map(Key::text)
                .ok_or_else(|| Local::new("no username"));
        }
        StoreName::Exports => vec![text("gid"), num("epoch")],
        StoreName::Windows => vec![text("gid"), num("epoch"), num("timer")],
        StoreName::Meta => return Err(Local::new("the meta store takes keys")),
    };
    parts
        .into_iter()
        .collect::<Option<Vec<Part>>>()
        .map(Key::Parts)
        .ok_or_else(|| Local::new("no key"))
}

pub fn starts(key: &Key, prefix: Option<&[Part]>) -> bool {
    match (key, prefix) {
        (_, None) => true,
        (Key::Parts(parts), Some(p)) => parts.starts_with(p),
        (Key::Text(_), Some(_)) => false,
    }
}

/// One change of a write, all of which take effect together or not at all.
#[derive(Clone, Debug, PartialEq)]
pub enum Write<V> {
    /// Under `key` for the meta store; the other stores take the key from the record.
    Put {
        store: StoreName,
        key: Option<Key>,
        value: V,
    },
    Delete {
        store: StoreName,
        key: Key,
    },
    /// Every compound key that starts with `prefix`.
    DeletePrefix {
        store: StoreName,
        prefix: Vec<Part>,
    },
    Clear {
        store: StoreName,
    },
}

/// The device's storage: records read as typed values, every write durable before it answers.
/// A record that does not read as the type asked for reads as absent.
pub trait Store {
    /// A record ready to be written.
    type Value;

    fn value<T: Serialize>(&self, record: &T) -> Result<Self::Value, Local>;

    fn get<T: DeserializeOwned>(
        &self,
        store: StoreName,
        key: &Key,
    ) -> impl Future<Output = Result<Option<T>, Local>>;

    /// The records whose compound keys start with `prefix` (all of them without one), in key
    /// order. Records that do not read as `T` are left out.
    fn all<T: DeserializeOwned>(
        &self,
        store: StoreName,
        prefix: Option<&[Part]>,
    ) -> impl Future<Output = Result<Vec<T>, Local>>;

    fn keys(
        &self,
        store: StoreName,
        prefix: Option<&[Part]>,
    ) -> impl Future<Output = Result<Vec<Key>, Local>>;

    fn write(&self, changes: Vec<Write<Self::Value>>) -> impl Future<Output = Result<(), Local>>;

    /// Deletes everything, the vault's keys too, and leaves the storage open and empty.
    fn wipe(&self) -> impl Future<Output = Result<(), Local>>;
}

/// Which local key seals: this profile's own, or a shared computer's, made with the share its
/// session holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sealing {
    Own,
    Shared(u32),
}

/// A secret as stored: AES-256-GCM under a local key.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Sealed {
    #[serde(with = "tagged")]
    pub iv: Vec<u8>,
    #[serde(with = "tagged")]
    pub ct: Vec<u8>,
}

/// Bytes as a record holds them: `{"$bytes": "<base64url>"}`, the form a host converts to and
/// from its own byte arrays. Arrays of numbers read as bytes too.
pub mod tagged {
    use serde::Deserialize;
    use serde::de::{self, Deserializer};
    use serde::ser::{SerializeMap, Serializer};

    pub fn serialize<S: Serializer>(bytes: &[u8], s: S) -> Result<S::Ok, S::Error> {
        let mut map = s.serialize_map(Some(1))?;
        map.serialize_entry("$bytes", &crate::codec::b64u(bytes))?;
        map.end()
    }

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Form {
        Tagged {
            #[serde(rename = "$bytes")]
            bytes: String,
        },
        Numbers(Vec<u8>),
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        match Form::deserialize(d)? {
            Form::Tagged { bytes } => {
                crate::codec::unb64u(&bytes).ok_or_else(|| de::Error::custom("not base64url"))
            }
            Form::Numbers(bytes) => Ok(bytes),
        }
    }
}

/// The local keys a device's secrets are sealed with. A browser keeps them where their bytes
/// can't be read; the core builds what they are bound to.
pub trait Vault {
    /// Makes this profile's keys the first time; after a wipe, makes them again.
    fn ready(&self) -> impl Future<Output = Result<(), Local>>;

    /// The key a shared computer's device seals with: `HMAC(hmac key, lp("rchat shared local
    /// v1") || share || 0x01)` as an AES-256-GCM key.
    fn shared(&self, share: &[u8]) -> impl Future<Output = Result<Sealing, Local>>;

    /// The ciphertext and tag of `plain` under `key` with the 12-byte `iv`.
    fn seal(
        &self,
        key: Sealing,
        iv: &[u8; 12],
        aad: &[u8],
        plain: &[u8],
    ) -> impl Future<Output = Result<Vec<u8>, Local>>;

    /// The plaintext, or nothing when the key, the associated data or the bytes do not match.
    fn open(
        &self,
        key: Sealing,
        aad: &[u8],
        sealed: &Sealed,
    ) -> impl Future<Output = Result<Option<Vec<u8>>, Local>>;
}

/// What a route refused: its HTTP status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetError {
    Status(u16),
    Local(Local),
}

impl NetError {
    pub fn status(&self) -> Option<u16> {
        match self {
            NetError::Status(s) => Some(*s),
            NetError::Local(_) => None,
        }
    }
}

impl From<Local> for NetError {
    fn from(l: Local) -> NetError {
        NetError::Local(l)
    }
}

pub type Answer<T> = Result<T, NetError>;

/// The instance's encryption routes for devices.
pub trait Net {
    fn me(&self) -> impl Future<Output = Answer<api::E2eeMe>>;
    /// The highest application certificate version this device can verify.
    fn announce_certificates(&self, id: &str, version: u8) -> impl Future<Output = Answer<()>>;
    fn put_identity(
        &self,
        body: &api::IdentityPut,
    ) -> impl Future<Output = Answer<api::IdentityOut>>;
    fn register_device(
        &self,
        body: &api::DeviceNew,
    ) -> impl Future<Output = Answer<api::DeviceOut>>;
    fn bind_challenge(&self, id: &str) -> impl Future<Output = Answer<api::BindChallenge>>;
    fn bind(&self, id: &str, body: &api::BindReq) -> impl Future<Output = Answer<()>>;
    fn directory(&self, username: &str) -> impl Future<Output = Answer<api::Directory>>;
    fn approve(
        &self,
        id: &str,
        body: &api::ApproveReq,
    ) -> impl Future<Output = Answer<api::DeviceOut>>;
    fn approval(&self, id: &str) -> impl Future<Output = Answer<api::Approval>>;
    fn share(&self, id: &str) -> impl Future<Output = Answer<api::Share>>;
    fn revoke(&self, id: &str, body: &api::RevokeReq) -> impl Future<Output = Answer<()>>;
    fn put_account(&self, body: &api::AccountRecord) -> impl Future<Output = Answer<()>>;
    fn group(&self, gid: &str) -> impl Future<Output = Answer<api::GroupView>>;
    /// The group's handshake log after handshake `after`, one page.
    fn handshakes(
        &self,
        gid: &str,
        after: u64,
    ) -> impl Future<Output = Answer<Vec<api::Handshake>>>;
    fn welcomes(&self) -> impl Future<Output = Answer<Vec<api::Welcome>>>;
    fn delete_welcome(&self, id: u64) -> impl Future<Output = Answer<()>>;
    /// The group's tree at `epoch`.
    fn tree(&self, gid: &str, epoch: u64) -> impl Future<Output = Answer<Vec<u8>>>;
    fn group_info(
        &self,
        gid: &str,
        resync: bool,
    ) -> impl Future<Output = Answer<api::GroupInfoOut>>;
    fn create_group(&self, gid: &str, body: &api::GroupPut) -> impl Future<Output = Answer<()>>;
    fn commit(
        &self,
        gid: &str,
        body: &api::CommitReq,
    ) -> impl Future<Output = Answer<api::CommitOut>>;
    fn external_commit(
        &self,
        gid: &str,
        body: &api::ExternalReq,
    ) -> impl Future<Output = Answer<api::ExternalOut>>;
    fn self_update(&self, gid: &str) -> impl Future<Output = Answer<api::Slot>>;
    fn leave(&self, gid: &str) -> impl Future<Output = Answer<()>>;
    fn problem(&self, gid: &str, body: &api::ProblemReq) -> impl Future<Output = Answer<()>>;
    fn upload_key_packages(
        &self,
        device: &str,
        body: &api::KeyPackagesUp,
    ) -> impl Future<Output = Answer<()>>;
}

/// Asks the person at the device to confirm who they are, for a step that changes the
/// account's key.
pub trait Reauth {
    fn reauth(&self) -> impl Future<Output = Result<api::ReAuth, Local>>;
}

/// Everything a device runs on.
pub trait Host {
    type Store: Store;
    type Vault: Vault;
    type Net: Net;

    fn store(&self) -> &Self::Store;
    fn vault(&self) -> &Self::Vault;
    fn net(&self) -> &Self::Net;
    /// The instance's clock as the device knows it, in Unix milliseconds.
    fn now_ms(&self) -> u64;
    /// The device's own clock, in Unix milliseconds.
    fn device_now_ms(&self) -> u64;
    fn random(&self, out: &mut [u8]);
}
