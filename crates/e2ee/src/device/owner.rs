//! The rest of what a device does with what it keeps: content sealed and opened in its groups,
//! the account's key backup, a keys file's contents, and the keys of calls.

use std::collections::BTreeMap;

use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::content::{self, Fields, Opened, Signer};
use super::core::{Core, Done, Fail};
use super::host::{Host, Sealing};
use super::records::{BackupRow, ItemsKeyRow, Marks, One, UploadedRow, Upto, items_aad, meta};
use super::runs::{EpochsItem, item_name};
use super::trust;
use super::windows;
use crate::codec::{self, lp};
use crate::ephemeral::TIMERS;
use crate::notice::Pad;
use crate::profile::{KEY_SUITE, SignatureKeys};

/// The item name of a backup's trust records.
pub const TRUST_ITEM: &str = "trust";
/// The highest mode sequence a call key may have, exclusive.
pub const MODE_SEQ_LIMIT: u64 = 1 << 31;

/// A message sealed for its group: the envelope, its franking commitment and the epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedContent {
    pub env: String,
    pub frank: String,
    pub epoch: u64,
}

/// What opening stored content gave: the envelope's answer, or that this device keeps no key of
/// its epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpenedContent {
    Opened(Box<Opened>),
    MissingEpoch,
}

/// The key backup this device holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupFacts {
    pub version: u32,
    pub phrase_pub: String,
    pub items_version: u32,
}

/// A backup item ready to upload: its kind, name, version and sealed data (base64url).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemUpload {
    pub kind: String,
    pub item: String,
    pub version: u32,
    pub data: String,
}

/// Up to where an upload reaches.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Uploaded {
    pub groups: BTreeMap<String, Upto>,
    pub trust: String,
}

/// What restoring a page of items did: epochs kept, and items that didn't open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Restored {
    pub epochs: usize,
    pub failed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeysIdentity {
    Kept,
    Imported,
    None,
}

/// What a keys file's import kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeysImported {
    pub epochs: usize,
    pub trust: usize,
    pub identity: KeysIdentity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeysRefused {
    Damaged,
    OtherAccount,
}

/// A leaf of a call's epoch: its index and its account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallLeaf {
    pub leaf: u32,
    pub username: String,
}

/// The epochs of a group this device can make call keys for, with their device leaves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallEpochs {
    pub epoch: u64,
    pub leaf: Option<u32>,
    pub epochs: Vec<(u64, Vec<CallLeaf>)>,
}

/// One call key asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallKeyAsk {
    pub epoch: u64,
    pub mode_seq: u64,
    pub leaf: u32,
    pub source: u8,
    pub instance: Vec<u8>,
}

#[derive(Deserialize)]
struct Header {
    v: i64,
    identity_sk: String,
    identity_seq: u32,
    items_keys: Vec<super::approve::ItemsKey>,
}

#[derive(Deserialize)]
struct KeysFile {
    v: i64,
    username: String,
    #[serde(default)]
    epochs: Vec<serde_json::Value>,
    #[serde(default)]
    trust: Vec<serde_json::Value>,
    identity_sk: Option<String>,
    identity_seq: Option<u32>,
}

const KEYS_RUNS_MAX: usize = 100_000;
const KEYS_TRUST_MAX: usize = 10_000;

fn label(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    // Labels are short constants.
    let _ = lp(&mut out, text.as_bytes());
    out
}

fn expand(prk: &[u8], info: &[u8], out: &mut [u8]) -> Done<()> {
    hkdf::Hkdf::<Sha256>::from_prk(prk)
        .map_err(|_| Fail::Invalid)?
        .expand(info, out)
        .map_err(|_| Fail::Invalid)
}

/// The secret of call `call_id` in `scope` at mode `mode_seq`, under an epoch's call root.
pub fn call_secret(
    root: &[u8],
    scope: &str,
    call_id: &[u8],
    mode_seq: u32,
) -> Done<Zeroizing<[u8; 32]>> {
    let mut info = label("rchat sframe v1");
    lp(&mut info, scope.as_bytes())?;
    info.extend_from_slice(call_id);
    info.extend_from_slice(&mode_seq.to_be_bytes());
    let mut out = Zeroizing::new([0u8; 32]);
    expand(root, &info, &mut out[..])?;
    Ok(out)
}

/// The 16-byte frame key of one sender's source in a call.
pub fn frame_key(
    secret: &[u8; 32],
    leaf: u32,
    source: u8,
    instance: &[u8],
) -> Done<Zeroizing<[u8; 16]>> {
    let mut info = label("rchat sframe key v2");
    info.extend_from_slice(&leaf.to_be_bytes());
    info.push(source);
    info.extend_from_slice(instance);
    let mut out = Zeroizing::new([0u8; 16]);
    expand(secret, &info, &mut out[..])?;
    Ok(out)
}

fn seed_of(bytes: &[u8]) -> Option<Zeroizing<[u8; 32]>> {
    Some(Zeroizing::new(bytes.try_into().ok()?))
}

impl<H: Host> Core<H> {
    // The content secret of `gid` at `epoch`, from what this device kept; read once per group.
    async fn content_root(
        &self,
        sealing: Sealing,
        gid: &str,
        epoch: u64,
    ) -> Done<Option<Zeroizing<Vec<u8>>>> {
        if let Some(r) = self.cached_root(gid, epoch) {
            return Ok(Some(r));
        }
        let kept = self.exports_of(sealing, gid).await?;
        let known: BTreeMap<u64, Zeroizing<Vec<u8>>> =
            kept.into_iter().map(|e| (e.epoch, e.content)).collect();
        let found = known.get(&epoch).cloned();
        self.cache_roots(gid, known);
        Ok(found)
    }

    /// Seals `inner` (its JSON bytes) for `scope` in group `gid` at its current epoch, signed by
    /// this device's leaf: a new message (`row` 1, `target` 0), or an edit, reaction, vote or
    /// poll close of message `target`. `None` when it doesn't fit or the device holds no leaf.
    pub async fn seal_content(
        &self,
        gid: &str,
        scope: &str,
        inner: &[u8],
        row: u8,
        target: u64,
    ) -> Done<Option<SealedContent>> {
        let (_, sealing) = self.ready().await?;
        let Some((epoch, leaf)) = self.position(gid).await? else {
            return Ok(None);
        };
        let Some(head) = content::parse_inner(inner) else {
            return Ok(None);
        };
        let timer = head.exp;
        let g: [u8; 16] = codec::unhex(gid)
            .and_then(|b| b.try_into().ok())
            .ok_or(Fail::Protocol(crate::Error::NoGroup))?;
        let secrets = self.with_mls(|m| m.exports(&g))??;
        let (root, window) = match timer {
            0 => (Some(Zeroizing::new(secrets.content)), 0),
            t if TIMERS.contains(&t) => {
                let r = self
                    .ratchets(sealing, gid)
                    .await?
                    .into_iter()
                    .find(|r| r.epoch == epoch && r.timer == t);
                match r {
                    Some(r) => {
                        let w = windows::window_now(&r, self.device_secs());
                        (windows::key_of(&r, w)?.map(|k| Zeroizing::new(*k)), w)
                    }
                    None => (None, 0),
                }
            }
            _ => (None, 0),
        };
        let Some(root) = root else {
            return Ok(None);
        };
        let f = Fields {
            group: gid.to_owned(),
            epoch,
            leaf,
            timer,
            window,
            row,
            scope: scope.to_owned(),
            thread_root: 0,
            target,
        };
        let mut nonce = [0u8; 12];
        self.host().random(&mut nonce);
        let _turn = self.turns().take(meta::APPLICATIONS).await;
        if !self.applications_allow(&g, gid, scope)? {
            return Ok(None);
        }
        let sealed = self.with_mls(|m| {
            if m.epoch(&g) != Some(epoch) {
                return None;
            }
            content::seal(&root, &f, inner, |msg| m.sign(msg), Pad::Standard, nonce)
        })?;
        Ok(sealed.map(|s| SealedContent {
            env: s.env,
            frank: s.frank,
            epoch,
        }))
    }

    /// Opens stored content with the secret this device kept for its epoch.
    pub async fn open_content(
        &self,
        f: &Fields,
        env: &str,
        frank: &str,
        signer: &Signer<'_>,
    ) -> Done<OpenedContent> {
        let (_, sealing) = self.ready().await?;
        let root = match f.timer {
            0 => self.content_root(sealing, &f.group, f.epoch).await?,
            t => {
                let r = self
                    .ratchets(sealing, &f.group)
                    .await?
                    .into_iter()
                    .find(|r| r.epoch == f.epoch && r.timer == t);
                match r {
                    Some(r) => windows::key_of(&r, f.window)?.map(|k| Zeroizing::new(k.to_vec())),
                    None => None,
                }
            }
        };
        let Some(root) = root.and_then(|r| <[u8; 32]>::try_from(r.as_slice()).ok()) else {
            return Ok(OpenedContent::MissingEpoch);
        };
        Ok(OpenedContent::Opened(Box::new(content::open(
            &root, env, f, frank, signer,
        ))))
    }

    /// The key backup this device holds.
    pub async fn backup(&self) -> Done<Option<BackupFacts>> {
        let b: Option<BackupRow> = self.meta_row(meta::BACKUP).await?;
        Ok(b.map(|b| BackupFacts {
            items_version: b.keys.iter().map(|k| k.version).max().unwrap_or(0),
            version: b.version,
            phrase_pub: b.phrase_pub,
        }))
    }

    /// Seals a new backup header for `username` as `version` to the phrase key `phrase_pub`,
    /// with a new items key of that version besides every older one, and signs the phrase key
    /// with the account key. The new items key is held until `keep_backup`: the signature over
    /// the phrase key and the sealed header, base64url.
    pub async fn seal_backup(
        &self,
        username: &str,
        version: u32,
        phrase_pub: &str,
    ) -> Done<(String, String)> {
        let (row, sealing, id, sk) = self.held_key().await?;
        let have = self
            .items_keys(&row, sealing)
            .await?
            .map(|(_, k)| k)
            .unwrap_or_default();
        let fresh: [u8; 32] = {
            let mut k = [0u8; 32];
            self.host().random(&mut k);
            k
        };
        let mut keys: Vec<(u32, Zeroizing<Vec<u8>>)> =
            vec![(version, Zeroizing::new(fresh.to_vec()))];
        keys.extend(have.into_iter().filter(|(v, _)| *v < version));
        let pub_bytes = codec::unb64u(phrase_pub)
            .filter(|b| !b.is_empty())
            .ok_or(Fail::Invalid)?;
        let plain = Zeroizing::new(
            serde_json::to_vec(&serde_json::json!({
                "v": 1,
                "identity_sk": codec::b64u(&sk[..]),
                "identity_seq": id.seq,
                "items_keys": keys
                    .iter()
                    .map(|(v, k)| serde_json::json!({ "version": v, "key": codec::b64u(k) }))
                    .collect::<Vec<_>>(),
            }))
            .map_err(|_| Fail::Invalid)?,
        );
        let info = content::header_info(username, version).ok_or(Fail::Invalid)?;
        let to = EncapsulationKey::decode(&pub_bytes).map_err(|_| Fail::Invalid)?;
        let header =
            rchat_crypto::hpke::seal(&to, &info, &[], &plain).map_err(|_| Fail::Invalid)?;
        let pubs = codec::backup_pubs_bytes(username, version, &pub_bytes)?;
        self.hold_items(keys);
        Ok((
            codec::b64u(&SignatureKeys::from_seed(&sk).sign_bytes(&pubs)),
            codec::b64u(&header),
        ))
    }

    /// Opens header `header` of `username`'s backup `version` with the phrase key's seed. Its
    /// account key is held as `new_identity` holds one, and its items keys until `keep_backup`;
    /// `None` when it doesn't open or doesn't read as a header.
    pub async fn open_header(
        &self,
        username: &str,
        version: u32,
        phrase_seed: &str,
        header: &str,
    ) -> Done<Option<(String, u32)>> {
        let (Some(seed), Some(sealed)) = (
            codec::unb64u(phrase_seed).and_then(|s| seed_of(&s)),
            codec::unb64u(header),
        ) else {
            return Ok(None);
        };
        let key = DecapsulationKey::from_seed(KEY_SUITE, &seed);
        let info = content::header_info(username, version).ok_or(Fail::Invalid)?;
        let Ok(plain) = rchat_crypto::hpke::open(&key, &info, &[], &sealed) else {
            return Ok(None);
        };
        let plain = Zeroizing::new(plain);
        let Ok(h) = serde_json::from_slice::<Header>(&plain) else {
            return Ok(None);
        };
        if h.v != 1 {
            return Ok(None);
        }
        let mut keys: Vec<(u32, Zeroizing<Vec<u8>>)> = h
            .items_keys
            .iter()
            .filter_map(|k| {
                let key = codec::unb64u(&k.key).filter(|key| key.len() == 32)?;
                let v = u32::try_from(k.version)
                    .ok()
                    .filter(|v| *v > 0 && *v <= version)?;
                Some((v, Zeroizing::new(key)))
            })
            .collect();
        let sk = codec::unb64u(&h.identity_sk).and_then(|s| seed_of(&s));
        let Some(sk) = sk.filter(|_| keys.iter().any(|(v, _)| *v == version)) else {
            return Ok(None);
        };
        keys.sort_by_key(|(v, _)| std::cmp::Reverse(*v));
        let public = codec::b64u(SignatureKeys::from_seed(&sk).public());
        self.hold_fresh(sk);
        self.hold_items(keys);
        Ok(Some((public, h.identity_seq)))
    }

    /// Keeps the items keys `seal_backup` or `open_header` held, for header `version` sealed to
    /// `phrase_pub`, with every items key this device had.
    pub async fn keep_backup(&self, version: u32, phrase_pub: &str) -> Done<()> {
        let (row, sealing) = self.ready().await?;
        let fresh = self.take_items().ok_or(Fail::NoIdentity)?;
        let have = self
            .items_keys(&row, sealing)
            .await?
            .map(|(_, k)| k)
            .unwrap_or_default();
        let mut keys: BTreeMap<u32, Zeroizing<Vec<u8>>> = have.into_iter().collect();
        keys.extend(fresh);
        let mut rows = Vec::new();
        for (v, key) in &keys {
            rows.push(ItemsKeyRow {
                version: *v,
                key: self
                    .seal_with(sealing, &items_aad(&row.id, *v), key)
                    .await?,
            });
        }
        let kept = BackupRow {
            v: One,
            version,
            phrase_pub: phrase_pub.to_owned(),
            keys: rows,
        };
        self.put_meta_row(meta::BACKUP, Some(&kept)).await?;
        self.raise_marks(0, 0, Some((version, phrase_pub))).await
    }

    pub fn drop_backup(&self) {
        self.take_items();
    }

    /// What to back up from this device: each group's epochs since the last upload, as whole
    /// items, and the trust store when it changed; all sealed under the newest items key.
    pub async fn backup_items(&self, username: &str) -> Done<Option<(Vec<ItemUpload>, Uploaded)>> {
        let (row, sealing) = self.ready().await?;
        let Some((_, keys)) = self.items_keys(&row, sealing).await? else {
            return Ok(None);
        };
        let Some((version, newest)) = keys.into_iter().next() else {
            return Ok(None);
        };
        let done: UploadedRow = self.meta_row(meta::UPLOADED).await?.unwrap_or(UploadedRow {
            v: One,
            groups: BTreeMap::new(),
            trust: String::new(),
        });
        let mut upto = Uploaded {
            groups: done.groups.clone(),
            trust: done.trust.clone(),
        };
        let mut items = Vec::new();
        let mut seal = |kind: &str, item: String, plain: Vec<u8>| -> Done<()> {
            let key =
                content::item_key(&newest, username, kind, &item, version).ok_or(Fail::Invalid)?;
            let mut nonce = [0u8; 12];
            self.host().random(&mut nonce);
            let sealed = content::seal_item(&key, &plain, nonce).ok_or(Fail::Invalid)?;
            items.push(ItemUpload {
                kind: kind.to_owned(),
                item,
                version,
                data: codec::b64u(&sealed),
            });
            Ok(())
        };
        for run in self.kept_runs(sealing).await? {
            let at = upto.groups.get(&run.group).copied().unwrap_or(Upto {
                sent: -1,
                ended: -1,
            });
            let (from, to) = (run.from as i64, run.to as i64);
            let ends = at.ended < at.sent
                && from <= at.sent
                && at.sent <= to
                && run
                    .epochs
                    .get((at.sent - from) as usize)
                    .is_some_and(|e| e.end.is_some());
            if to <= at.sent && !ends {
                continue;
            }
            seal(
                "epochs",
                item_name(&run.group, run.from),
                serde_json::to_vec(&run).map_err(|_| Fail::Invalid)?,
            )?;
            let ended = run.epochs.iter().rposition(|e| e.end.is_some());
            upto.groups.insert(
                run.group.clone(),
                Upto {
                    sent: at.sent.max(to),
                    ended: at.ended.max(ended.map_or(-1, |i| from + i as i64)),
                },
            );
        }
        let trust = self.trust().await?;
        let text = serde_json::to_vec(&trust).map_err(|_| Fail::Invalid)?;
        let hash = codec::b64u(&Sha256::digest(&text)[..16]);
        if hash != done.trust {
            let plain = serde_json::to_vec(&serde_json::json!({ "v": 1, "trust": trust }))
                .map_err(|_| Fail::Invalid)?;
            seal("trust", TRUST_ITEM.to_owned(), plain)?;
            upto.trust = hash;
        }
        Ok(Some((items, upto)))
    }

    pub async fn backup_done(&self, upto: &Uploaded) -> Done<()> {
        self.opened_or_closed()?;
        let row = UploadedRow {
            v: One,
            groups: upto.groups.clone(),
            trust: upto.trust.clone(),
        };
        self.put_meta_row(meta::UPLOADED, Some(&row)).await
    }

    /// Opens backup items with the items key of their version and keeps the epochs and trust
    /// they carry.
    pub async fn restore_items(&self, username: &str, items: &[ItemUpload]) -> Done<Restored> {
        let (row, sealing) = self.ready().await?;
        let Some((_, keys)) = self.items_keys(&row, sealing).await? else {
            return Ok(Restored {
                epochs: 0,
                failed: items.len(),
            });
        };
        let mut out = Restored::default();
        for it in items {
            let key = keys.iter().find(|(v, _)| *v == it.version);
            let kind = matches!(it.kind.as_str(), "trust" | "epochs").then_some(it.kind.as_str());
            let opened = match (key, kind, codec::unb64u(&it.data)) {
                (Some((_, k)), Some(kind), Some(data)) => {
                    content::item_key(k, username, kind, &it.item, it.version)
                        .and_then(|key| content::open_item(&key, &data))
                }
                _ => None,
            };
            let Some(plain) = opened.map(Zeroizing::new) else {
                out.failed += 1;
                continue;
            };
            if it.kind == "epochs" {
                let run = serde_json::from_slice::<serde_json::Value>(&plain)
                    .ok()
                    .as_ref()
                    .and_then(EpochsItem::read)
                    .filter(|r| item_name(&r.group, r.from) == it.item);
                match run {
                    Some(run) => out.epochs += self.keep_runs(sealing, &[run]).await?,
                    None => out.failed += 1,
                }
                continue;
            }
            #[derive(Deserialize)]
            struct TrustItem {
                trust: Vec<serde_json::Value>,
            }
            match serde_json::from_slice::<TrustItem>(&plain) {
                Ok(t) if t.trust.len() <= KEYS_TRUST_MAX => {
                    self.merge_trust(&trust::records(&t.trust)).await?;
                }
                _ => out.failed += 1,
            }
        }
        Ok(out)
    }

    /// The plaintext of a keys file: every epoch this device kept, its trust store and, with
    /// `identity`, the account's key. Window keys of disappearing messages never go in.
    pub async fn keys_payload(&self, identity: bool) -> Done<Zeroizing<Vec<u8>>> {
        let (row, sealing) = self.ready().await?;
        let held = match identity {
            true => Some(
                self.held_raw_identity(&row, sealing)
                    .await?
                    .ok_or(Fail::NoIdentity)?,
            ),
            false => None,
        };
        let mut file = serde_json::json!({
            "v": 1,
            "username": row.username,
            "epochs": self.kept_runs(sealing).await?,
            "trust": self.trust().await?,
        });
        if let Some((seq, sk)) = held {
            file["identity_sk"] = codec::b64u(&sk[..]).into();
            file["identity_seq"] = seq.into();
        }
        Ok(Zeroizing::new(
            serde_json::to_vec(&file).map_err(|_| Fail::Invalid)?,
        ))
    }

    /// Merges an opened keys file into this device: the epochs it lacks, the trust records,
    /// and the account's key only when it is the account's current one and no older than this
    /// device has seen.
    pub async fn take_keys(
        &self,
        plain: &[u8],
        identity_pub: Option<&str>,
        identity_seq: u32,
    ) -> Done<Result<KeysImported, KeysRefused>> {
        let (row, sealing) = self.ready().await?;
        let Ok(p) = serde_json::from_slice::<KeysFile>(plain) else {
            return Ok(Err(KeysRefused::Damaged));
        };
        if p.v != 1 || p.epochs.len() > KEYS_RUNS_MAX || p.trust.len() > KEYS_TRUST_MAX {
            return Ok(Err(KeysRefused::Damaged));
        }
        if p.username != row.username {
            return Ok(Err(KeysRefused::OtherAccount));
        }
        let runs: Vec<EpochsItem> = p.epochs.iter().filter_map(EpochsItem::read).collect();
        let epochs = self.keep_runs(sealing, &runs).await?;
        let records = trust::records(&p.trust);
        self.merge_trust(&records).await?;
        let sk = p
            .identity_sk
            .as_deref()
            .and_then(codec::unb64u)
            .and_then(|s| seed_of(&s));
        let (Some(sk), Some(seq)) = (sk, p.identity_seq) else {
            return Ok(Ok(KeysImported {
                epochs,
                trust: records.len(),
                identity: KeysIdentity::None,
            }));
        };
        let public = codec::b64u(SignatureKeys::from_seed(&sk).public());
        let held = self.identity().await?;
        let marks: Marks = self.marks().await?.unwrap_or_default();
        let current = Some(public.as_str()) == identity_pub
            && seq == identity_seq
            && seq >= marks.identity_seq
            && held.is_none_or(|h| h.public != public);
        if current {
            self.install_identity(&row, sealing, &public, seq, &sk)
                .await?;
        }
        Ok(Ok(KeysImported {
            epochs,
            trust: records.len(),
            identity: match current {
                true => KeysIdentity::Imported,
                false => KeysIdentity::Kept,
            },
        }))
    }

    /// The epochs of `gid` this device can make call keys for, with their device leaves.
    pub async fn call_state(&self, gid: &str) -> Done<Option<CallEpochs>> {
        self.ready().await?;
        let Ok(members) = self.members(gid).await else {
            return Ok(None);
        };
        let g: [u8; 16] = codec::unhex(gid)
            .and_then(|b| b.try_into().ok())
            .ok_or(Fail::Protocol(crate::Error::NoGroup))?;
        let Some((epoch, leaf)) = self.with_mls(|m| m.epoch(&g).map(|e| (e, m.own_leaf(&g))))?
        else {
            return Ok(None);
        };
        let names: BTreeMap<String, String> = members
            .iter()
            .map(|m| (m.device_id.clone(), m.username.clone()))
            .collect();
        let map = self.leaf_map(gid).await?;
        let at = |e: u64| -> Vec<CallLeaf> {
            match e == epoch {
                true => members
                    .iter()
                    .filter(|m| m.kind == crate::codec::Kind::Device)
                    .map(|m| CallLeaf {
                        leaf: m.index,
                        username: m.username.clone(),
                    })
                    .collect(),
                false => map
                    .iter()
                    .filter(|l| l.from <= e && l.to.is_none_or(|to| to >= e))
                    .filter_map(|l| {
                        Some(CallLeaf {
                            leaf: l.leaf,
                            username: names.get(&l.device)?.clone(),
                        })
                    })
                    .collect(),
            }
        };
        let held = self.call_roots(gid);
        let epochs = std::iter::once(epoch)
            .chain(held.keys().copied())
            .map(|e| (e, at(e)))
            .collect();
        Ok(Some(CallEpochs {
            epoch,
            leaf,
            epochs,
        }))
    }

    /// The raw frame keys of call `call_id` in `scope`; `None` where this device holds no root
    /// for the epoch or the mode is out of range.
    pub async fn call_keys(
        &self,
        gid: &str,
        scope: &str,
        call_id: &[u8],
        asks: &[CallKeyAsk],
    ) -> Done<Vec<Option<Zeroizing<[u8; 16]>>>> {
        self.ready().await?;
        let g: [u8; 16] = codec::unhex(gid)
            .and_then(|b| b.try_into().ok())
            .ok_or(Fail::Protocol(crate::Error::NoGroup))?;
        let cur = self.with_mls(|m| m.exports(&g))??;
        let past = self.call_roots(gid);
        let mut out = Vec::new();
        for a in asks {
            let root: Option<Zeroizing<Vec<u8>>> = match a.epoch == cur.epoch {
                true => Some(Zeroizing::new(cur.call.to_vec())),
                false => past.get(&a.epoch).cloned(),
            };
            let (Some(root), Ok(mode)) = (root, u32::try_from(a.mode_seq)) else {
                out.push(None);
                continue;
            };
            if a.mode_seq >= MODE_SEQ_LIMIT {
                out.push(None);
                continue;
            }
            let secret = call_secret(&root, scope, call_id, mode)?;
            out.push(Some(frame_key(&secret, a.leaf, a.source, &a.instance)?));
        }
        Ok(out)
    }
}
