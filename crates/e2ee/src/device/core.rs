//! One account's device on one host: its storage and keys, setting it up after sign-in, its
//! account key, and approving or being approved by another device of the account. Raw key
//! bytes exist only here; what leaves is public keys, signatures and sealed bytes.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};

use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::api::{
    self, AccountRecord, Cert, DeviceCert, E2eeMe, IdentityRotation, ReAuth, RevokeReq,
};
use super::application::{self, ApplicationKeys, Verified};
use super::approve::{self, ApproveQr, Bundle, ItemsKey};
use super::host::{
    Host, Key, Local, Net, NetError, Part, Reauth, Sealed, Sealing, Store, StoreName, Vault, Write,
};
use super::policy::TrustView;
use super::records::{
    AskRow, BackupRow, DeviceRow, IdentityRow, ItemsKeyRow, Marks, One, StoredExport, device_aad,
    group_aad, items_aad, meta,
};
use super::runs::{self, EpochsItem, KeptEpoch};
use super::trust::{self, Observed, TrustRecord};
use super::turns::Turns;
use crate::client;
use crate::codec::{self, Identity, Kind};
use crate::profile::{self, KEY_SUITE, SignatureKeys};

/// Why a step of the device stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fail {
    /// Storage, the vault or the network failed on this side.
    Local(Local),
    /// A route refused, with its HTTP status.
    Refused(u16),
    /// The storage was let go.
    Closed,
    /// This storage holds no device.
    NoDevice,
    /// A shared computer's device without the share of its session.
    Locked,
    /// This device holds no account key, or holds one of an older suite.
    NoIdentity,
    /// The account has no key to replace.
    NoAccountKey,
    /// A key that does not read.
    Invalid,
    /// Stored secrets that do not open.
    Stored,
    /// A step of the protocol refused.
    Protocol(crate::Error),
}

impl std::fmt::Display for Fail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fail::Local(l) => f.write_str(&l.0),
            Fail::Refused(status) => write!(f, "Refused ({status})"),
            Fail::Closed => f.write_str("Encryption storage is not open"),
            Fail::NoDevice => f.write_str("Set up encryption on this device first"),
            Fail::Locked => f.write_str("This shared device needs its session to open"),
            Fail::NoIdentity => f.write_str("This device has no encryption key"),
            Fail::NoAccountKey => f.write_str("This account has no key"),
            Fail::Invalid => f.write_str("Invalid key"),
            Fail::Stored => f.write_str("Invalid stored state"),
            Fail::Protocol(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Fail {}

impl From<Local> for Fail {
    fn from(l: Local) -> Fail {
        Fail::Local(l)
    }
}

impl From<NetError> for Fail {
    fn from(e: NetError) -> Fail {
        match e {
            NetError::Status(s) => Fail::Refused(s),
            NetError::Local(l) => Fail::Local(l),
        }
    }
}

impl From<crate::Error> for Fail {
    fn from(e: crate::Error) -> Fail {
        Fail::Protocol(e)
    }
}

impl Fail {
    pub fn status(&self) -> Option<u16> {
        match self {
            Fail::Refused(s) => Some(*s),
            _ => None,
        }
    }
}

pub type Done<T> = Result<T, Fail>;

/// The device as the page sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub id: String,
    pub username: String,
    pub signature_pub: String,
    pub history_pub: String,
    pub shared: bool,
}

impl DeviceInfo {
    fn of(row: &DeviceRow) -> DeviceInfo {
        DeviceInfo {
            id: row.id.clone(),
            username: row.username.clone(),
            signature_pub: row.signature_pub.clone(),
            history_pub: row.history_pub.clone(),
            shared: row.shared,
        }
    }
}

/// The account key a device holds, public half only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeldKey {
    pub public: String,
    pub seq: u32,
}

/// A new account key and the account record it signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewIdentity {
    pub identity_pub: String,
    pub account: AccountRecord,
}

/// A pending device as an approving device scanned it and the directory confirmed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Scanned {
    pub device_id: String,
    pub signature_pub: String,
    pub history_pub: String,
    pub code: String,
}

/// What an approval bundle opened to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Received {
    Installed,
    /// Not from a device that read this device's QR, or not the account's key.
    BadCode,
}

/// How a device was set up. `renewed`: this storage held a device made before the account
/// keys became hybrid, and a new device succeeds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setup {
    Bound,
    Registered {
        active: bool,
        renewed: bool,
    },
    /// The account's first device needs the person to confirm who they are; nothing was made.
    First {
        renewed: bool,
    },
}

/// How many KeyPackages a device keeps and how long they last.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub keypackages_per_device: u32,
    pub keypackage_days: u32,
}

/// Who a device is set up for, and how: its account, whether the computer is shared, the name
/// it shows in the device list, and the instance's KeyPackage limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SetUp<'a> {
    pub username: &'a str,
    pub shared: bool,
    pub label: &'a str,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Checked {
    Ok(Box<api::Device>),
    Mismatch,
    NotPending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Approved {
    Approved,
    Mismatch,
    NotPending,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revoked {
    Revoked,
    NeedsReauth,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RevokeReason {
    Lost,
    Retired,
}

impl RevokeReason {
    fn name(self) -> &'static str {
        match self {
            RevokeReason::Lost => "lost",
            RevokeReason::Retired => "retired",
        }
    }
}

/// Most KeyPackages one request carries.
const UPLOAD_MAX: u32 = 32;

type Seed = Zeroizing<[u8; 32]>;

/// A call root kept in memory, and when it goes (device milliseconds).
type HeldRoot = (Zeroizing<Vec<u8>>, u64);

#[derive(Default)]
struct State {
    open: bool,
    row: Option<DeviceRow>,
    sealing: Option<Sealing>,
    mls: Option<client::Device>,
    /// An account key made or opened here and not yet kept.
    fresh: Option<Seed>,
    /// The items keys of a backup header made or opened here and not yet kept, newest first.
    fresh_items: Option<Vec<(u32, Zeroizing<Vec<u8>>)>>,
    /// The highest message id the page saw per group, and the epoch it saw it in.
    seen: HashMap<String, (u64, u64)>,
    /// Groups a call watches, and the call roots of their ended epochs with when each goes.
    calls: HashSet<String>,
    held: HashMap<String, BTreeMap<u64, HeldRoot>>,
    /// The content secrets read per group and epoch.
    roots: HashMap<String, BTreeMap<u64, Zeroizing<Vec<u8>>>>,
    /// The trust records as stored, by username, once read; and how many writes they went
    /// through.
    trust: Option<BTreeMap<String, TrustRecord>>,
    trust_writes: u64,
    applications: super::application::Book,
    unchecked_applications: HashSet<String>,
}

fn seed_of(bytes: &[u8]) -> Option<Seed> {
    let arr: [u8; 32] = bytes.try_into().ok()?;
    Some(Zeroizing::new(arr))
}

fn key_bytes(text: &str) -> Done<Vec<u8>> {
    codec::unb64u(text)
        .filter(|b| !b.is_empty())
        .ok_or(Fail::Invalid)
}

/// Whether base64url text is a signature key of the profile's suite.
pub fn profile_key_text(text: &str) -> bool {
    codec::unb64u(text).is_some_and(|k| profile::key_of(&k).is_ok())
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    for (x, y) in a.iter().zip(b) {
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

/// The sealing key of a 32-byte seed, with its suite id: a device's history key.
pub fn kem_pub_of(seed: &[u8; 32]) -> Vec<u8> {
    DecapsulationKey::from_seed(KEY_SUITE, seed)
        .encapsulation_key()
        .encode()
}

pub(super) fn signed_by(seed: &[u8; 32], msg: &[u8]) -> String {
    codec::b64u(&SignatureKeys::from_seed(seed).sign_bytes(msg))
}

fn pub_of(seed: &[u8; 32]) -> String {
    codec::b64u(SignatureKeys::from_seed(seed).public())
}

const TRUST: &str = "trust";

/// A change to what this device trusts about an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrustEdit {
    /// The person checked this key with its owner.
    Verify(String),
    /// The person noted this device of the account.
    Ack(String),
    Block(String, bool),
}

/// A device of one account on one host.
pub struct Core<H: Host> {
    host: H,
    st: RefCell<State>,
    turns: Turns,
}

impl<H: Host> Core<H> {
    /// Opens the device's storage. A shared computer's device opens only with a session:
    /// without one its keys are wiped.
    pub async fn start(host: H, session: bool) -> Done<Core<H>> {
        let core = Core {
            host,
            st: RefCell::new(State::default()),
            turns: Turns::default(),
        };
        let mut row = core.meta::<DeviceRow>(meta::DEVICE).await?;
        if row.as_ref().is_some_and(|r| r.shared) && !session {
            core.host.store().wipe().await?;
            row = None;
        }
        core.host.vault().ready().await?;
        let applications = core.meta(meta::APPLICATIONS).await?.unwrap_or_default();
        {
            let mut st = core.st.borrow_mut();
            st.open = true;
            st.sealing = match &row {
                Some(r) if r.shared => None,
                _ => Some(Sealing::Own),
            };
            st.row = row;
            st.applications = applications;
        }
        Ok(core)
    }

    pub fn host(&self) -> &H {
        &self.host
    }

    fn now_secs(&self) -> u64 {
        self.host.now_ms() / 1000
    }

    fn random<const N: usize>(&self) -> [u8; N] {
        let mut out = [0u8; N];
        self.host.random(&mut out);
        out
    }

    pub(crate) fn opened_or_closed(&self) -> Done<()> {
        self.opened()
    }

    pub(crate) async fn meta_row<T: serde::de::DeserializeOwned>(
        &self,
        name: &str,
    ) -> Done<Option<T>> {
        self.meta(name).await
    }

    pub(crate) async fn put_meta_row<T: serde::Serialize>(
        &self,
        name: &str,
        row: Option<&T>,
    ) -> Done<()> {
        self.write_meta(name, row).await
    }

    pub(crate) async fn raise_marks(
        &self,
        identity_seq: u32,
        account_at: u64,
        backup: Option<(u32, &str)>,
    ) -> Done<()> {
        self.raise(identity_seq, account_at, backup).await
    }

    /// Merges records restored from a backup or another device into the ones kept here.
    pub(crate) async fn merge_trust(&self, restored: &[TrustRecord]) -> Done<()> {
        let _turn = self.turns.take(TRUST).await;
        let local = self.trust().await?;
        self.write_trust(&trust::merge_all(&local, restored)).await
    }

    pub(crate) fn hold_items(&self, keys: Vec<(u32, Zeroizing<Vec<u8>>)>) {
        self.st.borrow_mut().fresh_items = Some(keys);
    }

    pub(crate) fn take_items(&self) -> Option<Vec<(u32, Zeroizing<Vec<u8>>)>> {
        self.st.borrow_mut().fresh_items.take()
    }

    pub(crate) fn hold_fresh(&self, sk: Seed) {
        self.st.borrow_mut().fresh = Some(sk);
    }

    pub(crate) fn cached_root(&self, gid: &str, epoch: u64) -> Option<Zeroizing<Vec<u8>>> {
        self.st.borrow().roots.get(gid)?.get(&epoch).cloned()
    }

    pub(crate) fn cache_roots(&self, gid: &str, known: BTreeMap<u64, Zeroizing<Vec<u8>>>) {
        self.st.borrow_mut().roots.insert(gid.to_owned(), known);
    }

    /// The account key this device holds, opened: its sequence and seed.
    pub(crate) async fn held_raw_identity(
        &self,
        row: &DeviceRow,
        sealing: Sealing,
    ) -> Done<Option<(u32, Seed)>> {
        let Some(id) = self.meta::<IdentityRow>(meta::IDENTITY).await? else {
            return Ok(None);
        };
        let sk = self.open_identity(sealing, &row.id, &id).await?;
        Ok(Some((id.seq, sk)))
    }

    /// Keeps `sk` as the account key `public` at `seq`.
    pub(crate) async fn install_identity(
        &self,
        row: &DeviceRow,
        sealing: Sealing,
        public: &str,
        seq: u32,
        sk: &[u8; 32],
    ) -> Done<()> {
        let kept = IdentityRow {
            v: One,
            public: public.to_owned(),
            seq,
            sk: self
                .seal(sealing, &device_aad("aek", &row.id), &sk[..])
                .await?,
        };
        self.write_meta(meta::IDENTITY, Some(&kept)).await?;
        self.raise(seq, 0, None).await
    }

    fn opened(&self) -> Done<()> {
        match self.st.borrow().open {
            true => Ok(()),
            false => Err(Fail::Closed),
        }
    }

    async fn meta<T: serde::de::DeserializeOwned>(&self, name: &str) -> Done<Option<T>> {
        Ok(self
            .host
            .store()
            .get(StoreName::Meta, &Key::text(name))
            .await?)
    }

    fn put_meta<T: serde::Serialize>(
        &self,
        name: &str,
        row: &T,
    ) -> Done<Write<<H::Store as Store>::Value>> {
        Ok(Write::Put {
            store: StoreName::Meta,
            key: Some(Key::text(name)),
            value: self.host.store().value(row)?,
        })
    }

    async fn write_meta<T: serde::Serialize>(&self, name: &str, row: Option<&T>) -> Done<()> {
        let change = match row {
            Some(row) => self.put_meta(name, row)?,
            None => Write::Delete {
                store: StoreName::Meta,
                key: Key::text(name),
            },
        };
        Ok(self.host.store().write(vec![change]).await?)
    }

    pub(crate) async fn seal_with(&self, key: Sealing, aad: &[u8], plain: &[u8]) -> Done<Sealed> {
        self.seal(key, aad, plain).await
    }

    async fn seal(&self, key: Sealing, aad: &[u8], plain: &[u8]) -> Done<Sealed> {
        let iv: [u8; 12] = self.random();
        let ct = self.host.vault().seal(key, &iv, aad, plain).await?;
        Ok(Sealed {
            iv: iv.to_vec(),
            ct,
        })
    }

    async fn unseal(&self, key: Sealing, aad: &[u8], s: &Sealed) -> Done<Zeroizing<Vec<u8>>> {
        self.host
            .vault()
            .open(key, aad, s)
            .await?
            .map(Zeroizing::new)
            .ok_or(Fail::Stored)
    }

    async fn seal_device(
        &self,
        key: Sealing,
        info: &DeviceInfo,
        secret: &[u8],
        history: &[u8],
        packages: &[u8],
    ) -> Done<DeviceRow> {
        Ok(DeviceRow {
            v: One,
            id: info.id.clone(),
            username: info.username.clone(),
            signature_pub: info.signature_pub.clone(),
            history_pub: info.history_pub.clone(),
            shared: info.shared,
            secret: self
                .seal(key, &device_aad("secret", &info.id), secret)
                .await?,
            history: self
                .seal(key, &device_aad("history", &info.id), history)
                .await?,
            packages: self
                .seal(key, &device_aad("packages", &info.id), packages)
                .await?,
        })
    }

    /// The device's secrets: its signature seed, its history seed and its KeyPackage store.
    async fn open_device(
        &self,
        key: Sealing,
        row: &DeviceRow,
    ) -> Done<(Seed, Seed, Zeroizing<Vec<u8>>)> {
        let secret = self
            .unseal(key, &device_aad("secret", &row.id), &row.secret)
            .await?;
        let history = self
            .unseal(key, &device_aad("history", &row.id), &row.history)
            .await?;
        let packages = self
            .unseal(key, &device_aad("packages", &row.id), &row.packages)
            .await?;
        let secret = seed_of(&secret).ok_or(Fail::Stored)?;
        let history = seed_of(&history).ok_or(Fail::Stored)?;
        Ok((secret, history, packages))
    }

    /// The device row and the key its secrets are sealed with, with its engine loaded.
    pub(crate) async fn ready(&self) -> Done<(DeviceRow, Sealing)> {
        self.opened()?;
        if self.st.borrow().mls.is_some() {
            let st = self.st.borrow();
            if let (Some(row), Some(sealing)) = (st.row.clone(), st.sealing) {
                return Ok((row, sealing));
            }
        }
        let _turn = self.turns.take("ready").await;
        let (row, sealing, loaded) = {
            let st = self.st.borrow();
            (st.row.clone(), st.sealing, st.mls.is_some())
        };
        let row = row.ok_or(Fail::NoDevice)?;
        let sealing = sealing.ok_or(Fail::Locked)?;
        if !loaded {
            let (secret, _, packages) = self.open_device(sealing, &row).await?;
            let identity = Identity {
                kind: Kind::Device,
                username: row.username.clone(),
                device_id: row.id.clone(),
            };
            let mut mls = client::Device::new(identity, Some(*secret))?;
            if !packages.is_empty() {
                mls.import_packages(&packages)?;
            }
            self.st.borrow_mut().mls = Some(mls);
            if let Err(e) = self.load_groups(sealing).await {
                self.st.borrow_mut().mls = None;
                return Err(e);
            }
        }
        Ok((row, sealing))
    }

    pub(crate) fn turns(&self) -> &Turns {
        &self.turns
    }

    pub(super) fn knows_application(&self, id: &str) -> bool {
        self.st.borrow().applications.contains(id)
    }

    /// The account-certified application behind a verified message signer, including on past messages.
    pub fn signing_application(
        &self,
        signer: &super::content::Signer<'_>,
    ) -> Option<application::Application> {
        self.st
            .borrow()
            .applications
            .signing_application(signer)
            .cloned()
    }

    /// Block sends to these leaves from invalidation until their records verify again.
    pub(super) fn invalidate_applications(&self, user: Option<&str>) {
        let mut st = self.st.borrow_mut();
        let ids = st.applications.devices(user);
        st.unchecked_applications.extend(ids);
    }

    pub(super) fn withhold_application(&self, device: &str) {
        self.st
            .borrow_mut()
            .unchecked_applications
            .insert(device.to_owned());
    }

    pub(super) async fn remember_application(&self, grant: Verified) -> Done<bool> {
        let _turn = self.turns.take(meta::APPLICATIONS).await;
        let device = grant.device_id().to_owned();
        let mut book = self.st.borrow().applications.clone();
        if !book.accept(grant) {
            return Ok(false);
        }
        if book != self.st.borrow().applications {
            self.write_meta(meta::APPLICATIONS, Some(&book)).await?;
            self.st.borrow_mut().applications = book;
        }
        self.st.borrow_mut().unchecked_applications.remove(&device);
        Ok(true)
    }

    /// Check this device against the signed directory without receiving the
    /// account's private keys. Pin the first owner key and follow signed rotations.
    pub async fn application_chats(
        &self,
        app_id: &str,
        dir: &api::Directory,
    ) -> Done<Option<application::ChatList>> {
        let Some(local) = self.device()? else {
            return Err(Fail::NoDevice);
        };
        if local.shared || self.identity().await?.is_some() {
            return Ok(None);
        }
        let _turn = self.turns.take(meta::APPLICATION_OWNER).await;
        self.withhold_application(&local.id);
        let Some(device) = dir.devices.iter().find(|d| d.id == local.id) else {
            return Ok(None);
        };
        let (Some(aek), Some(seq)) = (&dir.identity_pub, dir.identity_seq) else {
            return Ok(None);
        };
        if device.signature_pub != local.signature_pub
            || device.history_pub != local.history_pub
            || device.cert.as_ref().is_none_or(|c| c.identity_seq != seq)
        {
            return Ok(None);
        }
        let Some(verified) = application::checked(&local.username, device, aek) else {
            return Ok(None);
        };
        if verified.application().id != app_id || verified.chats().groups.is_empty() {
            return Ok(None);
        }
        let pinned = self.meta::<(String, u32)>(meta::APPLICATION_OWNER).await?;
        if let Some((public, seq)) = &pinned {
            let key = HeldKey {
                public: public.clone(),
                seq: *seq,
            };
            if own_key_alarm(&local.username, Some(&key), *seq, dir).is_some() {
                return Ok(None);
            }
        }
        let chats = verified.chats().clone();
        if !self.remember_application(verified).await? {
            return Ok(None);
        }
        if pinned.as_ref().is_none_or(|(k, s)| k != aek || *s != seq) {
            self.write_meta(meta::APPLICATION_OWNER, Some(&(aek, seq)))
                .await?;
        }
        Ok(Some(chats))
    }

    pub(super) fn applications_allow(&self, g: &client::Gid, gid: &str, scope: &str) -> Done<bool> {
        let st = self.st.borrow();
        if st.applications.is_empty() && st.unchecked_applications.is_empty() {
            return Ok(true);
        }
        let members = st.mls.as_ref().ok_or(Fail::NoDevice)?.members(g)?;
        Ok(members.iter().all(|leaf| {
            !st.unchecked_applications.contains(&leaf.identity.device_id)
                && st.applications.allows(leaf, gid, scope)
        }))
    }

    pub(crate) fn watching(&self, gid: &str) -> bool {
        self.st.borrow().calls.contains(gid)
    }

    /// Starts or stops holding the call roots of `gid`'s ended epochs for the grace window.
    pub fn call_watch(&self, gid: &str, on: bool) {
        let mut st = self.st.borrow_mut();
        match on {
            true => {
                st.calls.insert(gid.to_owned());
            }
            false => {
                st.calls.remove(gid);
                st.held.remove(gid);
            }
        }
    }

    pub(crate) fn hold_call_root(&self, gid: &str, epoch: u64, root: &[u8]) {
        let until = self.host.device_now_ms() + super::groups::FRAME_KEY_GRACE_MS;
        self.st
            .borrow_mut()
            .held
            .entry(gid.to_owned())
            .or_default()
            .insert(epoch, (Zeroizing::new(root.to_vec()), until));
    }

    pub(crate) fn call_roots(&self, gid: &str) -> BTreeMap<u64, Zeroizing<Vec<u8>>> {
        let now = self.host.device_now_ms();
        let mut st = self.st.borrow_mut();
        let Some(held) = st.held.get_mut(gid) else {
            return BTreeMap::new();
        };
        held.retain(|_, (_, until)| *until > now);
        held.iter()
            .map(|(e, (root, _))| (*e, root.clone()))
            .collect()
    }

    pub(crate) fn mark_seen(&self, gid: &str, epoch: u64, id: u64) {
        let mut st = self.st.borrow_mut();
        let at = st.seen.get(gid).copied();
        if at.is_none_or(|(e, highest)| e != epoch || highest < id) {
            st.seen.insert(gid.to_owned(), (epoch, id));
        }
    }

    pub(crate) fn take_seen(&self, gid: &str) -> Option<(u64, u64)> {
        self.st.borrow_mut().seen.remove(gid)
    }

    pub(crate) fn clear_roots(&self) {
        self.st.borrow_mut().roots.clear();
    }

    pub(crate) fn with_mls<T>(&self, f: impl FnOnce(&mut client::Device) -> T) -> Done<T> {
        let mut st = self.st.borrow_mut();
        let mls = st.mls.as_mut().ok_or(Fail::NoDevice)?;
        Ok(f(mls))
    }

    /// Writes the device's KeyPackage store back, sealed, before its KeyPackages leave.
    pub(crate) async fn persist_packages(&self, row: &DeviceRow, sealing: Sealing) -> Done<()> {
        let (secret, history, _) = self.open_device(sealing, row).await?;
        let packages = Zeroizing::new(self.with_mls(|m| m.export_packages())?);
        let next = self
            .seal_device(
                sealing,
                &DeviceInfo::of(row),
                &secret[..],
                &history[..],
                &packages,
            )
            .await?;
        self.write_meta(meta::DEVICE, Some(&next)).await?;
        self.st.borrow_mut().row = Some(next);
        Ok(())
    }

    pub fn device(&self) -> Done<Option<DeviceInfo>> {
        self.opened()?;
        Ok(self.st.borrow().row.as_ref().map(DeviceInfo::of))
    }

    /// Opens a shared computer's device with the share its session holds.
    pub async fn unlock(&self, share: &str) -> Done<bool> {
        self.opened()?;
        let row = self.st.borrow().row.clone();
        let (Some(row), Some(raw)) = (row.filter(|r| r.shared), codec::unb64u(share)) else {
            return Ok(false);
        };
        let key = self.host.vault().shared(&raw).await?;
        if self.open_device(key, &row).await.is_err() {
            return Ok(false);
        }
        self.st.borrow_mut().sealing = Some(key);
        Ok(true)
    }

    /// Makes this device: a device id, its signature key and its history key.
    pub async fn new_device(
        &self,
        username: &str,
        shared: bool,
        share: Option<&str>,
    ) -> Done<DeviceInfo> {
        self.opened()?;
        let raw = share.and_then(codec::unb64u);
        if shared && raw.is_none() {
            return Err(Fail::Locked);
        }
        let sealing = match &raw {
            Some(raw) => self.host.vault().shared(raw).await?,
            None => Sealing::Own,
        };
        let id = codec::hex(&self.random::<16>());
        let identity = Identity {
            kind: Kind::Device,
            username: username.to_owned(),
            device_id: id.clone(),
        };
        Identity::parse(&identity.to_bytes())?;
        let signer = Zeroizing::new(self.random::<32>());
        let history = Zeroizing::new(self.random::<32>());
        let mls = client::Device::new(identity, Some(*signer))?;
        let info = DeviceInfo {
            id,
            username: username.to_owned(),
            signature_pub: codec::b64u(&mls.signature_pub()),
            history_pub: codec::b64u(&kem_pub_of(&history)),
            shared,
        };
        let packages = mls.export_packages();
        let row = self
            .seal_device(sealing, &info, &signer[..], &history[..], &packages)
            .await?;
        self.write_meta(meta::DEVICE, Some(&row)).await?;
        let mut st = self.st.borrow_mut();
        st.row = Some(row);
        st.sealing = Some(sealing);
        st.mls = Some(mls);
        Ok(info)
    }

    /// Whether this storage holds a device made before the profile's keys became hybrid: its
    /// signature key is a bare Ed25519 key.
    pub fn older(&self) -> Done<bool> {
        self.opened()?;
        let st = self.st.borrow();
        Ok(st
            .row
            .as_ref()
            .and_then(|r| codec::unb64u(&r.signature_pub))
            .is_some_and(|k| k.len() == 32))
    }

    /// Drops what the older device of this storage kept as itself (its groups' MLS states, the
    /// account key, its backup keys and approval request), keeping the epochs it read so they
    /// still open. The device that succeeds it is made next.
    pub async fn retire(&self) -> Done<()> {
        self.opened()?;
        {
            let mut st = self.st.borrow_mut();
            st.mls = None;
            st.seen.clear();
            st.roots.clear();
        }
        let mut changes = vec![Write::Clear {
            store: StoreName::Groups,
        }];
        for name in [meta::IDENTITY, meta::BACKUP, meta::OLD_ASK, meta::ASK] {
            changes.push(Write::Delete {
                store: StoreName::Meta,
                key: Key::text(name),
            });
        }
        Ok(self.host.store().write(changes).await?)
    }

    /// Signs with the device's signature key.
    pub async fn sign(&self, msg: &[u8]) -> Done<Vec<u8>> {
        self.ready().await?;
        self.with_mls(|m| m.sign(msg))
    }

    /// `n` new KeyPackages (base64url), kept in storage before they are handed out.
    pub async fn key_packages(
        &self,
        n: u32,
        last_resort: bool,
        now: u64,
        days: u32,
    ) -> Done<Vec<String>> {
        let (row, sealing) = self.ready().await?;
        let made = self.with_mls(|m| m.key_packages(n as usize, last_resort, now, days))??;
        self.persist_packages(&row, sealing).await?;
        Ok(made.iter().map(|k| codec::b64u(k)).collect())
    }

    /// Wipes the device's keys and its storage, and opens the storage again empty.
    pub async fn reset(&self) -> Done<()> {
        self.opened()?;
        *self.st.borrow_mut() = State::default();
        self.host.store().wipe().await?;
        self.host.vault().ready().await?;
        let mut st = self.st.borrow_mut();
        st.open = true;
        st.sealing = Some(Sealing::Own);
        Ok(())
    }

    /// Wipes the device's keys and its storage, and lets the storage go.
    pub async fn forget(&self) -> Done<()> {
        *self.st.borrow_mut() = State::default();
        Ok(self.host.store().wipe().await?)
    }

    /// The account key this device holds, public half only.
    pub async fn identity(&self) -> Done<Option<HeldKey>> {
        self.opened()?;
        Ok(self
            .meta::<IdentityRow>(meta::IDENTITY)
            .await?
            .map(|r| HeldKey {
                public: r.public,
                seq: r.seq,
            }))
    }

    /// The highest account values this device has seen for its own account.
    pub async fn marks(&self) -> Done<Option<Marks>> {
        self.opened()?;
        self.meta(meta::MARKS).await
    }

    pub async fn note_marks(&self, identity_seq: u32, account_at: u64) -> Done<()> {
        self.opened()?;
        self.raise(identity_seq, account_at, None).await
    }

    async fn raise(
        &self,
        identity_seq: u32,
        account_at: u64,
        backup: Option<(u32, &str)>,
    ) -> Done<()> {
        let m = self.meta::<Marks>(meta::MARKS).await?.unwrap_or_default();
        let newer = backup.filter(|(v, _)| *v >= m.backup_version.unwrap_or(0));
        let next = Marks {
            v: One,
            identity_seq: identity_seq.max(m.identity_seq),
            account_at: account_at.max(m.account_at),
            backup_version: newer.map(|(v, _)| v).or(m.backup_version),
            phrase_pub: newer.map(|(_, p)| p.to_owned()).or(m.phrase_pub),
        };
        self.write_meta(meta::MARKS, Some(&next)).await
    }

    /// What this device trusts about other accounts, by username.
    pub async fn trust(&self) -> Done<Vec<TrustRecord>> {
        Ok(self.trusted().await?.into_values().collect())
    }

    async fn trusted(&self) -> Done<BTreeMap<String, TrustRecord>> {
        self.opened()?;
        loop {
            let writes = {
                let st = self.st.borrow();
                if let Some(t) = &st.trust {
                    return Ok(t.clone());
                }
                st.trust_writes
            };
            let all: Vec<TrustRecord> = self.host.store().all(StoreName::Trust, None).await?;
            let mut st = self.st.borrow_mut();
            if st.trust_writes != writes {
                continue;
            }
            let read: BTreeMap<String, TrustRecord> = all
                .into_iter()
                .filter(TrustRecord::fits)
                .map(|r| (r.username.clone(), r))
                .collect();
            return Ok(st.trust.get_or_insert(read).clone());
        }
    }

    async fn write_trust(&self, rows: &[TrustRecord]) -> Done<()> {
        let rows: Vec<&TrustRecord> = rows.iter().filter(|r| r.fits()).collect();
        let mut changes = Vec::new();
        for r in &rows {
            changes.push(Write::Put {
                store: StoreName::Trust,
                key: None,
                value: self.host.store().value(*r)?,
            });
        }
        self.host.store().write(changes).await?;
        let mut st = self.st.borrow_mut();
        st.trust_writes += 1;
        if let Some(t) = &mut st.trust {
            for r in rows {
                t.insert(r.username.clone(), r.clone());
            }
        }
        Ok(())
    }

    pub async fn put_trust(&self, r: &TrustRecord) -> Done<()> {
        self.opened()?;
        let _turn = self.turns.take(TRUST).await;
        self.write_trust(std::slice::from_ref(r)).await
    }

    /// Takes `username`'s directory entry: what changed, and the record when it changed.
    pub async fn see_trust(
        &self,
        username: &str,
        dir: &api::Directory,
    ) -> Done<(Observed, Option<TrustRecord>)> {
        let Some(seen) = trust::seen_of(username, dir) else {
            return Ok((Observed::None, None));
        };
        let _turn = self.turns.take(TRUST).await;
        let have = self.trusted().await?.remove(username);
        let (next, event) = trust::observe(username, have.as_ref(), &seen, self.now_ms_i64());
        if have.as_ref() == Some(&next) {
            return Ok((event, None));
        }
        self.write_trust(std::slice::from_ref(&next)).await?;
        Ok((event, Some(next)))
    }

    /// Changes the record of `username` when there is one: the record after.
    pub async fn edit_trust(&self, username: &str, edit: TrustEdit) -> Done<Option<TrustRecord>> {
        let _turn = self.turns.take(TRUST).await;
        let Some(r) = self.trusted().await?.remove(username) else {
            return Ok(None);
        };
        let next = match edit {
            TrustEdit::Verify(aek) => trust::verify(&r, &aek, self.now_ms_i64()),
            TrustEdit::Ack(device) => trust::ack(&r, &device),
            TrustEdit::Block(device, on) => trust::block(&r, &device, on),
        };
        self.write_trust(std::slice::from_ref(&next)).await?;
        Ok(Some(next))
    }

    fn now_ms_i64(&self) -> i64 {
        i64::try_from(self.host.now_ms()).unwrap_or(i64::MAX)
    }

    /// Makes an account key, held here until `keep_identity`, with the account record it signs
    /// at `at` (instance seconds).
    pub fn new_identity(&self, username: &str, at: u64, approved_only: bool) -> Done<NewIdentity> {
        self.opened()?;
        let seed = Zeroizing::new(self.random::<32>());
        let msg = codec::account_bytes(username, approved_only, at)?;
        let made = NewIdentity {
            identity_pub: pub_of(&seed),
            account: AccountRecord {
                approved_only,
                at,
                sig: signed_by(&seed, &msg),
            },
        };
        self.st.borrow_mut().fresh = Some(seed);
        Ok(made)
    }

    fn fresh(&self) -> Done<Seed> {
        self.st.borrow().fresh.clone().ok_or(Fail::NoIdentity)
    }

    fn cert_of(
        seed: &[u8; 32],
        username: &str,
        device_id: &str,
        signature_pub: &str,
        history_pub: &str,
        issued_at: u64,
        seq: u32,
    ) -> Done<Cert> {
        let msg = codec::cert_bytes(
            Kind::Device,
            username,
            device_id,
            &key_bytes(signature_pub)?,
            &key_bytes(history_pub)?,
            issued_at,
            seq,
        )?;
        Ok(Cert {
            v: None,
            app: None,
            issued_at,
            identity_seq: seq,
            sig: signed_by(seed, &msg),
        })
    }

    /// This device's own certificate, signed with the key `new_identity` made, as `seq`.
    pub async fn certify_self(&self, issued_at: u64, seq: u32) -> Done<Cert> {
        let (row, _) = self.ready().await?;
        let fresh = self.fresh()?;
        Self::cert_of(
            &fresh,
            &row.username,
            &row.id,
            &row.signature_pub,
            &row.history_pub,
            issued_at,
            seq,
        )
    }

    async fn open_identity(&self, sealing: Sealing, device: &str, row: &IdentityRow) -> Done<Seed> {
        let sk = self
            .unseal(sealing, &device_aad("aek", device), &row.sk)
            .await?;
        seed_of(&sk).ok_or(Fail::Stored)
    }

    /// This device's own certificate, signed with the account key it holds when that is the
    /// account's `public` at `seq`; `None` otherwise.
    pub async fn certify_held(&self, issued_at: u64, public: &str, seq: u32) -> Done<Option<Cert>> {
        let (row, sealing) = self.ready().await?;
        let held = self.meta::<IdentityRow>(meta::IDENTITY).await?;
        let Some(id) = held.filter(|id| id.public == public && id.seq == seq) else {
            return Ok(None);
        };
        if !profile_key_text(&id.public) {
            return Ok(None);
        }
        let sk = self.open_identity(sealing, &row.id, &id).await?;
        Self::cert_of(
            &sk,
            &row.username,
            &row.id,
            &row.signature_pub,
            &row.history_pub,
            issued_at,
            seq,
        )
        .map(Some)
    }

    /// Hands the account over from `old_pub` to the key `new_identity` made, as `new_seq`: the
    /// old key's signature when this device holds it, and certificates of `devices` under the
    /// new key issued at `issued_at`.
    pub async fn rotate_to(
        &self,
        username: &str,
        old_pub: &str,
        new_seq: u32,
        issued_at: u64,
        devices: &[(String, String, String)],
    ) -> Done<(IdentityRotation, Vec<DeviceCert>)> {
        self.opened()?;
        let fresh = self.fresh()?;
        let new_key = SignatureKeys::from_seed(&fresh).public().to_vec();
        let (row, sealing) = {
            let st = self.st.borrow();
            (st.row.clone(), st.sealing)
        };
        let held = match (&row, sealing) {
            (Some(_), Some(_)) => self.meta::<IdentityRow>(meta::IDENTITY).await?,
            _ => None,
        };
        let mut sig = None;
        if let (Some(id), Some(row), Some(sealing)) = (held, &row, sealing)
            && id.public == old_pub
            && profile_key_text(old_pub)
        {
            let sk = self.open_identity(sealing, &row.id, &id).await?;
            let msg = codec::rotate_bytes(username, &key_bytes(old_pub)?, &new_key, new_seq)?;
            sig = Some(signed_by(&sk, &msg));
        }
        let mut certs = Vec::new();
        for (id, signature_pub, history_pub) in devices {
            if !profile_key_text(signature_pub) {
                continue;
            }
            certs.push(DeviceCert {
                chat_list: None,
                device_id: id.clone(),
                cert: Self::cert_of(
                    &fresh,
                    username,
                    id,
                    signature_pub,
                    history_pub,
                    issued_at,
                    new_seq,
                )?,
            });
        }
        Ok((
            IdentityRotation {
                old_pub: old_pub.to_owned(),
                sig,
            },
            certs,
        ))
    }

    /// The account key this device holds, of the profile's suite: a key of an older suite signs
    /// nothing new.
    pub(crate) async fn held_key(&self) -> Done<(DeviceRow, Sealing, IdentityRow, Seed)> {
        let (row, sealing) = self.ready().await?;
        let id = self
            .meta::<IdentityRow>(meta::IDENTITY)
            .await?
            .filter(|id| profile_key_text(&id.public))
            .ok_or(Fail::NoIdentity)?;
        let sk = self.open_identity(sealing, &row.id, &id).await?;
        Ok((row, sealing, id, sk))
    }

    /// The account record saying whether only approved devices may read, signed at `at` by the
    /// key this device holds.
    pub async fn sign_account(&self, approved_only: bool, at: u64) -> Done<AccountRecord> {
        let (row, _, _, sk) = self.held_key().await?;
        let msg = codec::account_bytes(&row.username, approved_only, at)?;
        Ok(AccountRecord {
            approved_only,
            at,
            sig: signed_by(&sk, &msg),
        })
    }

    /// Keeps the key `new_identity` made, which the instance took as `seq`.
    pub async fn keep_identity(&self, seq: u32) -> Done<()> {
        let (row, sealing) = self.ready().await?;
        let fresh = self.fresh()?;
        let sk = self
            .seal(sealing, &device_aad("aek", &row.id), &fresh[..])
            .await?;
        let kept = IdentityRow {
            v: One,
            public: pub_of(&fresh),
            seq,
            sk,
        };
        self.write_meta(meta::IDENTITY, Some(&kept)).await?;
        self.st.borrow_mut().fresh = None;
        self.raise(seq, 0, None).await
    }

    pub fn drop_identity(&self) {
        self.st.borrow_mut().fresh = None;
    }

    /// The account key's record revoking device `device_id` at `at` (instance seconds).
    pub async fn sign_revoke(&self, device_id: &str, at: u64) -> Done<api::RevokeRecord> {
        let (row, _, _, sk) = self.held_key().await?;
        let msg = codec::revoke_bytes(&row.username, device_id, at)?;
        Ok(api::RevokeRecord {
            at,
            sig: signed_by(&sk, &msg),
        })
    }

    /// This pending device's request to be approved: the code, made once and kept until a
    /// bundle opens.
    pub async fn ask(&self) -> Done<String> {
        let (row, sealing) = self.ready().await?;
        let aad = device_aad("ask code", &row.id);
        if let Some(have) = self.meta::<AskRow>(meta::ASK).await? {
            return Ok(codec::b64u(&self.unseal(sealing, &aad, &have.code).await?));
        }
        let code = Zeroizing::new(self.random::<16>());
        let kept = AskRow {
            v: One,
            code: self.seal(sealing, &aad, &code[..]).await?,
        };
        self.write_meta(meta::ASK, Some(&kept)).await?;
        Ok(codec::b64u(&code[..]))
    }

    /// The items keys this device holds, newest first; `None` without a backup.
    pub(crate) async fn items_keys(
        &self,
        row: &DeviceRow,
        sealing: Sealing,
    ) -> Done<Option<(BackupRow, Vec<(u32, Zeroizing<Vec<u8>>)>)>> {
        let Some(b) = self.meta::<BackupRow>(meta::BACKUP).await? else {
            return Ok(None);
        };
        let mut keys = Vec::new();
        for k in &b.keys {
            let key = self
                .unseal(sealing, &items_aad(&row.id, k.version), &k.key)
                .await?;
            keys.push((k.version, key));
        }
        keys.sort_by_key(|(v, _)| std::cmp::Reverse(*v));
        Ok(Some((b, keys)))
    }

    /// Every export kept for a group, oldest first; empty when one does not open.
    pub(crate) async fn read_exports(
        &self,
        sealing: Sealing,
        gid: &str,
    ) -> Done<Vec<(StoredExport, Zeroizing<Vec<u8>>)>> {
        let prefix = [Part::Text(gid.to_owned())];
        let rows: Vec<StoredExport> = self
            .host
            .store()
            .all(StoreName::Exports, Some(&prefix))
            .await?;
        let mut out = Vec::new();
        for e in rows {
            let content = self
                .host
                .vault()
                .open(sealing, &group_aad("content", gid, e.epoch), &e.content)
                .await?;
            let ok = [("ephemeral", &e.ephemeral), ("call", &e.call)];
            let mut whole = content.is_some();
            for (field, s) in ok {
                whole &= self
                    .host
                    .vault()
                    .open(sealing, &group_aad(field, gid, e.epoch), s)
                    .await?
                    .is_some();
            }
            match (whole, content) {
                (true, Some(content)) => out.push((e, Zeroizing::new(content))),
                _ => return Ok(Vec::new()),
            }
        }
        Ok(out)
    }

    async fn export_groups(&self) -> Done<Vec<String>> {
        let keys = self.host.store().keys(StoreName::Exports, None).await?;
        let mut out: Vec<String> = Vec::new();
        for k in keys {
            if let Key::Parts(parts) = k
                && let Some(Part::Text(gid)) = parts.first()
                && !out.contains(gid)
            {
                out.push(gid.clone());
            }
        }
        Ok(out)
    }

    /// Every epoch this device kept, per group, as runs.
    pub(crate) async fn kept_runs(&self, sealing: Sealing) -> Done<Vec<EpochsItem>> {
        let mut out = Vec::new();
        for gid in self.export_groups().await? {
            let kept: Vec<KeptEpoch> = self
                .read_exports(sealing, &gid)
                .await?
                .into_iter()
                .map(|(e, content)| KeptEpoch {
                    epoch: e.epoch,
                    content: codec::b64u(&content),
                    start: e.start,
                    end: e.end,
                })
                .collect();
            out.extend(runs::runs_of(&gid, &kept));
        }
        Ok(out)
    }

    /// Keeps the epochs `items` carry that this device doesn't have; answers how many.
    pub(crate) async fn keep_runs(&self, sealing: Sealing, items: &[EpochsItem]) -> Done<usize> {
        let mut added = 0;
        for it in items.iter().filter(|it| it.whole()) {
            let prefix = [Part::Text(it.group.clone())];
            let have = self
                .host
                .store()
                .keys(StoreName::Exports, Some(&prefix))
                .await?;
            let mut changes = Vec::new();
            for (i, e) in it.epochs.iter().enumerate() {
                let epoch = it.from + i as u64;
                let Some(content) = codec::unb64u(&e.s).filter(|c| c.len() == 32) else {
                    continue;
                };
                let key = Key::Parts(vec![Part::Text(it.group.clone()), Part::Num(epoch)]);
                if have.contains(&key) {
                    continue;
                }
                let content = Zeroizing::new(content);
                let row = StoredExport {
                    gid: it.group.clone(),
                    epoch,
                    content: self
                        .seal(sealing, &group_aad("content", &it.group, epoch), &content)
                        .await?,
                    ephemeral: self
                        .seal(sealing, &group_aad("ephemeral", &it.group, epoch), &[])
                        .await?,
                    call: self
                        .seal(sealing, &group_aad("call", &it.group, epoch), &[])
                        .await?,
                    start: e.start,
                    end: e.end,
                };
                changes.push(Write::Put {
                    store: StoreName::Exports,
                    key: None,
                    value: self.host.store().value(&row)?,
                });
                added += 1;
            }
            self.host.store().write(changes).await?;
        }
        Ok(added)
    }

    /// On an approved device: certifies the scanned pending device and seals this device's
    /// account secrets to its history key, with its code.
    pub async fn seal_approval(&self, d: &Scanned, issued_at: u64) -> Done<(Cert, String)> {
        let (row, sealing, id, sk) = self.held_key().await?;
        let held = self.items_keys(&row, sealing).await?;
        let history = match held {
            Some(_) => Vec::new(),
            None => approve::history_of(self.kept_runs(sealing).await?),
        };
        let sig_pub = key_bytes(&d.signature_pub)?;
        let history_pub = key_bytes(&d.history_pub)?;
        let cert_msg = codec::cert_bytes(
            Kind::Device,
            &row.username,
            &d.device_id,
            &sig_pub,
            &history_pub,
            issued_at,
            id.seq,
        )?;
        let trust: Vec<serde_json::Value> = self
            .trust()
            .await?
            .iter()
            .filter_map(|r| serde_json::to_value(r).ok())
            .collect();
        let bundle = Bundle {
            v: 1,
            code: d.code.clone(),
            identity_sk: codec::b64u(&sk[..]),
            identity_seq: i64::from(id.seq),
            items_keys: held.as_ref().map_or_else(Vec::new, |(_, keys)| {
                keys.iter()
                    .map(|(v, k)| ItemsKey {
                        version: i64::from(*v),
                        key: codec::b64u(k),
                    })
                    .collect()
            }),
            backup_version: held.as_ref().map(|(b, _)| i64::from(b.version)),
            phrase_pub: held.as_ref().map(|(b, _)| b.phrase_pub.clone()),
            trust: Some(trust),
            history: match history.is_empty() {
                true => None,
                false => Some(
                    history
                        .iter()
                        .filter_map(|r| serde_json::to_value(r).ok())
                        .collect(),
                ),
            },
        };
        let plain = Zeroizing::new(serde_json::to_vec(&bundle).map_err(|_| Fail::Invalid)?);
        let info = crate::hpke::approve_info(&row.username, &d.device_id, &sig_pub)?;
        let to = EncapsulationKey::decode(&history_pub).map_err(|_| Fail::Invalid)?;
        let sealed =
            rchat_crypto::hpke::seal(&to, &info, &[], &plain).map_err(|_| Fail::Invalid)?;
        Ok((
            Cert {
                v: None,
                app: None,
                issued_at,
                identity_seq: id.seq,
                sig: signed_by(&sk, &cert_msg),
            },
            codec::b64u(&sealed),
        ))
    }

    /// On the pending device: opens the bundle an approving device left. It installs the account
    /// key only when the code is the one this device showed and the key is the account's
    /// `identity_pub` at `identity_seq`.
    pub async fn open_approval(
        &self,
        secrets: &str,
        identity_pub: &str,
        identity_seq: u32,
    ) -> Done<Received> {
        let (row, sealing) = self.ready().await?;
        let have = self.meta::<AskRow>(meta::ASK).await?;
        let (Some(have), Some(sealed)) = (have, codec::unb64u(secrets)) else {
            return Ok(Received::BadCode);
        };
        let code = self
            .unseal(sealing, &device_aad("ask code", &row.id), &have.code)
            .await?;
        let (_, history, _) = self.open_device(sealing, &row).await?;
        let key = DecapsulationKey::from_seed(KEY_SUITE, &history);
        let info =
            crate::hpke::approve_info(&row.username, &row.id, &key_bytes(&row.signature_pub)?)?;
        let Ok(plain) = rchat_crypto::hpke::open(&key, &info, &[], &sealed) else {
            return Ok(Received::BadCode);
        };
        let plain = Zeroizing::new(plain);
        let Some(b) = Bundle::read(&plain) else {
            return Ok(Received::BadCode);
        };
        let sent = codec::unb64u(&b.code);
        let sk = codec::unb64u(&b.identity_sk).and_then(|s| seed_of(&s));
        let (Some(sent), Some(sk)) = (sent, sk) else {
            return Ok(Received::BadCode);
        };
        if !same_bytes(&sent, &code) {
            return Ok(Received::BadCode);
        }
        if pub_of(&sk) != identity_pub || b.identity_seq != i64::from(identity_seq) {
            return Ok(Received::BadCode);
        }
        let kept = IdentityRow {
            v: One,
            public: identity_pub.to_owned(),
            seq: identity_seq,
            sk: self
                .seal(sealing, &device_aad("aek", &row.id), &sk[..])
                .await?,
        };
        self.write_meta(meta::IDENTITY, Some(&kept)).await?;
        let restored = trust::records(b.trust.as_deref().unwrap_or_default());
        self.merge_trust(&restored).await?;
        let items: Vec<(u32, Zeroizing<Vec<u8>>)> = b
            .items_keys
            .iter()
            .filter_map(|k| {
                let key = codec::unb64u(&k.key).filter(|key| key.len() == 32)?;
                Some((u32::try_from(k.version).ok()?, Zeroizing::new(key)))
            })
            .collect();
        let backup = match (b.backup_version, &b.phrase_pub) {
            (Some(v), Some(p)) if !items.is_empty() => {
                u32::try_from(v).ok().map(|v| (v, p.as_str()))
            }
            _ => None,
        };
        if let Some((version, phrase_pub)) = backup {
            let mut keys = Vec::new();
            for (v, key) in &items {
                keys.push(ItemsKeyRow {
                    version: *v,
                    key: self.seal(sealing, &items_aad(&row.id, *v), key).await?,
                });
            }
            let kept = BackupRow {
                v: One,
                version,
                phrase_pub: phrase_pub.to_owned(),
                keys,
            };
            self.write_meta(meta::BACKUP, Some(&kept)).await?;
        }
        self.keep_runs(sealing, &b.runs()).await?;
        self.write_meta::<AskRow>(meta::ASK, None).await?;
        self.raise(identity_seq, 0, backup).await?;
        Ok(Received::Installed)
    }
}

/// The flows that set a device up and approve others, over the instance's routes.
impl<H: Host> Core<H> {
    async fn unlock_from(&self, id: &str) -> Done<()> {
        let share = self.host.net().share(id).await?.share;
        match self.unlock(&share).await? {
            true => Ok(()),
            false => Err(Fail::Locked),
        }
    }

    // Registers this device: a new one, or `local`, one this storage made whose registration
    // was cut short. Its keys are made first and the account key (`first`) is set only then, so
    // a setup cut short leaves no account key that no device holds.
    async fn register<R: Reauth>(
        &self,
        o: SetUp<'_>,
        first: Option<(&R, Option<String>)>,
        local: Option<DeviceInfo>,
        account: Option<HeldKey>,
    ) -> Done<Setup> {
        let SetUp {
            username,
            shared,
            label,
            limits,
        } = o;
        let now = self.now_secs();
        let share = (shared && local.is_none()).then(|| codec::b64u(&self.random::<32>()));
        let dev = match &local {
            Some(d) => d.clone(),
            None => self.new_device(username, shared, share.as_deref()).await?,
        };
        let days = limits.keypackage_days;
        let n = limits.keypackages_per_device.clamp(1, UPLOAD_MAX);
        let keypackages = self.key_packages(n, false, now, days).await?;
        let last_resort = self
            .key_packages(1, true, now, days)
            .await?
            .pop()
            .ok_or(Fail::Protocol(crate::Error::KeyPackage))?;
        let mut cert = None;
        if let Some((reauth, from)) = first {
            let made = self.new_identity(username, now, false)?;
            let put = async {
                let reauth = reauth.reauth().await?;
                let body = api::IdentityPut {
                    identity_pub: made.identity_pub.clone(),
                    account: made.account.clone(),
                    rotation: from.map(|old_pub| IdentityRotation { old_pub, sig: None }),
                    certs: None,
                    reauth,
                };
                Ok::<_, Fail>(self.host.net().put_identity(&body).await?.identity_seq)
            };
            match put.await {
                Ok(seq) => {
                    cert = Some(self.certify_self(now, seq).await?);
                    self.keep_identity(seq).await?;
                }
                Err(e) => {
                    self.drop_identity();
                    if e.status() != Some(409) {
                        return Err(e);
                    }
                }
            }
        } else if let (Some(_), Some(account)) = (&local, &account) {
            cert = self.certify_held(now, &account.public, account.seq).await?;
        }
        let out = self
            .host
            .net()
            .register_device(&api::DeviceNew {
                device_id: dev.id,
                signature_pub: dev.signature_pub,
                history_pub: dev.history_pub,
                label: label.to_owned(),
                shared,
                share,
                cert,
                keypackages,
                last_resort,
            })
            .await?;
        Ok(Setup::Registered {
            active: out.device.state == "active",
            renewed: false,
        })
    }

    async fn listed(&self, username: &str, id: &str) -> Done<bool> {
        let dir = self.host.net().directory(username).await?;
        Ok(dir.devices.iter().any(|x| x.id == id))
    }

    /// Sets this device up for `username`. Keys kept from an earlier session bind the new
    /// session to them; otherwise a new device registers. The account's first device makes the
    /// account's key, which needs `reauth`: without it the answer is `First` and nothing is
    /// made. A shared computer's keys open only with the share its session holds.
    pub async fn set_up<R: Reauth>(&self, o: SetUp<'_>, reauth: Option<&R>) -> Done<Setup> {
        let username = o.username;
        let local = self.device()?;
        let me = self.host.net().me().await?;
        let mine = local.clone().filter(|l| l.username == username);
        if mine.is_some() && self.older()? {
            return self.succeed(o, reauth, &me).await;
        }
        if let Some(local) = mine {
            if me.device.as_ref().is_some_and(|d| d.id == local.id) {
                if local.shared {
                    self.unlock_from(&local.id).await?;
                }
                return Ok(Setup::Bound);
            }
            if me.device.is_none() {
                let bound = async {
                    let nonce = self.host.net().bind_challenge(&local.id).await?.nonce;
                    let msg = codec::bind_bytes(username, &local.id, &nonce)?;
                    let sig = codec::b64u(&self.sign(&msg).await?);
                    self.host
                        .net()
                        .bind(&local.id, &api::BindReq { nonce, sig })
                        .await?;
                    if local.shared {
                        self.unlock_from(&local.id).await?;
                    }
                    Ok::<_, Fail>(())
                };
                match bound.await {
                    Ok(()) => return Ok(Setup::Bound),
                    Err(e) if e.status() == Some(404) => {}
                    Err(e) => return Err(e),
                }
            }
            if !local.shared && !self.listed(username, &local.id).await? {
                return self.resume(o, reauth, &me, local).await;
            }
            self.reset().await?;
        } else if local.is_some() {
            self.reset().await?;
        }
        if let Some(d) = &me.device {
            self.host.net().revoke(&d.id, &RevokeReq::default()).await?;
        }
        if me.account.is_none() && reauth.is_none() {
            return Ok(Setup::First { renewed: false });
        }
        let first = match (&me.account, reauth) {
            (None, Some(r)) => Some((r, None)),
            _ => None,
        };
        self.register(o, first, None, None).await
    }

    // A device this storage made whose registration was cut short (the instance never listed
    // it) registers as it is, keeping what the storage holds, and certifies itself with the
    // account key it holds when that is the account's. An account key of the older suite moves
    // first, which needs `reauth`; the instance then supersedes the devices of that key.
    async fn resume<R: Reauth>(
        &self,
        o: SetUp<'_>,
        reauth: Option<&R>,
        me: &E2eeMe,
        local: DeviceInfo,
    ) -> Done<Setup> {
        let account = me.account.as_ref();
        let current = account.is_some_and(|a| profile_key_text(&a.identity_pub));
        let older = account.is_some() && !current;
        if !current && reauth.is_none() {
            return Ok(Setup::First { renewed: older });
        }
        if let (Some(d), true) = (&me.device, current) {
            self.host.net().revoke(&d.id, &RevokeReq::default()).await?;
        }
        let first = match (current, reauth) {
            (false, Some(r)) => Some((r, account.map(|a| a.identity_pub.clone()))),
            _ => None,
        };
        let held = account.filter(|_| current).map(|a| HeldKey {
            public: a.identity_pub.clone(),
            seq: a.identity_seq,
        });
        let unshared = SetUp { shared: false, ..o };
        let out = self.register(unshared, first, Some(local), held).await?;
        Ok(match out {
            Setup::Registered { active, .. } if older => Setup::Registered {
                active,
                renewed: true,
            },
            other => other,
        })
    }

    // A device made before the account keys became hybrid registers again in the same storage,
    // keeping the epochs it read. Under an account key of the hybrid suite it waits for approval
    // like any new device. Under a key of the older suite it makes the account's new key first,
    // which needs `reauth` (without it the answer is `First` and nothing changes); the instance
    // then supersedes every device of the older key.
    async fn succeed<R: Reauth>(
        &self,
        o: SetUp<'_>,
        reauth: Option<&R>,
        me: &E2eeMe,
    ) -> Done<Setup> {
        let account = me.account.as_ref();
        let current = account.is_some_and(|a| profile_key_text(&a.identity_pub));
        if !current && reauth.is_none() {
            return Ok(Setup::First { renewed: true });
        }
        self.retire().await?;
        let first = match (current, reauth) {
            (false, Some(r)) => Some((r, account.map(|a| a.identity_pub.clone()))),
            _ => None,
        };
        let out = self.register(o, first, None, None).await?;
        Ok(match out {
            Setup::Registered { active, .. } => Setup::Registered {
                active,
                renewed: true,
            },
            other => other,
        })
    }

    /// What an approved device of `username` scanned: a pending device of its own account whose
    /// keys are the ones the directory lists.
    pub async fn check_scan(&self, username: &str, q: &ApproveQr) -> Done<Checked> {
        if q.username != username {
            return Ok(Checked::Mismatch);
        }
        let dir = self.host.net().directory(username).await?;
        let Some(device) = dir
            .devices
            .into_iter()
            .find(|x| x.id == q.device_id && x.state == "pending")
        else {
            return Ok(Checked::NotPending);
        };
        match approve::keys_hash(&device.signature_pub, &device.history_pub) {
            Some(keys) if keys == q.keys => Ok(Checked::Ok(Box::new(device))),
            _ => Ok(Checked::Mismatch),
        }
    }

    /// Approves the scanned device: certifies it with the account's key and leaves it the key,
    /// sealed to its history key with its code.
    pub async fn approve_by_qr(&self, username: &str, q: &ApproveQr) -> Done<Approved> {
        let device = match self.check_scan(username, q).await? {
            Checked::Ok(d) => *d,
            Checked::Mismatch => return Ok(Approved::Mismatch),
            Checked::NotPending => return Ok(Approved::NotPending),
        };
        let scanned = Scanned {
            device_id: q.device_id.clone(),
            signature_pub: device.signature_pub,
            history_pub: device.history_pub,
            code: q.code.clone(),
        };
        let (cert, secrets) = self.seal_approval(&scanned, self.now_secs()).await?;
        match self
            .host
            .net()
            .approve(&q.device_id, &api::ApproveReq { cert, secrets })
            .await
        {
            Ok(_) => Ok(Approved::Approved),
            Err(NetError::Status(404)) => Ok(Approved::NotPending),
            Err(e) => Err(e.into()),
        }
    }

    /// On the pending device, once approved: takes the bundle the approving device left, checks
    /// its own certificate under the account's key, and installs the key when the code is its
    /// own.
    pub async fn receive_approval(&self, username: &str, device_id: &str) -> Done<Received> {
        let secrets = self.host.net().approval(device_id).await?.secrets;
        let me = self.host.net().me().await?;
        let Some(account) = me.account else {
            return Ok(Received::BadCode);
        };
        let dir = self.host.net().directory(username).await?;
        let own = dir.devices.iter().find(|x| x.id == device_id);
        if !own.is_some_and(|d| certified(username, d, &account.identity_pub)) {
            return Ok(Received::BadCode);
        }
        self.open_approval(&secrets, &account.identity_pub, account.identity_seq)
            .await
    }

    /// Revokes another device of the account: with a record signed by the account's key when
    /// this device holds it, else with `reauth`; without either nothing is sent.
    pub async fn revoke_other(
        &self,
        id: &str,
        reason: RevokeReason,
        reauth: Option<ReAuth>,
    ) -> Done<Revoked> {
        let reason = Some(reason.name().to_owned());
        if let Some(reauth) = reauth {
            let body = RevokeReq {
                reason,
                reauth: Some(reauth),
                record: None,
            };
            self.host.net().revoke(id, &body).await?;
            return Ok(Revoked::Revoked);
        }
        if self.identity().await?.is_none() {
            return Ok(Revoked::NeedsReauth);
        }
        let record = self.sign_revoke(id, self.now_secs()).await?;
        let body = RevokeReq {
            reason,
            reauth: None,
            record: Some(record),
        };
        self.host.net().revoke(id, &body).await?;
        Ok(Revoked::Revoked)
    }

    /// Replaces the account's key with a new one made here. The approved devices that remain
    /// are certified again under it; pending and revoked ones are left out. The old key signs the
    /// handover when this device holds it.
    pub async fn make_new_key(&self, username: &str, reauth: ReAuth) -> Done<u32> {
        let dir = self.host.net().directory(username).await?;
        let listed = dir.identity_pub.clone().filter(|p| !p.is_empty());
        let (Some(old_pub), Some(seq)) = (listed, dir.identity_seq) else {
            return Err(Fail::NoAccountKey);
        };
        let now = self.now_secs();
        let approved_only = dir.account.as_ref().is_some_and(|a| a.approved_only);
        let made = self.new_identity(username, now, approved_only)?;
        let put = async {
            let keep: Vec<(String, String, String)> = dir
                .devices
                .iter()
                .filter(|x| x.kind == "device" && x.state == "active")
                .filter(|x| !application::marked(x) && !self.knows_application(&x.id))
                .filter(|x| certified(username, x, &old_pub))
                .map(|x| (x.id.clone(), x.signature_pub.clone(), x.history_pub.clone()))
                .collect();
            let next_seq = seq.checked_add(1).ok_or(Fail::Invalid)?;
            let (rotation, mut certs) = self
                .rotate_to(username, &old_pub, next_seq, now, &keep)
                .await?;
            let fresh = self.fresh()?;
            for device in dir.devices.iter().filter(|d| {
                d.state == "active" && (application::marked(d) || self.knows_application(&d.id))
            }) {
                let verified =
                    application::checked(username, device, &old_pub).ok_or(Fail::Invalid)?;
                if !self.remember_application(verified.clone()).await? {
                    return Err(Fail::Invalid);
                }
                let mut list = verified.chats().clone();
                list.seq = list.seq.checked_add(1).ok_or(Fail::Invalid)?;
                list.at = now;
                certs.push(application::sign(
                    &fresh,
                    username,
                    &ApplicationKeys::of(device),
                    verified.application(),
                    next_seq,
                    list,
                )?);
            }
            let body = api::IdentityPut {
                identity_pub: made.identity_pub.clone(),
                account: made.account.clone(),
                rotation: Some(rotation),
                certs: Some(certs),
                reauth,
            };
            let out = self.host.net().put_identity(&body).await?;
            self.keep_identity(out.identity_seq).await?;
            Ok::<_, Fail>(out.identity_seq)
        };
        let out = put.await;
        if out.is_err() {
            self.drop_identity();
        }
        out
    }

    /// Signs and stores the account record saying whether only approved devices may read.
    pub async fn set_approved_only(&self, on: bool) -> Done<()> {
        let record = self.sign_account(on, self.now_secs()).await?;
        Ok(self.host.net().put_account(&record).await?)
    }
}

/// What this device trusts, as read last; nothing before the records are first read.
impl<H: Host> TrustView for Core<H> {
    fn aek(&self, username: &str) -> Option<String> {
        let st = self.st.borrow();
        st.trust
            .as_ref()?
            .get(username)
            .map(|r| r.first_aek.clone())
    }

    fn acked(&self, device: &str) -> bool {
        let st = self.st.borrow();
        st.trust
            .iter()
            .flat_map(|t| t.values())
            .any(|r| r.acked_devices.iter().any(|d| d == device))
    }

    fn approved_only(&self, username: &str) -> bool {
        let st = self.st.borrow();
        st.trust
            .as_ref()
            .and_then(|t| t.get(username))
            .is_some_and(|r| r.approved_only)
    }
}

/// Whether `dev`'s certificate verifies under the account key `aek` of `username`.
pub fn certified(username: &str, dev: &api::Device, aek: &str) -> bool {
    let named = api::Device {
        username: username.to_owned(),
        ..dev.clone()
    };
    super::policy::cert_verifies(Kind::Device, &named, aek)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlarmKind {
    OwnUnapproved,
    OwnKeyReplaced,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    pub kind: AlarmKind,
    pub label: Option<String>,
    /// Unix seconds.
    pub at: u64,
    pub device: Option<String>,
}

fn verifies(sig: Option<&str>, msg: &[u8], key: &str) -> bool {
    match (sig.and_then(codec::unb64u), codec::unb64u(key)) {
        (Some(s), Some(k)) => profile::verify(&k, msg, &s),
        _ => false,
    }
}

/// Whether the account's key as the directory lists it is the one this device holds (`held`),
/// or follows from it through rotations each signed by the key before it and made by one of the
/// account's approved devices. Anything else, or a sequence below the highest this device saw,
/// is the alarm that the key was replaced.
pub fn own_key_alarm(
    username: &str,
    held: Option<&HeldKey>,
    highest: u32,
    dir: &api::Directory,
) -> Option<Alarm> {
    let held = held?;
    let listed = dir.identity_pub.as_deref().filter(|p| !p.is_empty())?;
    let listed_seq = dir.identity_seq?;
    let newest =
        dir.rotations
            .iter()
            .fold(None, |best: Option<&api::RotationRecord>, r| match best {
                Some(b) if b.seq >= r.seq => Some(b),
                _ => Some(r),
            });
    let alarm = || {
        let by = newest.and_then(|n| {
            dir.devices
                .iter()
                .find(|x| Some(&x.id) == n.device_id.as_ref())
        });
        Some(Alarm {
            kind: AlarmKind::OwnKeyReplaced,
            label: by.and_then(|d| d.label.clone()).filter(|l| !l.is_empty()),
            at: newest.map_or(0, |n| n.at),
            device: newest
                .and_then(|n| n.device_id.clone())
                .filter(|d| !d.is_empty()),
        })
    };
    if listed_seq < highest.max(held.seq) {
        return alarm();
    }
    if listed == held.public && listed_seq == held.seq {
        return None;
    }
    let mut key = held.public.clone();
    for seq in held.seq + 1..=listed_seq {
        let Some(r) = dir.rotations.iter().find(|x| x.seq == seq) else {
            return alarm();
        };
        let (Some(old), Some(new)) = (codec::unb64u(&key), codec::unb64u(&r.new_pub)) else {
            return alarm();
        };
        if r.old_pub.as_deref() != Some(key.as_str()) {
            return alarm();
        }
        let signed = codec::rotate_bytes(username, &old, &new, seq)
            .is_ok_and(|msg| verifies(r.sig.as_deref(), &msg, &key));
        if !signed {
            return alarm();
        }
        let by = dir
            .devices
            .iter()
            .find(|x| Some(&x.id) == r.device_id.as_ref());
        if !by.is_some_and(|d| d.cert.is_some() && d.approved_at.is_some()) {
            return alarm();
        }
        key = r.new_pub.clone();
    }
    match key == listed {
        true => None,
        false => alarm(),
    }
}

/// The pending devices of this account that a commit put into one of its groups, as alarms.
pub fn unapproved_alarms(leaf_devices: &[String], own: &[api::Device]) -> Vec<Alarm> {
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for device in leaf_devices {
        if seen.contains(&device.as_str()) {
            continue;
        }
        seen.push(device);
        let Some(dev) = own.iter().find(|x| &x.id == device && x.state == "pending") else {
            continue;
        };
        out.push(Alarm {
            kind: AlarmKind::OwnUnapproved,
            label: dev.label.clone().filter(|l| !l.is_empty()),
            at: dev.created_at,
            device: Some(dev.id.clone()),
        });
    }
    out
}

/// How a device's signature key reads in the device list: the first 16 bytes of its SHA-256,
/// in groups of four hex digits.
pub fn device_fingerprint(signature_pub: &str) -> String {
    let Some(raw) = codec::unb64u(signature_pub) else {
        return String::new();
    };
    let digest = codec::hex(&Sha256::digest(&raw)[..16]);
    digest
        .as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether "Rotate keys now" is offered for a group of `leaves` devices: always in small
/// groups, in larger ones only while the instance allows key updates there.
pub fn rotate_now_shown(leaves: u32, small_group_leaves: u32, rotations_per_day: u32) -> bool {
    leaves <= small_group_leaves || rotations_per_day > 0
}
