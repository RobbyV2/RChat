//! A device's encryption on the web: the device core over the browser's storage, its local
//! keys and the instance's routes, which the page hands in as objects. Values cross as JSON
//! text, bytes in it as `{"$bytes": "<base64url>"}`.

use std::rc::Rc;

use js_sys::{Promise, Reflect, Uint8Array};
use rchat_e2ee::codec::{self, Kind};
use rchat_e2ee::device::api;
use rchat_e2ee::device::content::{Fields, Opened, Signer};
use rchat_e2ee::device::core::{Core, Fail, Received, Scanned};
use rchat_e2ee::device::groups::{MemberLeaf, OwnCommit, StageOut};
use rchat_e2ee::device::host::{
    Answer, Host, Key, Local, Net, NetError, Part, Sealed, Sealing, Store, StoreName, Vault, Write,
};
use rchat_e2ee::device::owner::{
    CallKeyAsk, ItemUpload, KeysIdentity, KeysRefused, OpenedContent, Uploaded,
};
use rchat_e2ee::device::trust::TrustRecord;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, future_to_promise};

#[wasm_bindgen]
extern "C" {
    /// The device's storage: keys and values as JSON text.
    pub type HostStore;
    #[wasm_bindgen(method)]
    fn get(this: &HostStore, store: &str, key: &str) -> Promise;
    #[wasm_bindgen(method)]
    fn all(this: &HostStore, store: &str, prefix: &str) -> Promise;
    #[wasm_bindgen(method)]
    fn keys(this: &HostStore, store: &str, prefix: &str) -> Promise;
    #[wasm_bindgen(method)]
    fn write(this: &HostStore, changes: &str) -> Promise;
    #[wasm_bindgen(method)]
    fn wipe(this: &HostStore) -> Promise;

    /// The local keys: 0 is this profile's own, others a shared computer's.
    pub type HostVault;
    #[wasm_bindgen(method)]
    fn ready(this: &HostVault) -> Promise;
    #[wasm_bindgen(method)]
    fn shared(this: &HostVault, share: &[u8]) -> Promise;
    #[wasm_bindgen(method)]
    fn seal(this: &HostVault, key: u32, iv: &[u8], aad: &[u8], plain: &[u8]) -> Promise;
    #[wasm_bindgen(method)]
    fn open(this: &HostVault, key: u32, aad: &[u8], iv: &[u8], ct: &[u8]) -> Promise;

    /// The instance's routes: JSON args in, JSON text out; a refusal rejects with its `status`.
    pub type HostNet;
    #[wasm_bindgen(method)]
    fn call(this: &HostNet, route: &str, args: &str) -> Promise;

    pub type HostClock;
    #[wasm_bindgen(method, js_name = nowMs)]
    fn now_ms(this: &HostClock) -> f64;
    #[wasm_bindgen(method, js_name = deviceMs)]
    fn device_ms(this: &HostClock) -> f64;
}

fn local(e: JsValue) -> Local {
    let text = Reflect::get(&e, &"message".into())
        .ok()
        .and_then(|m| m.as_string())
        .or_else(|| e.as_string())
        .unwrap_or_else(|| "Encryption failed".into());
    Local(text)
}

async fn settle(p: Promise) -> Result<JsValue, Local> {
    JsFuture::from(p).await.map_err(local)
}

async fn text(p: Promise) -> Result<Option<String>, Local> {
    Ok(settle(p).await?.as_string())
}

fn key_json(key: &Key) -> String {
    match key {
        Key::Text(t) => json!(t).to_string(),
        Key::Parts(parts) => parts_json(parts),
    }
}

fn parts_json(parts: &[Part]) -> String {
    let parts: Vec<Value> = parts
        .iter()
        .map(|p| match p {
            Part::Num(n) => json!(n),
            Part::Text(t) => json!(t),
        })
        .collect();
    Value::Array(parts).to_string()
}

fn read_key(v: &Value) -> Option<Key> {
    match v {
        Value::String(s) => Some(Key::text(s.as_str())),
        Value::Array(parts) => parts
            .iter()
            .map(|p| match p {
                Value::String(s) => Some(Part::Text(s.clone())),
                n => n.as_u64().map(Part::Num),
            })
            .collect::<Option<Vec<Part>>>()
            .map(Key::Parts),
        _ => None,
    }
}

pub struct WebStore(HostStore);

impl Store for WebStore {
    type Value = Value;

    fn value<T: Serialize>(&self, record: &T) -> Result<Value, Local> {
        serde_json::to_value(record).map_err(|e| Local(e.to_string()))
    }

    async fn get<T: DeserializeOwned>(
        &self,
        store: StoreName,
        key: &Key,
    ) -> Result<Option<T>, Local> {
        let found = text(self.0.get(store.name(), &key_json(key))).await?;
        Ok(found.and_then(|t| serde_json::from_str(&t).ok()))
    }

    async fn all<T: DeserializeOwned>(
        &self,
        store: StoreName,
        prefix: Option<&[Part]>,
    ) -> Result<Vec<T>, Local> {
        let prefix = prefix.map(parts_json).unwrap_or_default();
        let found = text(self.0.all(store.name(), &prefix))
            .await?
            .unwrap_or_default();
        let rows: Vec<Value> = serde_json::from_str(&found).unwrap_or_default();
        Ok(rows
            .into_iter()
            .filter_map(|v| serde_json::from_value(v).ok())
            .collect())
    }

    async fn keys(&self, store: StoreName, prefix: Option<&[Part]>) -> Result<Vec<Key>, Local> {
        let prefix = prefix.map(parts_json).unwrap_or_default();
        let found = text(self.0.keys(store.name(), &prefix))
            .await?
            .unwrap_or_default();
        let keys: Vec<Value> = serde_json::from_str(&found).unwrap_or_default();
        Ok(keys.iter().filter_map(read_key).collect())
    }

    async fn write(&self, changes: Vec<Write<Value>>) -> Result<(), Local> {
        let ops: Vec<Value> = changes
            .into_iter()
            .map(|c| match c {
                Write::Put { store, key, value } => json!({
                    "op": "put",
                    "store": store.name(),
                    "key": key.map(|k| serde_json::from_str::<Value>(&key_json(&k)).unwrap_or(Value::Null)),
                    "value": value,
                }),
                Write::Delete { store, key } => json!({
                    "op": "delete",
                    "store": store.name(),
                    "key": serde_json::from_str::<Value>(&key_json(&key)).unwrap_or(Value::Null),
                }),
                Write::DeletePrefix { store, prefix } => json!({
                    "op": "deletePrefix",
                    "store": store.name(),
                    "prefix": serde_json::from_str::<Value>(&parts_json(&prefix)).unwrap_or(Value::Null),
                }),
                Write::Clear { store } => json!({ "op": "clear", "store": store.name() }),
            })
            .collect();
        settle(self.0.write(&Value::Array(ops).to_string()))
            .await
            .map(|_| ())
    }

    async fn wipe(&self) -> Result<(), Local> {
        settle(self.0.wipe()).await.map(|_| ())
    }
}

fn handle(key: Sealing) -> u32 {
    match key {
        Sealing::Own => 0,
        Sealing::Shared(n) => n + 1,
    }
}

pub struct WebVault(HostVault);

impl Vault for WebVault {
    async fn ready(&self) -> Result<(), Local> {
        settle(self.0.ready()).await.map(|_| ())
    }

    async fn shared(&self, share: &[u8]) -> Result<Sealing, Local> {
        let n = settle(self.0.shared(share))
            .await?
            .as_f64()
            .ok_or_else(|| Local("no key".into()))?;
        Ok(Sealing::Shared((n as u32).saturating_sub(1)))
    }

    async fn seal(
        &self,
        key: Sealing,
        iv: &[u8; 12],
        aad: &[u8],
        plain: &[u8],
    ) -> Result<Vec<u8>, Local> {
        let out = settle(self.0.seal(handle(key), iv, aad, plain)).await?;
        Ok(Uint8Array::new(&out).to_vec())
    }

    async fn open(&self, key: Sealing, aad: &[u8], s: &Sealed) -> Result<Option<Vec<u8>>, Local> {
        let out = settle(self.0.open(handle(key), aad, &s.iv, &s.ct)).await?;
        Ok((!out.is_null() && !out.is_undefined()).then(|| Uint8Array::new(&out).to_vec()))
    }
}

pub struct WebNet(HostNet);

impl WebNet {
    async fn route<T: DeserializeOwned>(&self, route: &str, args: Value) -> Answer<T> {
        let out = JsFuture::from(self.0.call(route, &args.to_string())).await;
        let out = match out {
            Ok(v) => v,
            Err(e) => {
                let status = Reflect::get(&e, &"status".into())
                    .ok()
                    .and_then(|s| s.as_f64());
                return Err(match status {
                    Some(s) if s > 0.0 => NetError::Status(s as u16),
                    _ => NetError::Local(local(e)),
                });
            }
        };
        let text = out.as_string().unwrap_or_else(|| "null".into());
        serde_json::from_str(&text).map_err(|e| NetError::Local(Local(e.to_string())))
    }
}

macro_rules! routes {
    ($($name:ident($($arg:ident: $ty:ty),*) -> $out:ty = $route:literal;)*) => {
        impl Net for WebNet {
            $(
                async fn $name(&self, $($arg: $ty),*) -> Answer<$out> {
                    self.route($route, json!([$($arg),*])).await
                }
            )*
        }
    };
}

routes! {
    me() -> api::E2eeMe = "me";
    put_identity(body: &api::IdentityPut) -> api::IdentityOut = "putIdentity";
    register_device(body: &api::DeviceNew) -> api::DeviceOut = "registerDevice";
    bind_challenge(id: &str) -> api::BindChallenge = "bindChallenge";
    bind(id: &str, body: &api::BindReq) -> () = "bind";
    directory(username: &str) -> api::Directory = "directory";
    approve(id: &str, body: &api::ApproveReq) -> api::DeviceOut = "approve";
    approval(id: &str) -> api::Approval = "approval";
    share(id: &str) -> api::Share = "share";
    revoke(id: &str, body: &api::RevokeReq) -> () = "revoke";
    put_account(body: &api::AccountRecord) -> () = "putAccount";
    group(gid: &str) -> api::GroupView = "group";
    handshakes(gid: &str, after: u64) -> Vec<api::Handshake> = "handshakes";
    welcomes() -> Vec<api::Welcome> = "welcomes";
    delete_welcome(id: u64) -> () = "deleteWelcome";
    tree(gid: &str, epoch: u64) -> Vec<u8> = "tree";
    group_info(gid: &str, resync: bool) -> api::GroupInfoOut = "groupInfo";
    create_group(gid: &str, body: &api::GroupPut) -> () = "createGroup";
    commit(gid: &str, body: &api::CommitReq) -> api::CommitOut = "commit";
    external_commit(gid: &str, body: &api::ExternalReq) -> api::ExternalOut = "externalCommit";
    self_update(gid: &str) -> api::Slot = "selfUpdate";
    leave(gid: &str) -> () = "leave";
    problem(gid: &str, body: &api::ProblemReq) -> () = "problem";
    upload_key_packages(device: &str, body: &api::KeyPackagesUp) -> () = "uploadKeyPackages";
}

pub struct WebHost {
    store: WebStore,
    vault: WebVault,
    net: WebNet,
    clock: HostClock,
}

impl Host for WebHost {
    type Store = WebStore;
    type Vault = WebVault;
    type Net = WebNet;

    fn store(&self) -> &WebStore {
        &self.store
    }

    fn vault(&self) -> &WebVault {
        &self.vault
    }

    fn net(&self) -> &WebNet {
        &self.net
    }

    fn now_ms(&self) -> u64 {
        self.clock.now_ms().max(0.0) as u64
    }

    fn device_now_ms(&self) -> u64 {
        self.clock.device_ms().max(0.0) as u64
    }

    fn random(&self, out: &mut [u8]) {
        // The browser's randomness never fails where this module runs.
        let _ = rchat_crypto::random::fill(out);
    }
}

/// One account's encryption device on this browser profile.
#[wasm_bindgen]
pub struct E2eeDevice {
    core: Rc<Core<WebHost>>,
}

fn fail(f: Fail) -> JsValue {
    JsError::new(&f.to_string()).into()
}

#[wasm_bindgen]
impl E2eeDevice {
    /// Opens the device's storage; without `session` a shared computer's keys are wiped.
    pub fn start(
        store: HostStore,
        vault: HostVault,
        net: HostNet,
        clock: HostClock,
        session: bool,
    ) -> Promise {
        let host = WebHost {
            store: WebStore(store),
            vault: WebVault(vault),
            net: WebNet(net),
            clock,
        };
        future_to_promise(async move {
            let core = Core::start(host, session).await.map_err(fail)?;
            Ok(E2eeDevice {
                core: Rc::new(core),
            }
            .into())
        })
    }

    /// Runs `method` of the device with `args` (a JSON array): its answer as JSON text.
    pub fn call(&self, method: String, args: String) -> Promise {
        let core = self.core.clone();
        future_to_promise(async move {
            let args: Vec<Value> =
                serde_json::from_str(&args).map_err(|_| JsError::new("Invalid call"))?;
            let out = dispatch(&core, &method, &args).await.map_err(fail)?;
            Ok(JsValue::from_str(&out.to_string()))
        })
    }
}

struct Args<'a>(&'a [Value]);

impl Args<'_> {
    fn get<T: DeserializeOwned>(&self, i: usize) -> Result<T, Fail> {
        serde_json::from_value(self.0.get(i).cloned().unwrap_or(Value::Null))
            .map_err(|_| Fail::Invalid)
    }

    fn text(&self, i: usize) -> Result<String, Fail> {
        self.get(i)
    }

    fn bytes(&self, i: usize) -> Result<Vec<u8>, Fail> {
        #[derive(serde::Deserialize)]
        struct B(#[serde(with = "rchat_e2ee::device::host::tagged")] Vec<u8>);
        self.get::<B>(i).map(|b| b.0)
    }
}

fn tagged(bytes: &[u8]) -> Value {
    json!({ "$bytes": codec::b64u(bytes) })
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Device => "d",
        Kind::Guest => "g",
        Kind::Compliance => "c",
    }
}

fn leaf(l: &MemberLeaf) -> Value {
    json!({
        "index": l.index,
        "kind": kind(l.kind),
        "username": l.username,
        "device_id": l.device_id,
        "signature_pub": codec::hex(&l.signature_pub),
    })
}

fn staged(s: &rchat_e2ee::client::Staged) -> Value {
    let rchat_e2ee::client::Staged {
        epoch,
        added,
        updated,
        removed,
        committer,
        path,
        by_value,
        refs,
        removes_by_value,
    } = s;
    json!({
        "epoch": epoch,
        "added": added.iter().map(|h| json!({
            "kind": kind(h.identity.kind),
            "username": h.identity.username,
            "device_id": h.identity.device_id,
            "signature_pub": codec::hex(&h.signature_pub),
        })).collect::<Vec<_>>(),
        "updated": updated.iter().map(|u| json!({
            "index": u.index,
            "kind": kind(u.identity.kind),
            "username": u.identity.username,
            "device_id": u.identity.device_id,
            "signature_pub": codec::hex(&u.signature_pub),
        })).collect::<Vec<_>>(),
        "removed": removed,
        "committer": committer,
        "path": path,
        "by_value": by_value,
        "refs": refs.iter().map(|r| codec::hex(r)).collect::<Vec<_>>(),
        "removes_by_value": removes_by_value,
    })
}

fn own_commit(c: &OwnCommit) -> Value {
    json!({
        "commit": codec::b64u(&c.commit),
        "groupInfo": codec::b64u(&c.group_info),
        "welcome": c.welcome.as_deref().map(codec::b64u),
        "staged": staged(&c.staged),
    })
}

fn info(d: &rchat_e2ee::device::core::DeviceInfo) -> Value {
    json!({
        "id": d.id,
        "username": d.username,
        "signaturePub": d.signature_pub,
        "historyPub": d.history_pub,
        "shared": d.shared,
    })
}

fn gid_bytes(gid: &str) -> Result<Vec<u8>, Fail> {
    codec::unhex(gid).ok_or(Fail::Protocol(rchat_e2ee::Error::Message))
}

fn b64(text: &str) -> Result<Vec<u8>, Fail> {
    codec::unb64u(text).ok_or(Fail::Protocol(rchat_e2ee::Error::Message))
}

async fn dispatch(core: &Core<WebHost>, method: &str, args: &[Value]) -> Result<Value, Fail> {
    let a = Args(args);
    Ok(match method {
        "device" => core.device()?.as_ref().map_or(Value::Null, info),
        "unlock" => json!(core.unlock(&a.text(0)?).await?),
        "newDevice" => {
            let share: Option<String> = a.get(2)?;
            info(&core.new_device(&a.text(0)?, a.get(1)?, share.as_deref()).await?)
        }
        "older" => json!(core.older()?),
        "retire" => {
            core.retire().await?;
            Value::Null
        }
        "sign" => tagged(&core.sign(&a.bytes(0)?).await?),
        "keyPackages" => json!(core.key_packages(a.get(0)?, a.get(1)?, a.get(2)?, a.get(3)?).await?),
        "forget" => {
            core.forget().await?;
            Value::Null
        }
        "reset" => {
            core.reset().await?;
            Value::Null
        }
        "groups" => Value::Array(
            core.groups()
                .await?
                .iter()
                .map(|g| json!({ "gid": g.gid, "epoch": g.epoch, "after": g.after, "at": g.at, "ownAt": g.own_at }))
                .collect(),
        ),
        "create" => {
            let ext = rchat_e2ee::codec::RChatGroup::decode(&gid_bytes(&a.text(1)?)?)?;
            let (gi, tree) = core.create(&a.text(0)?, &ext, &b64(&a.text(2)?)?).await?;
            json!({ "groupInfo": codec::b64u(&gi), "tree": codec::b64u(&tree) })
        }
        "keep" => json!(core.keep(&a.text(0)?, a.get(1)?, a.get(2)?).await?),
        "stage" => match core.stage(&a.text(0)?, &b64(&a.text(1)?)?).await? {
            StageOut::Proposal { r#ref } => json!({ "kind": "proposal", "ref": r#ref }),
            StageOut::Commit { staged: s, leaves } => json!({
                "kind": "commit",
                "staged": staged(&s),
                "leaves": leaves.iter().map(leaf).collect::<Vec<_>>(),
            }),
        },
        "merge" => json!(core.merge(&a.text(0)?, a.get(1)?, a.get(2)?).await?),
        "discard" => {
            core.discard(&a.text(0)?).await?;
            Value::Null
        }
        "commit" => {
            let refs: Vec<String> = a.get(1)?;
            own_commit(&core.commit(&a.text(0)?, &refs, a.get(2)?).await?)
        }
        "confirm" => json!(core.confirm(&a.text(0)?, a.get(1)?, a.get(2)?).await?),
        "joinWelcome" => {
            let j = core.join_welcome(&b64(&a.text(0)?)?, &a.bytes(1)?).await?;
            json!({
                "gid": j.gid,
                "ext": codec::hex(&j.ext.encode()),
                "externalSenders": j.external_senders.iter().map(|s| codec::hex(s)).collect::<Vec<_>>(),
                "leaves": j.leaves.iter().map(leaf).collect::<Vec<_>>(),
            })
        }
        "externalJoin" => {
            let made = core
                .external_join(&a.text(0)?, &b64(&a.text(1)?)?, &b64(&a.text(2)?)?)
                .await?;
            own_commit(&made)
        }
        "members" => Value::Array(core.members(&a.text(0)?).await?.iter().map(leaf).collect()),
        "binding" => {
            let (ext, senders) = core.binding(&a.text(0)?).await?;
            json!({
                "ext": codec::hex(&ext.encode()),
                "externalSenders": senders.iter().map(|s| codec::hex(s)).collect::<Vec<_>>(),
            })
        }
        "noteSeen" => {
            core.note_seen(&a.text(0)?, a.get(1)?, a.get(2)?);
            Value::Null
        }
        "drop" => {
            core.drop_group(&a.text(0)?).await?;
            Value::Null
        }
        "identity" => core
            .identity()
            .await?
            .map_or(Value::Null, |h| json!({ "pub": h.public, "seq": h.seq })),
        "marks" => serde_json::to_value(core.marks().await?).map_err(|_| Fail::Invalid)?,
        "noteMarks" => {
            core.note_marks(a.get(0)?, a.get(1)?).await?;
            Value::Null
        }
        "trust" => serde_json::to_value(core.trust().await?).map_err(|_| Fail::Invalid)?,
        "putTrust" => {
            let r: TrustRecord = a.get(0)?;
            core.put_trust(&r).await?;
            Value::Null
        }
        "sealContent" => {
            let inner = a.text(2)?;
            let row: Option<Value> = a.get(3)?;
            let (row, target) = match row {
                Some(r) => (r["row"].as_u64().unwrap_or(1) as u8, r["target"].as_u64().unwrap_or(0)),
                None => (1, 0),
            };
            core.seal_content(&a.text(0)?, &a.text(1)?, inner.as_bytes(), row, target)
                .await?
                .map_or(Value::Null, |s| json!({ "env": s.env, "frank": s.frank, "epoch": s.epoch }))
        }
        "openContent" => {
            let f: Fields = a.get(0)?;
            let public = a.bytes(3)?;
            let (username, device) = (a.text(4)?, a.text(5)?);
            let signer = Signer {
                public: &public,
                username: &username,
                device: &device,
            };
            match core.open_content(&f, &a.text(1)?, &a.text(2)?, &signer).await? {
                OpenedContent::MissingEpoch => json!({ "ok": false, "reason": "missing_epoch" }),
                OpenedContent::Opened(o) => match *o {
                    Opened::Ok(s) => json!({ "ok": true, "raw": tagged(&s.raw), "sig": tagged(&s.sig), "aad": tagged(&s.aad) }),
                    Opened::Sender(s) => json!({ "ok": false, "reason": "sender", "raw": tagged(&s.raw), "sig": tagged(&s.sig), "aad": tagged(&s.aad) }),
                    Opened::Refused(r) => json!({ "ok": false, "reason": r.name() }),
                },
            }
        }
        "sweepWindows" => json!(core.sweep_windows().await?),
        "newIdentity" => {
            let made = core.new_identity(&a.text(0)?, a.get(1)?, a.get::<Option<bool>>(2)?.unwrap_or(false))?;
            json!({ "identity_pub": made.identity_pub, "account": made.account })
        }
        "certifySelf" => serde_json::to_value(core.certify_self(a.get(0)?, a.get(1)?).await?).map_err(|_| Fail::Invalid)?,
        "certifyHeld" => serde_json::to_value(core.certify_held(a.get(0)?, &a.text(1)?, a.get(2)?).await?)
            .map_err(|_| Fail::Invalid)?,
        "rotateTo" => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Dev {
                id: String,
                signature_pub: String,
                history_pub: String,
            }
            let devices: Vec<Dev> = a.get(4)?;
            let devices: Vec<(String, String, String)> =
                devices.into_iter().map(|d| (d.id, d.signature_pub, d.history_pub)).collect();
            let (rotation, certs) = core
                .rotate_to(&a.text(0)?, &a.text(1)?, a.get(2)?, a.get(3)?, &devices)
                .await?;
            json!({ "rotation": rotation, "certs": certs })
        }
        "signAccount" => serde_json::to_value(core.sign_account(a.get(0)?, a.get(1)?).await?).map_err(|_| Fail::Invalid)?,
        "keepIdentity" => {
            core.keep_identity(a.get(0)?).await?;
            Value::Null
        }
        "dropIdentity" => {
            core.drop_identity();
            Value::Null
        }
        "signRevoke" => serde_json::to_value(core.sign_revoke(&a.text(0)?, a.get(1)?).await?).map_err(|_| Fail::Invalid)?,
        "ask" => json!({ "code": core.ask().await? }),
        "sealApproval" => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct S {
                device_id: String,
                signature_pub: String,
                history_pub: String,
                code: String,
            }
            let s: S = a.get(0)?;
            let scanned = Scanned {
                device_id: s.device_id,
                signature_pub: s.signature_pub,
                history_pub: s.history_pub,
                code: s.code,
            };
            let (cert, secrets) = core.seal_approval(&scanned, a.get(1)?).await?;
            json!({ "cert": cert, "secrets": secrets })
        }
        "openApproval" => match core.open_approval(&a.text(0)?, &a.text(1)?, a.get(2)?).await? {
            Received::Installed => json!("installed"),
            Received::BadCode => json!("bad_code"),
        },
        "backup" => core.backup().await?.map_or(Value::Null, |b| {
            json!({ "version": b.version, "phrasePub": b.phrase_pub, "itemsVersion": b.items_version })
        }),
        "sealBackup" => {
            let (pubs_sig, header) = core.seal_backup(&a.text(0)?, a.get(1)?, &a.text(2)?).await?;
            json!({ "pubs_sig": pubs_sig, "header": header })
        }
        "openHeader" => core
            .open_header(&a.text(0)?, a.get(1)?, &a.text(2)?, &a.text(3)?)
            .await?
            .map_or(Value::Null, |(p, s)| json!({ "identityPub": p, "identitySeq": s })),
        "keepBackup" => {
            core.keep_backup(a.get(0)?, &a.text(1)?).await?;
            Value::Null
        }
        "dropBackup" => {
            core.drop_backup();
            Value::Null
        }
        "backupItems" => core
            .backup_items(&a.text(0)?)
            .await?
            .map_or(Value::Null, |(items, upto)| json!({ "items": items, "upto": upto })),
        "backupDone" => {
            let upto: Uploaded = a.get(0)?;
            core.backup_done(&upto).await?;
            Value::Null
        }
        "restoreItems" => {
            let items: Vec<ItemUpload> = a.get(1)?;
            let r = core.restore_items(&a.text(0)?, &items).await?;
            json!({ "epochs": r.epochs, "failed": r.failed })
        }
        "keysPayload" => tagged(&core.keys_payload(a.get(0)?).await?),
        "takeKeys" => {
            let identity_pub: Option<String> = a.get(1)?;
            match core.take_keys(&a.bytes(0)?, identity_pub.as_deref(), a.get(2)?).await? {
                Ok(k) => json!({
                    "epochs": k.epochs,
                    "trust": k.trust,
                    "identity": match k.identity {
                        KeysIdentity::Imported => "imported",
                        KeysIdentity::Kept => "kept",
                        KeysIdentity::None => "none",
                    },
                }),
                Err(KeysRefused::Damaged) => json!("damaged"),
                Err(KeysRefused::OtherAccount) => json!("other_account"),
            }
        }
        "forgetBefore" => json!(core.forget_before(a.get(0)?).await?),
        "callWatch" => {
            core.call_watch(&a.text(0)?, a.get(1)?);
            Value::Null
        }
        "callState" => core.call_state(&a.text(0)?).await?.map_or(Value::Null, |c| {
            json!({
                "epoch": c.epoch,
                "leaf": c.leaf,
                "epochs": c.epochs.iter().map(|(e, leaves)| json!({
                    "epoch": e,
                    "leaves": leaves.iter().map(|l| json!({ "leaf": l.leaf, "username": l.username })).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            })
        }),
        "callKeyBytes" => {
            #[derive(serde::Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct Ask {
                epoch: u64,
                mode_seq: i64,
                leaf: u32,
                source: u8,
                #[serde(with = "rchat_e2ee::device::host::tagged")]
                instance: Vec<u8>,
            }
            let asks: Vec<Ask> = a.get(3)?;
            let asks: Vec<CallKeyAsk> = asks
                .into_iter()
                .map(|x| CallKeyAsk {
                    epoch: x.epoch,
                    mode_seq: u64::try_from(x.mode_seq).unwrap_or(u64::MAX),
                    leaf: x.leaf,
                    source: x.source,
                    instance: x.instance,
                })
                .collect();
            let keys = core.call_keys(&a.text(0)?, &a.text(1)?, &gid_bytes(&a.text(2)?)?, &asks).await?;
            Value::Array(keys.iter().map(|k| k.as_ref().map_or(Value::Null, |k| tagged(&k[..]))).collect())
        }
        _ => return Err(Fail::Local(Local(format!("Unknown call {method}")))),
    })
}
