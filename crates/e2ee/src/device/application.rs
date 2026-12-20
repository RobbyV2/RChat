//! An application has its own leaf. Only the account signs its name, keys and chat selection.

use std::collections::{BTreeMap, HashSet};

use rchat_crypto::kem::EncapsulationKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::api::{Cert, Device, DeviceCert};
use super::core::{Core, Done, Fail, signed_by};
use super::host::Host;
use crate::Error;
use crate::codec::{self, Identity, Kind, lp};
use crate::profile::{self, KEY_SUITE};

pub const VERSION: u8 = 2;

/// The registered application identity signed into a device certificate.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = EncryptionApplication))]
pub struct Application {
    /// Public client identifier.
    pub id: String,
    /// Name when the account approved the device.
    pub name: String,
}

/// Public keys of the encryption device proposed by an application.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = EncryptionApplicationKeys))]
pub struct ApplicationKeys {
    /// A new device identifier, 32 lowercase hexadecimal characters.
    pub device_id: String,
    /// MLS signature public key including its suite id, base64url without padding.
    pub signature_pub: String,
    /// History public key including its suite id, base64url without padding.
    pub history_pub: String,
}

/// An encrypted group and the channels sharing its keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = EncryptionChat))]
pub struct Chat {
    /// Group identifier, 32 lowercase hexadecimal characters.
    pub group_id: String,
    /// Every channel sharing this group's key. Empty for a DM.
    pub channels: Vec<u64>,
}

/// The complete selection approved for one application device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = EncryptionChatList))]
pub struct ChatList {
    /// Positive sequence number, increasing with each change.
    pub seq: u32,
    /// Unix seconds when the account signed this selection.
    pub at: u64,
    /// Every approved group. An empty selection retires the device.
    pub groups: Vec<Chat>,
}

/// A chat selection signed with the account identity key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema), schema(as = EncryptionSignedChats))]
pub struct SignedChats {
    /// The signed selection in its original order.
    pub list: ChatList,
    /// Account signature with its suite id, base64url without padding.
    pub sig: String,
}

fn identity(username: &str, device_id: &str) -> Result<(), Error> {
    let who = Identity {
        kind: Kind::Device,
        username: username.to_owned(),
        device_id: device_id.to_owned(),
    };
    if Identity::parse(&who.to_bytes())? != who {
        return Err(Error::Identity);
    }
    Ok(())
}

impl ApplicationKeys {
    pub fn of(d: &Device) -> Self {
        Self {
            device_id: d.id.clone(),
            signature_pub: d.signature_pub.clone(),
            history_pub: d.history_pub.clone(),
        }
    }

    fn public_keys(&self) -> Result<(Vec<u8>, Vec<u8>), Error> {
        let signature = codec::unb64u(&self.signature_pub).ok_or(Error::Identity)?;
        profile::key_of(&signature)?;
        let history = codec::unb64u(&self.history_pub).ok_or(Error::Identity)?;
        if !EncapsulationKey::decode(&history).is_ok_and(|k| k.suite() == KEY_SUITE) {
            return Err(Error::Identity);
        }
        Ok((signature, history))
    }

    pub fn validate(&self) -> Result<(), Error> {
        if !codec::device_id_ok(self.device_id.as_bytes()) {
            return Err(Error::Identity);
        }
        self.public_keys().map(|_| ())
    }

    /// The suite-tagged account device certificate, with the registered application appended.
    pub fn certificate_bytes(
        &self,
        username: &str,
        app: &Application,
        issued_at: u64,
        identity_seq: u32,
    ) -> Result<Vec<u8>, Error> {
        identity(username, &self.device_id)?;
        if app.id.is_empty() || app.name.trim().is_empty() || app.name.chars().any(char::is_control)
        {
            return Err(Error::Identity);
        }
        let (sign, history) = self.public_keys()?;
        let mut out = codec::cert_bytes(
            Kind::Device,
            username,
            &self.device_id,
            &sign,
            &history,
            issued_at,
            identity_seq,
        )?;
        lp(&mut out, app.id.as_bytes())?;
        lp(&mut out, app.name.as_bytes())?;
        Ok(out)
    }
}

impl ChatList {
    pub fn bytes(&self, username: &str, device_id: &str) -> Result<Vec<u8>, Error> {
        identity(username, device_id)?;
        if self.seq == 0 {
            return Err(Error::Message);
        }
        let mut out = Vec::new();
        lp(&mut out, b"rchat app chats v1")?;
        lp(&mut out, username.as_bytes())?;
        lp(&mut out, device_id.as_bytes())?;
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&self.at.to_be_bytes());
        let count = |n| u16::try_from(n).map_err(|_| Error::TooLong);
        out.extend_from_slice(&count(self.groups.len())?.to_be_bytes());
        let mut groups = HashSet::new();
        let mut channels = HashSet::new();
        for chat in &self.groups {
            if chat.group_id.len() != 32
                || codec::unhex(&chat.group_id).is_none()
                || !groups.insert(&chat.group_id)
            {
                return Err(Error::Group);
            }
            lp(&mut out, chat.group_id.as_bytes())?;
            out.extend_from_slice(&count(chat.channels.len())?.to_be_bytes());
            for &channel in &chat.channels {
                if channel == 0 || channel > (1 << 53) - 1 || !channels.insert(channel) {
                    return Err(Error::Group);
                }
                out.extend_from_slice(&channel.to_be_bytes());
            }
        }
        Ok(out)
    }

    fn allows(&self, gid: &str, channel: Option<u64>) -> bool {
        self.groups.iter().any(|chat| {
            chat.group_id == gid
                && match channel {
                    Some(id) => chat.channels.contains(&id),
                    None => chat.channels.is_empty(),
                }
        })
    }

    pub(super) fn names(&self, gid: &str, dm: bool) -> bool {
        self.groups
            .iter()
            .any(|chat| chat.group_id == gid && chat.channels.is_empty() == dm)
    }
}

fn verified(key: &[u8], bytes: &[u8], sig: &str) -> bool {
    codec::unb64u(sig).is_some_and(|s| profile::verify(key, bytes, &s))
}

/// A checked grant to one application leaf. The account's identity key signs both records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verified {
    device_id: String,
    entry: Entry,
}

impl Verified {
    pub fn allows(&self, gid: &str, channel: Option<u64>) -> bool {
        self.entry.chats.allows(gid, channel)
    }

    pub(super) fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn chats(&self) -> &ChatList {
        &self.entry.chats
    }

    pub fn application(&self) -> &Application {
        &self.entry.application
    }
}

pub fn verify(
    username: &str,
    keys: &ApplicationKeys,
    cert: &Cert,
    chats: &SignedChats,
    aek: &str,
) -> Option<Verified> {
    let (Some(VERSION), Some(app)) = (cert.v, cert.app.as_ref()) else {
        return None;
    };
    let public = codec::unb64u(aek)?;
    let msg = keys
        .certificate_bytes(username, app, cert.issued_at, cert.identity_seq)
        .ok()?;
    let list = chats.list.bytes(username, &keys.device_id).ok()?;
    if !verified(&public, &msg, &cert.sig) || !verified(&public, &list, &chats.sig) {
        return None;
    }
    Some(Verified {
        device_id: keys.device_id.clone(),
        entry: Entry {
            username: username.to_owned(),
            application: app.clone(),
            signature_hash: signature_hash(&codec::unb64u(&keys.signature_pub)?),
            identity_seq: cert.identity_seq,
            chats: chats.list.clone(),
        },
    })
}

fn signature_hash(key: &[u8]) -> String {
    codec::hex(&Sha256::digest(key))
}

pub(super) fn marked(d: &Device) -> bool {
    d.chat_list.is_some()
        || d.cert
            .as_ref()
            .is_some_and(|c| c.app.is_some() || c.v.is_some_and(|v| v != 1))
}

pub(super) fn checked(username: &str, d: &Device, aek: &str) -> Option<Verified> {
    if d.kind != "device" || d.state != "active" || d.username != username {
        return None;
    }
    verify(
        username,
        &ApplicationKeys::of(d),
        d.cert.as_ref()?,
        d.chat_list.as_ref()?,
        aek,
    )
}

pub(super) fn sign(
    seed: &[u8; 32],
    username: &str,
    keys: &ApplicationKeys,
    app: &Application,
    identity_seq: u32,
    list: ChatList,
) -> Done<DeviceCert> {
    let cert = keys.certificate_bytes(username, app, list.at, identity_seq)?;
    let bytes = list.bytes(username, &keys.device_id)?;
    Ok(DeviceCert {
        device_id: keys.device_id.clone(),
        cert: Cert {
            v: Some(VERSION),
            app: Some(app.clone()),
            issued_at: list.at,
            identity_seq,
            sig: signed_by(seed, &cert),
        },
        chat_list: Some(SignedChats {
            list,
            sig: signed_by(seed, &bytes),
        }),
    })
}

impl<H: Host> Core<H> {
    /// Certifies only the public keys and the selection. No approval bundle is made.
    pub async fn certify_application(
        &self,
        keys: &ApplicationKeys,
        app: &Application,
        seq: u32,
        groups: Vec<Chat>,
    ) -> Done<DeviceCert> {
        let (row, _, id, seed) = self.held_key().await?;
        if keys.device_id == row.id
            || keys.signature_pub == row.signature_pub
            || keys.history_pub == row.history_pub
            || (groups.is_empty() && seq == 1)
        {
            return Err(Fail::Invalid);
        }
        let list = ChatList {
            seq,
            at: self.host().now_ms() / 1000,
            groups,
        };
        sign(&seed, &row.username, keys, app, id.seq, list)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    username: String,
    application: Application,
    signature_hash: String,
    identity_seq: u32,
    chats: ChatList,
}

impl Entry {
    fn matches(&self, username: &str, public: &[u8]) -> bool {
        self.username == username && self.signature_hash == signature_hash(public)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub(super) struct Book(BTreeMap<String, Entry>);

impl Book {
    pub(super) fn contains(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    pub(super) fn signing_application(
        &self,
        signer: &super::content::Signer<'_>,
    ) -> Option<&Application> {
        self.0
            .get(signer.device)
            .filter(|entry| entry.matches(signer.username, signer.public))
            .map(|entry| &entry.application)
    }

    pub(super) fn devices(&self, user: Option<&str>) -> HashSet<String> {
        self.0
            .iter()
            .filter(|(_, e)| user.is_none_or(|name| name == e.username))
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn accept(&mut self, verified: Verified) -> bool {
        let Verified { device_id, entry } = verified;
        if let Some(old) = self.0.get(&device_id)
            && (old.username != entry.username
                || old.application.id != entry.application.id
                || old.signature_hash != entry.signature_hash
                || old.identity_seq > entry.identity_seq
                || old.chats.seq > entry.chats.seq
                || (old.chats.seq == entry.chats.seq && old.chats != entry.chats))
        {
            return false;
        }
        self.0.insert(device_id, entry);
        true
    }

    pub(super) fn allows(&self, leaf: &crate::client::Leaf, gid: &str, scope: &str) -> bool {
        let Some(entry) = self.0.get(&leaf.identity.device_id) else {
            return true;
        };
        if leaf.identity.kind != Kind::Device
            || !entry.matches(&leaf.identity.username, &leaf.signature_pub)
        {
            return false;
        }
        let Some((kind, id)) = scope.split_once(':') else {
            return false;
        };
        let Some(id) = id.parse::<u64>().ok().filter(|id| *id > 0) else {
            return false;
        };
        match kind {
            "c" => entry.chats.allows(gid, Some(id)),
            "d" => entry.chats.allows(gid, None),
            _ => false,
        }
    }
}
