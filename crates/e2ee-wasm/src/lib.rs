//! The end-to-end encryption protocol for the web client, in a module of its own. Bytes cross as
//! byte arrays; compound values cross as JSON, with the bytes inside them as lowercase hex.

use rchat_e2ee::client::{CommitOut, Device, Exports, Gid, Holder, Incoming, Leaf, Staged};
use rchat_e2ee::codec::{Identity, Kind, RChatGroup, hex, unhex};
use rchat_e2ee::device::content;
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

mod device;

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

/// The version of the protocol crate this module was built from.
#[wasm_bindgen]
pub fn e2ee_version() -> String {
    rchat_e2ee::VERSION.to_string()
}

/// The info an approval bundle for a device is sealed under.
#[wasm_bindgen(js_name = approveInfo)]
pub fn approve_info(
    username: &str,
    device_id: &str,
    signature_pub: &[u8],
) -> Result<Vec<u8>, JsError> {
    rchat_e2ee::hpke::approve_info(username, device_id, signature_pub).map_err(failed)
}

fn failed(e: rchat_e2ee::Error) -> JsError {
    JsError::new(&e.to_string())
}

fn gid(bytes: &[u8]) -> Result<Gid, JsError> {
    bytes.try_into().map_err(|_| JsError::new("Unknown group"))
}

fn key(bytes: &[u8]) -> Result<[u8; 32], JsError> {
    bytes.try_into().map_err(|_| JsError::new("Invalid key"))
}

fn refs(json: &str) -> Result<Vec<Vec<u8>>, JsError> {
    serde_json::from_str::<Vec<String>>(json)
        .ok()
        .and_then(|list| list.iter().map(|r| unhex(r)).collect())
        .ok_or_else(|| JsError::new("Invalid group message"))
}

fn kind(k: Kind) -> &'static str {
    match k {
        Kind::Device => "d",
        Kind::Guest => "g",
        Kind::Compliance => "c",
    }
}

fn who(identity: &Identity, signature_pub: &[u8]) -> Value {
    json!({
        "kind": kind(identity.kind),
        "username": identity.username,
        "device_id": identity.device_id,
        "signature_pub": hex(signature_pub),
    })
}

fn leaf(l: &Leaf) -> Value {
    let mut out = who(&l.identity, &l.signature_pub);
    out["index"] = json!(l.index);
    out
}

fn staged(s: &Staged) -> Value {
    let Staged {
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
        "added": added
            .iter()
            .map(|Holder { identity, signature_pub }| who(identity, signature_pub))
            .collect::<Vec<_>>(),
        "updated": updated.iter().map(leaf).collect::<Vec<_>>(),
        "removed": removed,
        "committer": committer,
        "path": path,
        "by_value": by_value,
        "refs": refs.iter().map(|r| hex(r)).collect::<Vec<_>>(),
        "removes_by_value": removes_by_value,
    })
}

fn exports(e: &Exports) -> String {
    let Exports {
        epoch,
        content,
        ephemeral,
        call,
    } = e;
    json!({
        "epoch": epoch,
        "content": hex(content),
        "ephemeral": hex(ephemeral),
        "call": hex(call),
    })
    .to_string()
}

fn binding(ext: &RChatGroup, senders: &[Vec<u8>]) -> Value {
    json!({
        "ext": hex(&ext.encode()),
        "external_senders": senders.iter().map(|s| hex(s)).collect::<Vec<_>>(),
    })
}

/// A new group: what its creator sends the delivery service.
#[wasm_bindgen]
pub struct NewGroup {
    group_info: Vec<u8>,
    tree: Vec<u8>,
}

#[wasm_bindgen]
impl NewGroup {
    #[wasm_bindgen(getter, js_name = groupInfo)]
    pub fn group_info(&self) -> Vec<u8> {
        self.group_info.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn tree(&self) -> Vec<u8> {
        self.tree.clone()
    }
}

/// A commit this device made, and what goes to the delivery service with it.
#[wasm_bindgen]
pub struct Commit {
    out: CommitOut,
}

#[wasm_bindgen]
impl Commit {
    #[wasm_bindgen(getter)]
    pub fn commit(&self) -> Vec<u8> {
        self.out.commit.clone()
    }

    #[wasm_bindgen(getter, js_name = groupInfo)]
    pub fn group_info(&self) -> Vec<u8> {
        self.out.group_info.clone()
    }

    #[wasm_bindgen(getter)]
    pub fn welcome(&self) -> Option<Vec<u8>> {
        self.out.welcome.clone()
    }

    /// What the commit changes, as JSON.
    #[wasm_bindgen(getter)]
    pub fn staged(&self) -> String {
        staged(&self.out.staged).to_string()
    }
}

/// One device's MLS engine.
#[wasm_bindgen]
pub struct MlsDevice {
    device: Device,
}

#[wasm_bindgen]
impl MlsDevice {
    /// A device of an account, with the signature key of the seed `signer` (32 bytes) or a new
    /// one.
    #[wasm_bindgen(constructor)]
    pub fn new(
        username: &str,
        device_id: &str,
        signer: Option<Vec<u8>>,
    ) -> Result<MlsDevice, JsError> {
        let identity = Identity {
            kind: Kind::Device,
            username: username.to_string(),
            device_id: device_id.to_string(),
        };
        // The identity must be one a credential can carry.
        Identity::parse(&identity.to_bytes()).map_err(failed)?;
        let signer = signer.as_deref().map(key).transpose()?;
        Ok(MlsDevice {
            device: Device::new(identity, signer).map_err(failed)?,
        })
    }

    #[wasm_bindgen(js_name = signerSecret)]
    pub fn signer_secret(&self) -> Vec<u8> {
        self.device.signer_secret().to_vec()
    }

    /// The signature key, with its suite id.
    #[wasm_bindgen(js_name = signaturePub)]
    pub fn signature_pub(&self) -> Vec<u8> {
        self.device.signature_pub()
    }

    /// Signs with the leaf signature key; the signature starts with its suite id. Callers put
    /// their own label in `msg`.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.device.sign(msg)
    }

    /// Makes one KeyPackage at `now` (seconds) to last `days`, and keeps its secrets.
    #[wasm_bindgen(js_name = keyPackage)]
    pub fn key_package(
        &mut self,
        last_resort: bool,
        now: f64,
        days: u32,
    ) -> Result<Vec<u8>, JsError> {
        let mut made = self
            .device
            .key_packages(1, last_resort, now as u64, days)
            .map_err(failed)?;
        made.pop().ok_or_else(|| JsError::new("Invalid KeyPackage"))
    }

    #[wasm_bindgen(js_name = exportPackages)]
    pub fn export_packages(&self) -> Vec<u8> {
        self.device.export_packages()
    }

    #[wasm_bindgen(js_name = importPackages)]
    pub fn import_packages(&mut self, blob: &[u8]) -> Result<(), JsError> {
        self.device.import_packages(blob).map_err(failed)
    }

    /// Starts a group bound to `ext` (the encoded binding) with `ds_pub` as its external sender.
    #[wasm_bindgen(js_name = createGroup)]
    pub fn create_group(
        &mut self,
        group: &[u8],
        ext: &[u8],
        ds_pub: &[u8],
    ) -> Result<NewGroup, JsError> {
        let ext = RChatGroup::decode(ext).map_err(failed)?;
        let (group_info, tree) = self
            .device
            .create_group(gid(group)?, &ext, ds_pub)
            .map_err(failed)?;
        Ok(NewGroup { group_info, tree })
    }

    /// Joins by Welcome. Returns `{gid, ext, external_senders, exports}` as JSON.
    #[wasm_bindgen(js_name = joinWelcome)]
    pub fn join_welcome(&mut self, welcome: &[u8], tree: &[u8]) -> Result<String, JsError> {
        let joined = self.device.join_welcome(welcome, tree).map_err(failed)?;
        let mut out = binding(&joined.ext, &joined.external_senders);
        out["gid"] = json!(hex(&joined.gid));
        out["exports"] = serde_json::from_str(&exports(&joined.exports)).unwrap_or(Value::Null);
        Ok(out.to_string())
    }

    /// Joins, or joins again, with a commit of this device's own; joined at `confirm`.
    #[wasm_bindgen(js_name = externalJoin)]
    pub fn external_join(&mut self, group_info: &[u8], tree: &[u8]) -> Result<Commit, JsError> {
        let out = self
            .device
            .external_join(group_info, tree)
            .map_err(failed)?;
        Ok(Commit { out })
    }

    /// Reads a handshake message. Returns `{kind: "proposal", ref}` or `{kind: "commit", staged}`
    /// as JSON.
    pub fn stage(&mut self, group: &[u8], msg: &[u8]) -> Result<String, JsError> {
        let out = match self.device.stage(&gid(group)?, msg).map_err(failed)? {
            Incoming::Proposal { r#ref } => json!({ "kind": "proposal", "ref": hex(&r#ref) }),
            Incoming::Commit(s) => json!({ "kind": "commit", "staged": staged(&s) }),
        };
        Ok(out.to_string())
    }

    /// Merges the commit `stage` read. Returns the new epoch's secrets as JSON.
    pub fn merge(&mut self, group: &[u8]) -> Result<String, JsError> {
        let out = self.device.merge(&gid(group)?).map_err(failed)?;
        Ok(exports(&out))
    }

    pub fn discard(&mut self, group: &[u8]) -> Result<(), JsError> {
        self.device.discard(&gid(group)?);
        Ok(())
    }

    /// Commits exactly the stored proposals `refs` (a JSON list of hex) names.
    #[wasm_bindgen(js_name = commitRefs)]
    pub fn commit_refs(
        &mut self,
        group: &[u8],
        refs_json: &str,
        path: bool,
    ) -> Result<Commit, JsError> {
        let out = self
            .device
            .commit_refs(&gid(group)?, &refs(refs_json)?, path)
            .map_err(failed)?;
        Ok(Commit { out })
    }

    #[wasm_bindgen(js_name = selfUpdate)]
    pub fn self_update(&mut self, group: &[u8], refs_json: &str) -> Result<Commit, JsError> {
        let out = self
            .device
            .self_update(&gid(group)?, &refs(refs_json)?)
            .map_err(failed)?;
        Ok(Commit { out })
    }

    /// Takes effect of this device's own commit or join. Returns the epoch's secrets as JSON.
    pub fn confirm(&mut self, group: &[u8]) -> Result<String, JsError> {
        let out = self.device.confirm(&gid(group)?).map_err(failed)?;
        Ok(exports(&out))
    }

    pub fn exports(&self, group: &[u8]) -> Result<String, JsError> {
        let out = self.device.exports(&gid(group)?).map_err(failed)?;
        Ok(exports(&out))
    }

    pub fn epoch(&self, group: &[u8]) -> Result<Option<f64>, JsError> {
        Ok(self.device.epoch(&gid(group)?).map(|e| e as f64))
    }

    #[wasm_bindgen(js_name = ownLeaf)]
    pub fn own_leaf(&self, group: &[u8]) -> Result<Option<u32>, JsError> {
        Ok(self.device.own_leaf(&gid(group)?))
    }

    /// The group's leaves as a JSON list.
    pub fn members(&self, group: &[u8]) -> Result<String, JsError> {
        let leaves = self.device.members(&gid(group)?).map_err(failed)?;
        Ok(Value::from(leaves.iter().map(leaf).collect::<Vec<_>>()).to_string())
    }

    /// `{ext, external_senders}` as JSON.
    pub fn binding(&self, group: &[u8]) -> Result<String, JsError> {
        let (ext, senders) = self.device.binding(&gid(group)?).map_err(failed)?;
        Ok(binding(&ext, &senders).to_string())
    }

    /// The stored proposals of the group, a JSON list of hex references.
    pub fn pending(&self, group: &[u8]) -> Result<String, JsError> {
        let refs = self.device.pending(&gid(group)?);
        Ok(Value::from(refs.iter().map(|r| hex(r)).collect::<Vec<_>>()).to_string())
    }

    #[wasm_bindgen(js_name = exportGroup)]
    pub fn export_group(&self, group: &[u8]) -> Result<Vec<u8>, JsError> {
        self.device.export_group(&gid(group)?).map_err(failed)
    }

    /// Restores a group from its blob. Returns its id.
    #[wasm_bindgen(js_name = importGroup)]
    pub fn import_group(&mut self, blob: &[u8]) -> Result<Vec<u8>, JsError> {
        Ok(self.device.import_group(blob).map_err(failed)?.to_vec())
    }

    pub fn forget(&mut self, group: &[u8]) -> Result<(), JsError> {
        self.device.forget(&gid(group)?);
        Ok(())
    }
}

fn pad_of(name: &str) -> Result<rchat_e2ee::notice::Pad, JsError> {
    use rchat_e2ee::notice::Pad;
    match name {
        "standard" => Ok(Pad::Standard),
        "large" => Ok(Pad::Large),
        "off" => Ok(Pad::Off),
        _ => Err(JsError::new("Invalid envelope")),
    }
}

fn fields_of(json: &str) -> Result<content::Fields, JsError> {
    serde_json::from_str(json).map_err(|_| JsError::new("Invalid envelope"))
}

fn root_of(bytes: &[u8]) -> Result<[u8; 32], JsError> {
    bytes.try_into().map_err(|_| JsError::new("Invalid key"))
}

/// Seals `inner` (its JSON bytes) for the place `fields` (JSON) under `root`, signed by `device`,
/// with `nonce` (12 bytes): `{env, frank}` as JSON, or nothing when it does not fit an envelope.
#[wasm_bindgen(js_name = sealContent)]
pub fn seal_content(
    device: &MlsDevice,
    root: &[u8],
    fields: &str,
    inner: &[u8],
    pad: &str,
    nonce: &[u8],
) -> Result<Option<String>, JsError> {
    let nonce: [u8; 12] = nonce
        .try_into()
        .map_err(|_| JsError::new("Invalid envelope"))?;
    let sealed = content::seal(
        &root_of(root)?,
        &fields_of(fields)?,
        inner,
        |m| device.device.sign(m),
        pad_of(pad)?,
        nonce,
    );
    Ok(sealed.map(|s| json!({ "env": s.env, "frank": s.frank }).to_string()))
}

/// Opens an envelope stored in the place `fields` (JSON) under `root`, checked against the
/// device that holds its leaf: `{ok, reason?, raw?, sig?, aad?}` as JSON, the bytes as hex.
#[wasm_bindgen(js_name = openContent)]
pub fn open_content(
    root: &[u8],
    env: &str,
    fields: &str,
    frank: &str,
    signer_pub: &[u8],
    username: &str,
    device: &str,
) -> Result<String, JsError> {
    let signer = content::Signer {
        public: signer_pub,
        username,
        device,
    };
    let signed = |s: &content::SignedInner| json!({ "raw": hex(&s.raw), "sig": hex(&s.sig), "aad": hex(&s.aad) });
    let out = match content::open(&root_of(root)?, env, &fields_of(fields)?, frank, &signer) {
        content::Opened::Ok(s) => {
            let mut out = signed(&s);
            out["ok"] = json!(true);
            out
        }
        content::Opened::Sender(s) => {
            let mut out = signed(&s);
            out["ok"] = json!(false);
            out["reason"] = json!("sender");
            out
        }
        content::Opened::Refused(r) => json!({ "ok": false, "reason": r.name() }),
    };
    Ok(out.to_string())
}

/// The HPKE info a key backup's header is sealed under.
#[wasm_bindgen(js_name = backupHeaderInfo)]
pub fn backup_header_info(username: &str, version: u32) -> Result<Vec<u8>, JsError> {
    content::header_info(username, version).ok_or_else(|| JsError::new("Field too long"))
}

/// The key of one backup item.
#[wasm_bindgen(js_name = backupItemKey)]
pub fn backup_item_key(
    items_key: &[u8],
    username: &str,
    kind: &str,
    item: &str,
    version: u32,
) -> Result<Vec<u8>, JsError> {
    content::item_key(items_key, username, kind, item, version)
        .map(|k| k.to_vec())
        .ok_or_else(|| JsError::new("Invalid key"))
}

/// A backup item: the 12-byte `nonce`, then `plain` under AES-256-GCM.
#[wasm_bindgen(js_name = sealBackupItem)]
pub fn seal_backup_item(key: &[u8], plain: &[u8], nonce: &[u8]) -> Result<Vec<u8>, JsError> {
    let nonce: [u8; 12] = nonce.try_into().map_err(|_| JsError::new("Invalid key"))?;
    content::seal_item(&root_of(key)?, plain, nonce).ok_or_else(|| JsError::new("Invalid key"))
}

/// What `sealBackupItem` sealed; nothing when it doesn't open under `key`.
#[wasm_bindgen(js_name = openBackupItem)]
pub fn open_backup_item(key: &[u8], sealed: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
    Ok(content::open_item(&root_of(key)?, sealed))
}
