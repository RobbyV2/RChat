//! A host made of memory for tests: storage with the browser's key order, a vault over keys it
//! holds in the clear, one account's instance routes, a fixed clock and counted randomness.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hmac::{Hmac, Mac};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::api::{self, Device, Directory, RotationRecord};
use super::core::certified;
use super::host::{
    Answer, Host, Key, Local, Net, NetError, Part, Reauth, Sealed, Sealing, Store, StoreName,
    Vault, Write,
};
use crate::codec;

/// Runs a future whose every step is ready at once, as every step of this host is.
pub fn run<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("a step waited on something this host never ends"),
    }
}

/// Storage in memory, one map per store in key order.
#[derive(Default)]
pub struct Mem {
    stores: RefCell<HashMap<&'static str, BTreeMap<Key, Value>>>,
    /// The vault's keys (its AES-GCM key and its HMAC key), as the browser keeps them beside
    /// the records.
    pub keys: RefCell<Option<([u8; 32], [u8; 32])>>,
}

fn key_of(store: StoreName, v: &Value) -> Result<Key, Local> {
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

fn starts(key: &Key, prefix: Option<&[Part]>) -> bool {
    match (key, prefix) {
        (_, None) => true,
        (Key::Parts(parts), Some(p)) => parts.starts_with(p),
        (Key::Text(_), Some(_)) => false,
    }
}

impl Mem {
    pub fn put(&self, store: StoreName, key: Option<Key>, value: Value) -> Result<(), Local> {
        let key = match key {
            Some(k) => k,
            None => key_of(store, &value)?,
        };
        self.stores
            .borrow_mut()
            .entry(store.name())
            .or_default()
            .insert(key, value);
        Ok(())
    }

    pub fn raw(&self, store: StoreName, key: &Key) -> Option<Value> {
        self.stores
            .borrow()
            .get(store.name())
            .and_then(|s| s.get(key).cloned())
    }

    pub fn len(&self, store: StoreName) -> usize {
        self.stores
            .borrow()
            .get(store.name())
            .map_or(0, |s| s.len())
    }
}

impl Store for Rc<Mem> {
    type Value = Value;

    fn value<T: Serialize>(&self, record: &T) -> Result<Value, Local> {
        serde_json::to_value(record).map_err(|e| Local::new(e.to_string()))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        store: StoreName,
        key: &Key,
    ) -> Result<Option<T>, Local> {
        Ok(self
            .raw(store, key)
            .and_then(|v| serde_json::from_value(v).ok()))
    }

    async fn all<T: DeserializeOwned>(
        &self,
        store: StoreName,
        prefix: Option<&[Part]>,
    ) -> Result<Vec<T>, Local> {
        let stores = self.stores.borrow();
        Ok(stores
            .get(store.name())
            .into_iter()
            .flatten()
            .filter(|(k, _)| starts(k, prefix))
            .filter_map(|(_, v)| serde_json::from_value(v.clone()).ok())
            .collect())
    }

    async fn keys(&self, store: StoreName, prefix: Option<&[Part]>) -> Result<Vec<Key>, Local> {
        let stores = self.stores.borrow();
        Ok(stores
            .get(store.name())
            .into_iter()
            .flatten()
            .filter(|(k, _)| starts(k, prefix))
            .map(|(k, _)| k.clone())
            .collect())
    }

    async fn write(&self, changes: Vec<Write<Value>>) -> Result<(), Local> {
        let mut next = self.stores.borrow().clone();
        for change in changes {
            match change {
                Write::Put { store, key, value } => {
                    let key = match key {
                        Some(k) => k,
                        None => key_of(store, &value)?,
                    };
                    next.entry(store.name()).or_default().insert(key, value);
                }
                Write::Delete { store, key } => {
                    next.entry(store.name()).or_default().remove(&key);
                }
                Write::DeletePrefix { store, prefix } => {
                    next.entry(store.name())
                        .or_default()
                        .retain(|k, _| !starts(k, Some(&prefix)));
                }
                Write::Clear { store } => {
                    next.remove(store.name());
                }
            }
        }
        *self.stores.borrow_mut() = next;
        Ok(())
    }

    async fn wipe(&self) -> Result<(), Local> {
        self.stores.borrow_mut().clear();
        *self.keys.borrow_mut() = None;
        Ok(())
    }
}

/// A vault whose keys live in the storage beside the records, in the clear.
pub struct SimVault {
    pub mem: Rc<Mem>,
    shared: RefCell<Vec<[u8; 32]>>,
    seeds: Cell<u64>,
}

impl SimVault {
    pub fn new(mem: Rc<Mem>) -> SimVault {
        SimVault {
            mem,
            shared: RefCell::new(Vec::new()),
            seeds: Cell::new(0),
        }
    }

    fn key(&self, key: Sealing) -> Option<[u8; 32]> {
        match key {
            Sealing::Own => self.mem.keys.borrow().map(|(wrap, _)| wrap),
            Sealing::Shared(i) => self.shared.borrow().get(i as usize).copied(),
        }
    }

    /// Seals as the vault does, for records a test writes itself.
    pub fn seal_now(&self, key: Sealing, aad: &[u8], plain: &[u8]) -> Sealed {
        let iv = [9u8; 12];
        let k = self.key(key).expect("a key");
        let ct = Aes256Gcm::new_from_slice(&k)
            .expect("key")
            .encrypt(Nonce::from_slice(&iv), Payload { msg: plain, aad })
            .expect("seals");
        Sealed {
            iv: iv.to_vec(),
            ct,
        }
    }
}

impl Vault for SimVault {
    async fn ready(&self) -> Result<(), Local> {
        if self.mem.keys.borrow().is_none() {
            let n = self.seeds.get() + 1;
            self.seeds.set(n);
            let made = |what: &str| -> [u8; 32] {
                Sha256::digest(format!("vault {what} {:p} {n}", self).as_bytes()).into()
            };
            *self.mem.keys.borrow_mut() = Some((made("wrap"), made("hmac")));
        }
        Ok(())
    }

    async fn shared(&self, share: &[u8]) -> Result<Sealing, Local> {
        let (_, hmac) = self
            .mem
            .keys
            .borrow()
            .ok_or_else(|| Local::new("no keys"))?;
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&hmac).expect("hmac");
        mac.update(&super::records::shared_key_input(share));
        let key: [u8; 32] = mac.finalize().into_bytes().into();
        let mut shared = self.shared.borrow_mut();
        shared.push(key);
        Ok(Sealing::Shared(shared.len() as u32 - 1))
    }

    async fn seal(
        &self,
        key: Sealing,
        iv: &[u8; 12],
        aad: &[u8],
        plain: &[u8],
    ) -> Result<Vec<u8>, Local> {
        let k = self.key(key).ok_or_else(|| Local::new("no such key"))?;
        Aes256Gcm::new_from_slice(&k)
            .map_err(|_| Local::new("key"))?
            .encrypt(Nonce::from_slice(iv), Payload { msg: plain, aad })
            .map_err(|_| Local::new("seal"))
    }

    async fn open(&self, key: Sealing, aad: &[u8], s: &Sealed) -> Result<Option<Vec<u8>>, Local> {
        let Some(k) = self.key(key) else {
            return Ok(None);
        };
        if s.iv.len() != 12 {
            return Ok(None);
        }
        Ok(Aes256Gcm::new_from_slice(&k)
            .map_err(|_| Local::new("key"))?
            .decrypt(Nonce::from_slice(&s.iv), Payload { msg: &s.ct, aad })
            .ok())
    }
}

/// One account's encryption state on an instance, with the checks the device routes make.
pub struct Server {
    pub username: String,
    pub account: Option<(String, u32)>,
    pub devices: Vec<Device>,
    pub sessions: HashMap<String, String>,
    pub approvals: HashMap<String, String>,
    /// The share each shared computer's device registered with.
    pub shares: HashMap<String, String>,
    pub calls: Vec<String>,
    pub rotations: Vec<RotationRecord>,
    pub now: u64,
}

impl Server {
    pub fn new(username: &str, now: u64) -> Rc<RefCell<Server>> {
        Rc::new(RefCell::new(Server {
            username: username.to_owned(),
            account: None,
            devices: Vec::new(),
            sessions: HashMap::new(),
            approvals: HashMap::new(),
            shares: HashMap::new(),
            calls: Vec::new(),
            rotations: Vec::new(),
            now,
        }))
    }
}

/// The routes as one session reaches them.
pub struct SimNet {
    pub server: Rc<RefCell<Server>>,
    pub session: String,
    /// Registrations that fail with a bad gateway before one goes through.
    pub fail_register: Cell<u32>,
    /// Shows no account key, as a session that read `me` before the key was set.
    pub hide_account: bool,
}

fn refused<T>(status: u16) -> Answer<T> {
    Err(NetError::Status(status))
}

impl Net for SimNet {
    async fn me(&self) -> Answer<api::E2eeMe> {
        let s = self.server.borrow();
        let id = s.sessions.get(&self.session);
        let device = s
            .devices
            .iter()
            .find(|d| Some(&d.id) == id && d.state != "revoked")
            .map(|d| api::DeviceState {
                id: d.id.clone(),
                state: d.state.clone(),
            });
        let account =
            s.account
                .clone()
                .filter(|_| !self.hide_account)
                .map(|(identity_pub, identity_seq)| api::Account {
                    identity_pub,
                    identity_seq,
                    approved_only: false,
                });
        Ok(api::E2eeMe { account, device })
    }

    async fn put_identity(&self, body: &api::IdentityPut) -> Answer<api::IdentityOut> {
        let mut s = self.server.borrow_mut();
        s.calls.push("putIdentity".into());
        let username = s.username.clone();
        if let (Some(rotation), Some((old, seq))) = (&body.rotation, s.account.clone())
            && rotation.old_pub == old
        {
            let seq = seq + 1;
            if codec::unb64u(&old).is_some_and(|k| k.len() == 32) {
                for d in s.devices.iter_mut() {
                    d.state = "revoked".into();
                }
            }
            if let Some(sig) = &rotation.sig {
                let old_key = codec::unb64u(&old).unwrap_or_default();
                let new_key = codec::unb64u(&body.identity_pub).unwrap_or_default();
                let msg = codec::rotate_bytes(&username, &old_key, &new_key, seq).expect("bytes");
                let sig = codec::unb64u(sig).unwrap_or_default();
                if !crate::profile::verify(&old_key, &msg, &sig) {
                    return refused(400);
                }
            }
            for c in body.certs.iter().flatten() {
                let Some(d) = s
                    .devices
                    .iter_mut()
                    .find(|d| d.id == c.device_id && d.state != "revoked")
                else {
                    return refused(400);
                };
                let next = Device {
                    cert: Some(c.cert.clone()),
                    ..d.clone()
                };
                if !certified(&username, &next, &body.identity_pub) {
                    return refused(400);
                }
                d.cert = Some(c.cert.clone());
            }
            let device_id = s.sessions.get(&self.session).cloned();
            let at = s.now;
            s.rotations.push(RotationRecord {
                seq,
                old_pub: Some(old),
                new_pub: body.identity_pub.clone(),
                sig: rotation.sig.clone(),
                device_id,
                at,
            });
            s.account = Some((body.identity_pub.clone(), seq));
            return Ok(api::IdentityOut {
                identity_pub: body.identity_pub.clone(),
                identity_seq: seq,
            });
        }
        if s.account.is_some() {
            return refused(409);
        }
        if body.reauth.0.get("fresh_session").is_none() {
            return refused(400);
        }
        s.account = Some((body.identity_pub.clone(), 1));
        Ok(api::IdentityOut {
            identity_pub: body.identity_pub.clone(),
            identity_seq: 1,
        })
    }

    async fn register_device(&self, body: &api::DeviceNew) -> Answer<api::DeviceOut> {
        let mut s = self.server.borrow_mut();
        s.calls.push("registerDevice".into());
        let failing = self.fail_register.get();
        if failing > 0 {
            self.fail_register.set(failing - 1);
            return refused(502);
        }
        let mut d = Device {
            id: body.device_id.clone(),
            username: s.username.clone(),
            kind: "device".into(),
            state: "pending".into(),
            label: Some(body.label.clone()),
            created_at: s.now,
            approved_at: None,
            revoked_at: None,
            revoked_reason: None,
            signature_pub: body.signature_pub.clone(),
            history_pub: body.history_pub.clone(),
            cert: body.cert.clone(),
        };
        if body.cert.is_some() {
            let live = s.devices.iter().any(|x| x.state != "revoked");
            let Some((aek, _)) = s.account.clone().filter(|_| !live) else {
                return refused(400);
            };
            if !certified(&s.username, &d, &aek) {
                return refused(400);
            }
            d.state = "active".into();
            d.approved_at = Some(d.created_at);
        }
        if let Some(share) = &body.share {
            s.shares.insert(d.id.clone(), share.clone());
        }
        s.devices.push(d.clone());
        s.sessions.insert(self.session.clone(), d.id.clone());
        Ok(api::DeviceOut { device: d })
    }

    async fn bind_challenge(&self, id: &str) -> Answer<api::BindChallenge> {
        let s = self.server.borrow();
        match s.devices.iter().any(|x| x.id == id && x.state != "revoked") {
            true => Ok(api::BindChallenge { nonce: "n1".into() }),
            false => refused(404),
        }
    }

    async fn bind(&self, id: &str, body: &api::BindReq) -> Answer<()> {
        let mut s = self.server.borrow_mut();
        let Some(d) = s.devices.iter().find(|x| x.id == id) else {
            return refused(404);
        };
        let msg = codec::bind_bytes(&s.username, id, &body.nonce).expect("bytes");
        let key = codec::unb64u(&d.signature_pub).unwrap_or_default();
        let sig = codec::unb64u(&body.sig).unwrap_or_default();
        if !crate::profile::verify(&key, &msg, &sig) {
            return refused(400);
        }
        s.sessions.insert(self.session.clone(), id.to_owned());
        Ok(())
    }

    async fn directory(&self, _: &str) -> Answer<Directory> {
        let s = self.server.borrow();
        Ok(Directory {
            identity_pub: s.account.as_ref().map(|a| a.0.clone()),
            identity_seq: s.account.as_ref().map(|a| a.1),
            account: None,
            devices: s.devices.clone(),
            rotations: s.rotations.clone(),
        })
    }

    async fn approve(&self, id: &str, body: &api::ApproveReq) -> Answer<api::DeviceOut> {
        let mut s = self.server.borrow_mut();
        let username = s.username.clone();
        let Some((aek, _)) = s.account.clone() else {
            return refused(404);
        };
        let now = s.now;
        let Some(d) = s
            .devices
            .iter_mut()
            .find(|x| x.id == id && x.state == "pending")
        else {
            return refused(404);
        };
        let next = Device {
            cert: Some(body.cert.clone()),
            ..d.clone()
        };
        if !certified(&username, &next, &aek) {
            return refused(400);
        }
        d.cert = Some(body.cert.clone());
        d.state = "active".into();
        d.approved_at = Some(now);
        let out = d.clone();
        s.approvals.insert(id.to_owned(), body.secrets.clone());
        Ok(api::DeviceOut { device: out })
    }

    async fn approval(&self, id: &str) -> Answer<api::Approval> {
        let mut s = self.server.borrow_mut();
        let secrets = s.approvals.remove(id);
        match secrets {
            Some(secrets) if s.sessions.get(&self.session).map(String::as_str) == Some(id) => {
                Ok(api::Approval { secrets })
            }
            _ => refused(404),
        }
    }

    async fn share(&self, id: &str) -> Answer<api::Share> {
        match self.server.borrow().shares.get(id) {
            Some(share) => Ok(api::Share {
                share: share.clone(),
            }),
            None => refused(404),
        }
    }

    async fn revoke(&self, id: &str, body: &api::RevokeReq) -> Answer<()> {
        let mut s = self.server.borrow_mut();
        let call = match (&body.record, &body.reauth) {
            (Some(_), _) => "revoke:record",
            (None, Some(_)) => "revoke:reauth",
            (None, None) => "revoke:own",
        };
        s.calls.push(call.into());
        if let Some(d) = s.devices.iter_mut().find(|x| x.id == id) {
            d.state = "revoked".into();
        }
        Ok(())
    }

    async fn put_account(&self, _: &api::AccountRecord) -> Answer<()> {
        Ok(())
    }
}

/// Confirms as a fresh session does.
pub struct Fresh;

impl Reauth for Fresh {
    async fn reauth(&self) -> Result<api::ReAuth, Local> {
        Ok(api::ReAuth(json!({ "fresh_session": true })))
    }
}

/// A person who doesn't confirm.
pub struct Refusing;

impl Reauth for Refusing {
    async fn reauth(&self) -> Result<api::ReAuth, Local> {
        Err(Local::new("Confirm with your password"))
    }
}

pub struct SimHost {
    pub mem: Rc<Mem>,
    pub vault: SimVault,
    pub net: SimNet,
    pub now_ms: u64,
    counter: Cell<u64>,
    seed: u64,
}

impl SimHost {
    /// A browser profile of its own (`seed`) reaching `server` with session `session`.
    pub fn new(server: &Rc<RefCell<Server>>, session: &str, seed: u64) -> SimHost {
        SimHost::with_mem(server, session, seed, Rc::new(Mem::default()))
    }

    pub fn with_mem(
        server: &Rc<RefCell<Server>>,
        session: &str,
        seed: u64,
        mem: Rc<Mem>,
    ) -> SimHost {
        let now_ms = server.borrow().now * 1000;
        SimHost {
            vault: SimVault::new(mem.clone()),
            mem,
            net: SimNet {
                server: server.clone(),
                session: session.to_owned(),
                fail_register: Cell::new(0),
                hide_account: false,
            },
            now_ms,
            counter: Cell::new(0),
            seed,
        }
    }
}

impl Host for SimHost {
    type Store = Rc<Mem>;
    type Vault = SimVault;
    type Net = SimNet;

    fn store(&self) -> &Rc<Mem> {
        &self.mem
    }

    fn vault(&self) -> &SimVault {
        &self.vault
    }

    fn net(&self) -> &SimNet {
        &self.net
    }

    fn now_ms(&self) -> u64 {
        self.now_ms
    }

    fn random(&self, out: &mut [u8]) {
        for chunk in out.chunks_mut(32) {
            let n = self.counter.get() + 1;
            self.counter.set(n);
            let block = Sha256::digest(format!("random {} {n}", self.seed).as_bytes());
            chunk.copy_from_slice(&block[..chunk.len()]);
        }
    }
}
