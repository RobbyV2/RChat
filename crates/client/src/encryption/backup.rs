//! Account key backups. The phrase seed only enters the serialized device
//! worker. The instance gets a purpose-bound proof and sealed backup records.
use super::{
    Device, Request, Start,
    host::Native,
    worker::{Engine, active, failed},
};
use crate::{Client, Error, Result, Secret, api};
use futures_util::TryStreamExt;
use rchat_crypto::{
    Suite,
    hash::Hash,
    kdf,
    sig::{Signature, SigningKey},
};
use rchat_e2ee::{
    codec, derive,
    device::{
        core::{Core, DeviceInfo},
        owner::ItemUpload,
    },
    profile,
};
use std::collections::BTreeSet;
use tokio::sync::oneshot;
use zeroize::{Zeroize, Zeroizing};

/// Counts for one backup or restore. Failed items could not be authenticated
/// or read and did not contribute to the restored epochs.
#[derive(Debug, Default)]
pub struct Report {
    pub version: u32,
    pub items: usize,
    pub epochs: usize,
    pub failed: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Save,
    Restore,
    ApproveAndRestore,
}

pub(super) struct Job {
    action: Action,
    seed: Secret<[u8; 64]>,
    code: Option<Secret<String>>,
    reply: oneshot::Sender<Result<Report>>,
}

impl Client {
    /// Resume an existing pending enrollment for one phrase approval. This
    /// never registers, rebinds, replaces or exposes a pending device handle.
    pub async fn restore_pending_backup(
        &self,
        id: &str,
        seed: Secret<[u8; 64]>,
        code: Option<Secret<String>>,
    ) -> Result<Report> {
        if !self.managed() || id.is_empty() {
            return Err(Error::Credential);
        }
        self.data_dir().ok_or(Error::Storage)?;
        let username = self.account().await?.username.clone();
        let device = self
            .start_device(Start::Session {
                username,
                label: None,
                proof: None,
                pending_id: Some(id.to_owned()),
            })
            .await?;
        let result = device
            .backup_job(Action::ApproveAndRestore, seed, code)
            .await;
        device.close().await;
        result
    }
}

pub(super) async fn check_pending(core: &Core<Native>, username: &str, id: &str) -> Result<()> {
    let device = core.device().map_err(failed)?.ok_or(Error::Credential)?;
    if device.shared
        || device.username != username
        || device.id != id
        || core.identity().await.map_err(failed)?.is_some()
    {
        return Err(Error::Credential);
    }
    let me = core.host().net.0.api().e2ee_me().send().await?.value;
    if !me
        .device
        .flatten()
        .is_some_and(|d| d.id == id && d.state == "pending")
    {
        return Err(Error::Credential);
    }
    Ok(())
}

impl Device {
    /// Create a backup or upload changes to an existing, verified backup.
    /// Supply the BIP39 seed of the account's twelve words and, for a new
    /// header on an account with two-factor authentication, a fresh TOTP.
    pub async fn backup(
        &self,
        seed: Secret<[u8; 64]>,
        code: Option<Secret<String>>,
    ) -> Result<Report> {
        if self.approval().is_some() {
            return Err(Error::Credential);
        }
        self.backup_job(Action::Save, seed, code).await
    }

    /// Restore history and trust locally. A pending device first certifies
    /// itself using the account's backup phrase and any required TOTP.
    pub async fn restore_backup(
        &mut self,
        seed: Secret<[u8; 64]>,
        code: Option<Secret<String>>,
    ) -> Result<Report> {
        let action = if self.approval().is_some() {
            Action::ApproveAndRestore
        } else {
            Action::Restore
        };
        let report = self.backup_job(action, seed, code).await?;
        self.started.approval = None;
        Ok(report)
    }

    async fn backup_job(
        &self,
        action: Action,
        seed: Secret<[u8; 64]>,
        code: Option<Secret<String>>,
    ) -> Result<Report> {
        if !self.client.managed() {
            return Err(Error::Credential);
        }
        self.request(|reply| {
            Request::Backup(Job {
                action,
                seed,
                code,
                reply,
            })
        })
        .await
    }
}

impl Job {
    pub(super) async fn run(self, sync: &Engine) {
        let result = perform(sync, self.action, self.seed, self.code).await;
        // open_header and seal_backup stage keys. No failed or cancelled
        // approval may leave them available to a later worker request.
        sync.core().drop_identity();
        sync.core().drop_backup();
        let _ = self.reply.send(result);
    }
}

struct Phrase {
    recovery: SigningKey,
    opening: Secret<String>,
    public: String,
}

impl Phrase {
    fn derive(seed: Secret<[u8; 64]>) -> Result<Self> {
        let root = |info: &[u8]| {
            kdf::hkdf(Hash::Sha256, seed.expose(), &[], info, 32)
                .map(Zeroizing::new)
                .map_err(|_| Error::Encrypted)
        };
        let account = root(b"rchat-account-v1")?;
        let e2ee = root(b"rchat-e2ee-v1")?;
        let (mut opening, public) =
            derive::phrase_key(e2ee.as_slice().try_into().map_err(|_| Error::Encrypted)?)
                .map_err(|_| Error::Encrypted)?;
        let encoded = Secret::new(codec::b64u(&opening));
        opening.zeroize();
        Ok(Self {
            recovery: SigningKey::from_seed(
                Suite::C1,
                account
                    .as_slice()
                    .try_into()
                    .map_err(|_| Error::Encrypted)?,
            ),
            opening: encoded,
            public: codec::b64u(&public),
        })
    }

    fn proof(
        &self,
        username: &str,
        purpose: &str,
        context: &str,
        challenge: api::Challenge,
        now: i64,
        code: Option<&Secret<String>>,
    ) -> Result<api::ReAuthBody> {
        if challenge.username != username
            || challenge.expires_at <= now
            || username.contains('\0')
            || context.contains('\0')
            || !codec::unb64u(&challenge.nonce).is_some_and(|n| n.len() == 32)
        {
            return Err(Error::Credential);
        }
        let nonce = challenge.nonce;
        let message = Zeroizing::new(format!(
            "rchat-recovery1\0{purpose}\0{username}\0{nonce}\0{context}"
        ));
        let sig = codec::b64u(self.recovery.sign(message.as_bytes()).raw());
        Ok(api::ReAuthBody {
            phrase: Some(Some(api::PhraseProof { nonce, sig })),
            code: code.map(|c| Some(c.expose().clone())),
            password: None,
            words: None,
            idp: None,
            fresh_session: None,
            recovery_code: None,
        })
    }

    async fn confirm(
        &self,
        client: &Client,
        username: &str,
        purpose: &str,
        context: &str,
        code: Option<&Secret<String>>,
    ) -> Result<api::ReAuthBody> {
        let challenge = client
            .api()
            .challenge(&api::ChallengeReq {
                username: username.to_owned(),
            })
            .send()
            .await?
            .value;
        self.proof(
            username,
            purpose,
            context,
            challenge,
            client.server_time_ms() / 1000,
            code,
        )
    }
}

// The typed API has serialized the request by the time we clear this copy.
fn erase(proof: &mut Option<Option<api::ReAuthBody>>) {
    if let Some(Some(auth)) = proof {
        auth.code.zeroize();
        if let Some(Some(phrase)) = &mut auth.phrase {
            phrase.nonce.zeroize();
            phrase.sig.zeroize();
        }
    }
}

struct Account {
    public: String,
    seq: u32,
    at: u64,
    version: u32,
}

fn bytes(text: &str) -> Result<Vec<u8>> {
    codec::unb64u(text).ok_or(Error::Encrypted)
}

impl Account {
    async fn read(sync: &Engine, device: &DeviceInfo, pending: bool) -> Result<Self> {
        let core = sync.core();
        let client = &core.host().net.0;
        let me = client.api().e2ee_me().send().await?.value;
        let bound = me.device.flatten().ok_or(Error::Credential)?;
        let expected = if pending { "pending" } else { "active" };
        if bound.id != device.id || bound.state != expected {
            return Err(Error::Credential);
        }
        let account = me.account.flatten().ok_or(Error::Encrypted)?;
        let seq = u32::try_from(account.identity_seq).map_err(|_| Error::Decode)?;
        let at = u64::try_from(account.account_at).map_err(|_| Error::Decode)?;
        let version = u32::try_from(me.backup.flatten().map_or(0, |b| b.version))
            .map_err(|_| Error::Decode)?;
        let marks = core.marks().await.map_err(failed)?.unwrap_or_default();
        let record = codec::account_bytes(&device.username, account.approved_only, at)
            .map_err(|_| Error::Encrypted)?;
        if seq == 0
            || seq < marks.identity_seq
            || at < marks.account_at
            || version < marks.backup_version.unwrap_or(0)
            || !profile::verify(
                &bytes(&account.identity_pub)?,
                &record,
                &bytes(&account.account_sig)?,
            )
        {
            return Err(Error::Encrypted);
        }
        let held = core.identity().await.map_err(failed)?;
        match held {
            Some(key) if !pending && key.public == account.identity_pub && key.seq == seq => (),
            None if pending => (),
            _ => return Err(Error::Credential),
        }
        Ok(Self {
            public: account.identity_pub,
            seq,
            at,
            version,
        })
    }

    fn voucher(&self, username: &str) -> Result<Vec<u8>> {
        codec::aek_bytes(username, &bytes(&self.public)?, self.seq).map_err(|_| Error::Encrypted)
    }

    fn verify(&self, username: &str, phrase: &Phrase, header: &api::BackupOut) -> Result<()> {
        if self.version == 0
            || header.version != i64::from(self.version)
            || header.phrase_pub != phrase.public
            || header.bytes < 0
        {
            return Err(Error::Encrypted);
        }
        let pubs = codec::backup_pubs_bytes(username, self.version, &bytes(&header.phrase_pub)?)
            .map_err(|_| Error::Encrypted)?;
        let voucher = Signature::from_raw(Suite::C1, &bytes(&header.aek_sig)?)
            .map_err(|_| Error::Encrypted)?;
        if !profile::verify(&bytes(&self.public)?, &pubs, &bytes(&header.pubs_sig)?)
            || phrase
                .recovery
                .verifying_key()
                .verify(&self.voucher(username)?, &voucher)
                .is_err()
        {
            return Err(Error::Encrypted);
        }
        Ok(())
    }
}

async fn perform(
    sync: &Engine,
    action: Action,
    seed: Secret<[u8; 64]>,
    code: Option<Secret<String>>,
) -> Result<Report> {
    let core = sync.core();
    let network = &core.host().net;
    let client = &network.0;
    if !client.managed() || network.1.is_some() {
        return Err(Error::Credential);
    }
    let device = core.device().map_err(failed)?.ok_or(Error::Credential)?;
    if device.shared
        || device.username != sync.me().username
        || device.id != sync.me().device
        || device.signature_pub != sync.me().signature_pub
    {
        return Err(Error::Credential);
    }

    let pending = action == Action::ApproveAndRestore;
    let mut account = Account::read(sync, &device, pending).await?;
    let phrase = Phrase::derive(seed)?;
    let user = &device.username;
    let header = match client.api().e2ee_get_backup().send().await {
        Ok(reply) => {
            // Reuse a live header only after verifying it and opening it.
            // Never silently replace an unreadable backup or lose older item keys.
            let header = reply.value;
            account.verify(user, &phrase, &header)?;
            let (public, seq) = core
                .open_header(
                    user,
                    account.version,
                    phrase.opening.expose(),
                    &header.header,
                )
                .await
                .map_err(failed)?
                .ok_or(Error::Encrypted)?;
            if public != account.public || seq != account.seq {
                return Err(Error::Encrypted);
            }
            if pending {
                approve(sync, &device, &account, &phrase, code.as_ref()).await?;
                core.keep_identity(seq).await.map_err(failed)?;
            } else {
                core.drop_identity();
            }
            header
        }
        Err(Error::Api(e)) if e.api.status == 404 && action == Action::Save => {
            // Deleted headers leave their version in /me. The server requires
            // the exact successor and a fresh, phrase-bound challenge.
            account.version = account.version.checked_add(1).ok_or(Error::Encrypted)?;
            create(sync, &account, &phrase, code.as_ref()).await?
        }
        Err(e) => return Err(e),
    };
    drop(code);
    drop(phrase);
    if !active(sync).await? {
        return Err(Error::Credential);
    }
    core.keep_backup(account.version, &header.phrase_pub)
        .await
        .map_err(failed)?;
    core.note_marks(account.seq, account.at)
        .await
        .map_err(failed)?;
    if action == Action::Save {
        upload(sync, &header, account.version).await
    } else {
        restore(sync, &header, account.version).await
    }
}

async fn create(
    sync: &Engine,
    account: &Account,
    phrase: &Phrase,
    code: Option<&Secret<String>>,
) -> Result<api::BackupOut> {
    let core = sync.core();
    let client = &core.host().net.0;
    let user = &sync.me().username;
    let (pubs_sig, header) = core
        .seal_backup(user, account.version, &phrase.public)
        .await
        .map_err(failed)?;
    let aek_sig = codec::b64u(phrase.recovery.sign(&account.voucher(user)?).raw());
    let auth = phrase
        .confirm(client, user, "set_e2ee_backup", &phrase.public, code)
        .await?;
    let mut body = api::BackupPut {
        version: i64::from(account.version),
        phrase_pub: phrase.public.clone(),
        pubs_sig,
        aek_sig,
        header,
        reauth: Some(Some(auth)),
    };
    let call = client.api().e2ee_put_backup(&body);
    erase(&mut body.reauth);
    let stored = call.send().await?.value;
    account.verify(user, phrase, &stored)?;
    if stored.header != body.header {
        return Err(Error::Encrypted);
    }
    Ok(stored)
}

async fn approve(
    sync: &Engine,
    device: &DeviceInfo,
    account: &Account,
    phrase: &Phrase,
    code: Option<&Secret<String>>,
) -> Result<()> {
    let core = sync.core();
    let client = &core.host().net.0;
    let issued_at = u64::try_from(client.server_time_ms() / 1000).map_err(|_| Error::Decode)?;
    let cert = core
        .certify_self(issued_at, account.seq)
        .await
        .map_err(failed)?;
    let context = format!("{}:{}", device.id, device.signature_pub);
    let auth = phrase
        .confirm(client, &device.username, "approve_device", &context, code)
        .await?;
    let mut body = api::ApproveReq {
        cert: api::Cert {
            identity_seq: i64::from(cert.identity_seq),
            issued_at: cert.issued_at as i64,
            sig: cert.sig,
            v: None,
            app: None,
        },
        reauth: Some(Some(auth)),
        secrets: None,
    };
    let call = client.api().e2ee_approve(&device.id, &body);
    erase(&mut body.reauth);
    let row = call.send().await?.value.device;
    let signed = row.cert.flatten().ok_or(Error::Credential)?;
    if row.username != device.username
        || row.id != device.id
        || row.kind != "device"
        || row.state != "active"
        || row.chat_list.flatten().is_some()
        || row.signature_pub != device.signature_pub
        || row.history_pub != device.history_pub
        || signed.app.flatten().is_some()
        || signed.v.flatten().unwrap_or(1) != 1
        || signed.sig != body.cert.sig
        || signed.identity_seq != body.cert.identity_seq
        || signed.issued_at != body.cert.issued_at
    {
        return Err(Error::Credential);
    }
    Ok(())
}

async fn unchanged(client: &Client, header: &api::BackupOut) -> Result<i64> {
    let current = client.api().e2ee_get_backup().send().await?.value;
    if current.version != header.version
        || current.header != header.header
        || current.phrase_pub != header.phrase_pub
        || current.aek_sig != header.aek_sig
        || current.pubs_sig != header.pubs_sig
        || current.bytes < 0
    {
        return Err(Error::Encrypted);
    }
    Ok(current.bytes)
}

async fn upload(sync: &Engine, header: &api::BackupOut, version: u32) -> Result<Report> {
    let core = sync.core();
    let client = &core.host().net.0;
    let (items, upto) = core
        .backup_items(&sync.me().username)
        .await
        .map_err(failed)?
        .ok_or(Error::Encrypted)?;
    let report = Report {
        version,
        items: items.len(),
        ..Default::default()
    };
    let mut items = items.into_iter().peekable();
    let mut total = header.bytes;
    while items.peek().is_some() {
        let mut batch = Vec::new();
        let mut size = 0;
        while let Some(row) = items.peek() {
            if batch.len() >= 100 || (!batch.is_empty() && size + row.data.len() > 4 * 1024 * 1024)
            {
                break;
            }
            if row.version != version {
                return Err(Error::Encrypted);
            }
            size += row.data.len();
            let row = items.next().ok_or(Error::Encrypted)?;
            batch.push(api::ItemIn {
                item: row.item,
                kind: row.kind,
                data: row.data,
                version: i64::from(version),
            });
        }
        total = client
            .api()
            .e2ee_put_backup_items(&api::ItemsPut { items: batch })
            .send()
            .await?
            .value
            .bytes;
    }
    // Failed batches and concurrent replacements leave the upload cursor alone.
    if unchanged(client, header).await? != total || !active(sync).await? {
        return Err(Error::Encrypted);
    }
    core.backup_done(&upto).await.map_err(failed)?;
    Ok(report)
}

async fn restore(sync: &Engine, header: &api::BackupOut, version: u32) -> Result<Report> {
    let core = sync.core();
    let client = &core.host().net.0;
    let mut report = Report {
        version,
        ..Default::default()
    };
    let mut seen = BTreeSet::new();
    let mut size = 0_i64;
    let mut pages = std::pin::pin!(client.api().e2ee_backup_items(&Default::default()).pages());
    while let Some(page) = pages.try_next().await? {
        let mut batch = Vec::with_capacity(page.len());
        for row in page {
            if !(1..=header.version).contains(&row.version)
                || !matches!(row.kind.as_str(), "epochs" | "trust")
                || !(1..=200).contains(&row.item.len())
                || !row.item.bytes().all(|b| b.is_ascii_graphic())
                || !seen.insert((row.kind.clone(), row.item.clone()))
            {
                return Err(Error::Decode);
            }
            let len = bytes(&row.data)?.len();
            if !(1..=1024 * 1024).contains(&len) {
                return Err(Error::Decode);
            }
            size = size
                .checked_add(len as i64)
                .filter(|n| *n <= header.bytes)
                .ok_or(Error::Decode)?;
            batch.push(ItemUpload {
                kind: row.kind,
                item: row.item,
                data: row.data,
                version: row.version as u32,
            });
        }
        let kept = core
            .restore_items(&sync.me().username, &batch)
            .await
            .map_err(failed)?;
        report.items += batch.len();
        report.epochs += kept.epochs;
        report.failed += kept.failed;
    }
    if size != header.bytes || unchanged(client, header).await? != size || !active(sync).await? {
        return Err(Error::Encrypted);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encryption::{files::Files, host::Driver, network::Network};
    use axum::{
        Json, Router,
        extract::{Path, State},
        http::StatusCode,
        routing::{get, post},
    };
    use rchat_e2ee::device::{
        core::certified,
        host::Sealing,
        sync::{Me, Site},
    };
    use serde_json::{Value, json};
    use std::{
        rc::Rc,
        sync::{Arc, Mutex},
    };

    // Public BIP39 and per-purpose vectors from the browser backup phrase tests.
    fn seed() -> Secret<[u8; 64]> {
        let raw = codec::unhex(concat!(
            "5eb00bbddcf069084889a8ab9155568165f5c453ccb85e70811aaed6f6da5fc1",
            "9a5ac40b389cd370d086206dec8aa6c43daea6690f20ad3d8d48b2d2ce9e38e4"
        ))
        .unwrap();
        Secret::new(raw.try_into().unwrap())
    }

    fn recovery() -> SigningKey {
        let raw = codec::unhex("3ce6f2b19c948b2c6f3cc5d0f429bab3812866054615593caf48839dec55ca2f")
            .unwrap();
        SigningKey::from_seed(Suite::C1, raw.as_slice().try_into().unwrap())
    }

    #[test]
    fn browser_phrase_keys_and_challenge_binding() {
        let phrase = Phrase::derive(seed()).unwrap();
        let root = codec::unhex("280ac01dfeb277eb8e522fa262ad6b861d799c0be8de0c134d1d1cce41548374")
            .unwrap();
        let (_, expected) = derive::phrase_key(root.as_slice().try_into().unwrap()).unwrap();
        assert!(phrase.public == codec::b64u(&expected));
        assert!(phrase.recovery.verifying_key() == recovery().verifying_key());
        let challenge = || api::Challenge {
            username: "alice".into(),
            nonce: codec::b64u(&[17; 32]),
            expires_at: 123,
        };
        let answer = |user, challenge, now| {
            phrase.proof(user, "approve_device", "id:pub", challenge, now, None)
        };
        assert!(answer("bob", challenge(), 1).is_err());
        assert!(answer("alice", challenge(), 123).is_err());
        let mut wrong = challenge();
        wrong.nonce = codec::b64u(&[17; 31]);
        assert!(answer("alice", wrong, 1).is_err());
        let mut body = Some(Some(answer("alice", challenge(), 122).unwrap()));
        erase(&mut body);
        let proof = body.flatten().unwrap().phrase.flatten().unwrap();
        assert!(proof.nonce.is_empty() && proof.sig.is_empty());
    }

    type Data = Arc<Mutex<Value>>;

    fn check_proof(body: &Value, purpose: &str, context: &str) {
        let auth = &body["reauth"];
        assert!(auth.as_object().unwrap().len() == 2 && auth["code"] == "123456");
        let proof = &auth["phrase"];
        let nonce = codec::b64u(&[17; 32]);
        assert!(proof.as_object().unwrap().len() == 2 && proof["nonce"] == nonce);
        let message = ["rchat-recovery1", purpose, "alice", &nonce, context].join("\0");
        assert!(codec::verify_stored(
            &recovery().verifying_key().classical_bytes(),
            message.as_bytes(),
            &bytes(proof["sig"].as_str().unwrap()).unwrap(),
        ));
    }

    fn server(data: Data) -> Router {
        Router::new()
            .route("/api/v1/e2ee/me", get(|State(data): State<Data>| async move {
                let s = data.lock().unwrap();
                Json(json!({"account":s["account"], "device":s["device"], "backup":s["backup"]}))
            }))
            .route("/api/v1/auth/recovery/challenge", post(|Json(body): Json<Value>| async move {
                assert!(body == json!({"username":"alice"}));
                Json(json!({"username":"alice","expires_at":4_102_444_800_i64,"nonce":codec::b64u(&[17;32])}))
            }))
            .route("/api/v1/e2ee/backup", get(|State(data): State<Data>| async move {
                let s = data.lock().unwrap();
                if s["backup"].is_null() { Err(StatusCode::NOT_FOUND) } else { Ok(Json(s["backup"].clone())) }
            }).put(|State(data): State<Data>, Json(mut body): Json<Value>| async move {
                check_proof(&body, "set_e2ee_backup", body["phrase_pub"].as_str().unwrap());
                assert!(body.as_object().unwrap().len() == 6 && body["version"] == 1);
                body.as_object_mut().unwrap().remove("reauth");
                body["updated_at"] = json!(100);
                body["bytes"] = json!(0);
                let mut s = data.lock().unwrap();
                assert!(s["backup"].is_null());
                s["backup"] = body.clone();
                Json(body)
            }))
            .route("/api/v1/e2ee/backup/items", get(|State(data): State<Data>| async move {
                Json(data.lock().unwrap()["items"].clone())
            }).put(|State(data): State<Data>, Json(body): Json<Value>| async move {
                let mut s = data.lock().unwrap();
                if s["fail"] == true {
                    s["fail"] = json!(false);
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                let mut items = body["items"].clone();
                let mut total = 0;
                for row in items.as_array_mut().unwrap() {
                    assert!(row.as_object().unwrap().len() == 4 && row["version"] == 1);
                    let sealed = bytes(row["data"].as_str().unwrap()).unwrap();
                    assert!(serde_json::from_slice::<Value>(&sealed).is_err());
                    total += sealed.len();
                    row["updated_at"] = json!(100);
                }
                s["items"] = items;
                s["backup"]["bytes"] = json!(total);
                Ok(Json(json!({"bytes":total})))
            }))
            .route("/api/v1/e2ee/devices/{id}/approve", post(
                |State(data): State<Data>, Path(id): Path<String>, Json(body): Json<Value>| async move {
                    let mut s = data.lock().unwrap();
                    let mut row = s["device"].clone();
                    assert!(row["id"] == id && row["state"] == "pending");
                    assert!(body.as_object().unwrap().len() == 2 && body.get("secrets").is_none());
                    let context = format!("{id}:{}", row["signature_pub"].as_str().unwrap());
                    check_proof(&body, "approve_device", &context);
                    row["cert"] = body["cert"].clone();
                    row["state"] = json!("active");
                    assert!(certified(
                        "alice", &serde_json::from_value(row.clone()).unwrap(),
                        s["account"]["identity_pub"].as_str().unwrap(),
                    ));
                    s["device"] = row.clone();
                    Json(json!({"device":row}))
                },
            ))
            .with_state(data)
    }

    async fn native(client: &Client, slot: &str) -> Rc<Core<Native>> {
        let files = Files::open(client.data_dir().unwrap(), client.origin(), slot).unwrap();
        Rc::new(
            Core::start(
                Native {
                    files,
                    net: Network(client.clone(), None),
                },
                true,
            )
            .await
            .unwrap(),
        )
    }

    fn engine(core: Rc<Core<Native>>, state: &str, data: &Data) -> Engine {
        let device = core.device().unwrap().unwrap();
        data.lock().unwrap()["device"] = json!({
            "id":device.id, "username":"alice", "kind":"device", "state":state, "created_at":1,
            "signature_pub":device.signature_pub, "history_pub":device.history_pub, "keypackages":1,
        });
        let me = Me {
            username: device.username,
            device: device.id,
            signature_pub: device.signature_pub,
        };
        let site = Site {
            host: "chat.example".into(),
            ds_key: None,
            compliance_key: None,
            catchup_max_mib: 1,
            keypackages_per_device: 2,
            keypackage_days: 2,
        };
        let driver = Driver {
            core: core.clone(),
            site: site.into(),
        };
        Engine::new(core, driver, me)
    }

    async fn run(sync: &Engine, action: Action, seed: Secret<[u8; 64]>) -> Result<Report> {
        let (reply, result) = oneshot::channel();
        Job {
            action,
            seed,
            code: Some(Secret::new("123456".into())),
            reply,
        }
        .run(sync)
        .await;
        result.await.unwrap()
    }

    #[tokio::test]
    async fn missing_or_mismatched_pending_state_never_enrolls_or_replaces_a_device() {
        let tmp = tempfile::tempdir().unwrap();
        let token = Client::builder("https://example.invalid")
            .data_dir(tmp.path())
            .token(Secret::new("personal".into()))
            .build()
            .unwrap();
        assert!(matches!(
            token.restore_pending_backup("other", seed(), None).await,
            Err(Error::Credential)
        ));
        let core = native(&token, "empty").await;
        assert!(matches!(
            check_pending(&core, "alice", "absent").await,
            Err(Error::Credential)
        ));
        assert!(core.device().unwrap().is_none());
        let original = core.new_device("alice", false, None).await.unwrap();
        assert!(matches!(
            check_pending(&core, "alice", "other").await,
            Err(Error::Credential)
        ));
        assert!(matches!(
            check_pending(&core, "bob", &original.id).await,
            Err(Error::Credential)
        ));
        assert_eq!(core.device().unwrap().unwrap().id, original.id);
    }

    #[tokio::test]
    async fn failed_upload_retries_and_only_the_right_phrase_approves_and_restores() {
        let data = Arc::new(Mutex::new(json!({"fail":true})));
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let site = format!("http://{}", listener.local_addr().unwrap());
        let app = server(data.clone());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let tmp = tempfile::tempdir().unwrap();
        let client = Client::builder(&site)
            .data_dir(tmp.path())
            .build()
            .unwrap()
            .signed(&Secret::new("session".into()))
            .unwrap();
        let owner = native(&client, "owner").await;
        owner.new_device("alice", false, None).await.unwrap();
        let identity = owner.new_identity("alice", 10, false).unwrap();
        owner.keep_identity(1).await.unwrap();
        data.lock().unwrap()["account"] = json!({
            "identity_pub":identity.identity_pub, "identity_seq":1, "approved_only":false,
            "account_at":10, "account_sig":identity.account.sig,
        });
        let gid = "0123456789abcdef0123456789abcdef";
        let group = codec::RChatGroup {
            instance: "chat.example".into(),
            audience: codec::Audience::Dm,
            space_id: [9; 16],
            generation: 1,
            compliance: false,
            public: false,
            compliance_key: vec![],
        };
        let ds = profile::SignatureKeys::from_seed(&[6; 32]);
        owner.create(gid, &group, ds.public()).await.unwrap();
        owner.keep(gid, 100, 0).await.unwrap();
        let original = owner.exports_of(Sealing::Own, gid).await.unwrap();
        assert!(!original.is_empty());
        let a = engine(owner.clone(), "active", &data);
        assert!(
            matches!(run(&a, Action::Save, seed()).await, Err(Error::Api(e)) if e.api.status == 413)
        );
        let saved = run(&a, Action::Save, seed()).await.unwrap();
        assert_eq!((saved.version, saved.items), (1, 2));
        assert_eq!(run(&a, Action::Save, seed()).await.unwrap().items, 0);

        let target = native(&client, "target").await;
        let pending = target.new_device("alice", false, None).await.unwrap();
        assert!(check_pending(&target, "alice", &pending.id).await.is_err());
        let b = engine(target.clone(), "pending", &data);
        check_pending(&target, "alice", &pending.id).await.unwrap();
        assert!(run(&b, Action::Save, seed()).await.is_err());
        assert!(
            run(&b, Action::ApproveAndRestore, Secret::new([0; 64]))
                .await
                .is_err()
        );
        for field in ["pubs_sig", "aek_sig", "header"] {
            let saved = data.lock().unwrap()["backup"][field].take();
            data.lock().unwrap()["backup"][field] = json!("AA");
            assert!(run(&b, Action::ApproveAndRestore, seed()).await.is_err());
            data.lock().unwrap()["backup"][field] = saved;
        }
        assert!(target.identity().await.unwrap().is_none());
        assert!(target.backup().await.unwrap().is_none());
        assert!(data.lock().unwrap()["device"]["state"] == "pending");
        let restored = run(&b, Action::ApproveAndRestore, seed()).await.unwrap();
        assert_eq!((restored.items, restored.failed), (2, 0));
        assert!(restored.epochs > 0);
        assert!(target.identity().await.unwrap().unwrap().public == identity.identity_pub);
        let got = target.exports_of(Sealing::Own, gid).await.unwrap();
        assert!(got[0].content == original[0].content);
        let mut item = bytes(data.lock().unwrap()["items"][0]["data"].as_str().unwrap()).unwrap();
        item[0] ^= 1;
        data.lock().unwrap()["items"][0]["data"] = json!(codec::b64u(&item));
        assert_eq!(run(&b, Action::Restore, seed()).await.unwrap().failed, 1);
        data.lock().unwrap()["backup"] = Value::Null;
        assert!(run(&b, Action::Save, seed()).await.is_err());
        assert!(data.lock().unwrap()["backup"].is_null());
        task.abort();
    }
}
