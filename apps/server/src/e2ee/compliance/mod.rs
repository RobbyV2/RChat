//! The compliance member: a device of the instance that joins the encrypted groups created
//! while the `e2ee_compliance` switch was on, opens what is sent in them, and files it in the
//! archive. Its keys and MLS state live in files next to each other, never in the database. It
//! never sends content; its only commits are a weekly self-update in each group.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use rchat_e2ee::client::{Device as MlsDevice, Exports, Gid, Incoming};
use rchat_e2ee::codec::{Identity, Kind, cert_bytes, hex};
use rchat_e2ee::envelope::{Row, SIG_LEN, content_key, open, scope_secret};
use rchat_e2ee::ephemeral::{step, timer_key};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Row as _;
use zeroize::Zeroizing;

use crate::api::e2ee::groups::{CommitReq, accept_commit, note_problem};
use crate::api::e2ee::{E2eeDevice, E2eeOn};
use crate::e2ee::frank::{FrankTarget, SealedRow, sealed_row};
use crate::e2ee::keypackages::{self, Owner};
use crate::state::AppState;

pub mod archive;
pub mod keys;

pub use archive::Archive;
use keys::Keys;

/// Seconds between passes over the log, the Welcomes and new content.
pub const TICK_SECS: u64 = 2;
/// Seconds between the device's self-updates in a group, before the random part.
const ROTATE_SECS: i64 = 6 * 86_400;
/// The random part added to each self-update time.
const ROTATE_JITTER_SECS: u64 = 86_400;
/// Seconds before a failed self-update is tried again.
const RETRY_SECS: i64 = 300;
/// Seconds content waits for the group's handshakes before it is passed over unread.
const WAIT_SECS: i64 = 600;
/// Seconds between KeyPackage stock checks.
const STOCK_SECS: i64 = 600;
/// Days after which the last-resort KeyPackage is replaced.
const LAST_RESORT_DAYS: i64 = 14;
/// The most timer windows a key is stepped through.
const WINDOWS_MAX: u32 = 1 << 20;
/// Rows one pass reads from each source.
const BATCH: i64 = 200;
const DAY: i64 = 86_400;

/// Where the service keeps its keys and files its archive: `E2EE_COMPLIANCE_KEY_FILE` and
/// `E2EE_COMPLIANCE_DIR`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Paths {
    pub key_file: PathBuf,
    pub dir: PathBuf,
}

impl Paths {
    /// Both settings, or neither; one alone is an error.
    pub fn load(key_file: Option<String>, dir: Option<String>) -> anyhow::Result<Option<Paths>> {
        let set = |v: Option<String>| v.map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        match (set(key_file), set(dir)) {
            (Some(key_file), Some(dir)) => Ok(Some(Paths {
                key_file: PathBuf::from(key_file),
                dir: PathBuf::from(dir),
            })),
            (None, None) => Ok(None),
            (Some(_), None) => anyhow::bail!("E2EE_COMPLIANCE_KEY_FILE needs E2EE_COMPLIANCE_DIR"),
            (None, Some(_)) => anyhow::bail!("E2EE_COMPLIANCE_DIR needs E2EE_COMPLIANCE_KEY_FILE"),
        }
    }

    /// The service's MLS state, next to the key file.
    fn state_file(&self) -> PathBuf {
        let mut name = self.key_file.file_name().unwrap_or_default().to_os_string();
        name.push(".state");
        self.key_file.with_file_name(name)
    }
}

/// The secrets of one epoch the device was in.
#[derive(Clone)]
struct Epoch {
    content: Zeroizing<[u8; 32]>,
    ephemeral: Zeroizing<[u8; 32]>,
    /// When the epoch started, in server seconds.
    at: i64,
}

impl Epoch {
    fn of(exports: &Exports, at: i64) -> Epoch {
        Epoch {
            content: Zeroizing::new(exports.content),
            ephemeral: Zeroizing::new(exports.ephemeral),
            at,
        }
    }
}

/// A group the device is in.
struct Held {
    gid: Gid,
    /// The last handshake of the group the device has read.
    after: i64,
    /// The epoch it joined at: content from before is not for it.
    joined: i64,
    /// When it next updates its own keys.
    update_at: i64,
    epochs: BTreeMap<i64, Epoch>,
}

#[derive(Serialize, Deserialize)]
struct SavedEpoch {
    epoch: i64,
    content: String,
    ephemeral: String,
    at: i64,
}

#[derive(Serialize, Deserialize)]
struct SavedGroup {
    blob: String,
    after: i64,
    joined: i64,
    update_at: i64,
    epochs: Vec<SavedEpoch>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    v: u8,
    device_id: String,
    packages: String,
    groups: Vec<SavedGroup>,
    handshakes_after: i64,
    bodies_after: i64,
    annotations_after: i64,
}

/// What the service does with a row of content.
enum Verdict {
    File(i64, Value),
    Skip,
    Wait,
}

/// The running service.
pub struct Service {
    paths: Paths,
    keys: Keys,
    device_id: String,
    mls: MlsDevice,
    groups: BTreeMap<String, Held>,
    handshakes_after: i64,
    bodies_after: i64,
    annotations_after: i64,
    archive: Arc<Archive>,
    stock_at: i64,
    /// What the state file holds, to skip writing it again unchanged.
    saved: Option<Marker>,
}

/// The parts of the state a pass may change.
type Marker = (i64, i64, i64, Vec<(i64, i64, usize, Option<u64>)>);

fn b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

fn unb64(text: &str) -> anyhow::Result<Vec<u8>> {
    Ok(URL_SAFE_NO_PAD.decode(text)?)
}

fn key32(text: &str) -> anyhow::Result<Zeroizing<[u8; 32]>> {
    let raw = Zeroizing::new(unb64(text)?);
    Ok(Zeroizing::new(<[u8; 32]>::try_from(raw.as_slice())?))
}

fn next_rotation(now: i64) -> i64 {
    let mut bytes = [0u8; 8];
    rand::rng().fill_bytes(&mut bytes);
    now + ROTATE_SECS + (u64::from_be_bytes(bytes) % ROTATE_JITTER_SECS) as i64
}

impl Service {
    /// Starts the service: reads or makes its keys, reads its MLS state, registers its device,
    /// publishes the instance compliance key and stocks KeyPackages.
    pub async fn start(state: &AppState, paths: Paths) -> anyhow::Result<Service> {
        let keys = Keys::load_or_create(&paths.key_file)?;
        std::fs::create_dir_all(&paths.dir)
            .map_err(|e| anyhow::anyhow!("E2EE_COMPLIANCE_DIR: {}: {e}", paths.dir.display()))?;
        let signature_pub = rchat_e2ee::profile::SignatureKeys::from_seed(&keys.device_secret())
            .public()
            .to_vec();
        let device_id = hex(&Sha256::digest(&signature_pub)[..16]);
        let identity = Identity {
            kind: Kind::Compliance,
            username: "-".to_string(),
            device_id: device_id.clone(),
        };
        let mls = MlsDevice::new(identity, Some(keys.device_secret()))
            .map_err(|e| anyhow::anyhow!("the compliance device could not start: {e}"))?;
        let mut service = Service {
            archive: Arc::new(Archive::new(paths.dir.clone())),
            paths,
            keys,
            device_id,
            mls,
            groups: BTreeMap::new(),
            handshakes_after: 0,
            bodies_after: 0,
            annotations_after: 0,
            stock_at: 0,
            saved: None,
        };
        service.restore()?;
        service.register(state).await?;
        service.stock(state).await?;
        Ok(service)
    }

    /// The archive the export reads.
    pub fn archive(&self) -> Arc<Archive> {
        self.archive.clone()
    }

    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Runs a pass every `TICK_SECS`.
    pub async fn run(mut self, state: AppState) {
        let mut interval = tokio::time::interval(Duration::from_secs(TICK_SECS));
        loop {
            interval.tick().await;
            if let Err(e) = self.tick(&state).await {
                tracing::warn!("the compliance service pass failed: {e:#}");
            }
        }
    }

    fn restore(&mut self) -> anyhow::Result<()> {
        let path = self.paths.state_file();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => anyhow::bail!("{}: {e}", path.display()),
        };
        let saved: Saved = serde_json::from_slice(&bytes)
            .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        if saved.v != 1 || saved.device_id != self.device_id {
            tracing::warn!(
                "the compliance state in {} belongs to other keys and is set aside",
                path.display()
            );
            return Ok(());
        }
        let bad = |e: rchat_e2ee::Error| anyhow::anyhow!("{}: {e}", path.display());
        self.mls
            .import_packages(&unb64(&saved.packages)?)
            .map_err(bad)?;
        for g in saved.groups {
            let gid = self.mls.import_group(&unb64(&g.blob)?).map_err(bad)?;
            let mut epochs = BTreeMap::new();
            for e in g.epochs {
                epochs.insert(
                    e.epoch,
                    Epoch {
                        content: key32(&e.content)?,
                        ephemeral: key32(&e.ephemeral)?,
                        at: e.at,
                    },
                );
            }
            self.groups.insert(
                hex(&gid),
                Held {
                    gid,
                    after: g.after,
                    joined: g.joined,
                    update_at: g.update_at,
                    epochs,
                },
            );
        }
        self.handshakes_after = saved.handshakes_after;
        self.bodies_after = saved.bodies_after;
        self.annotations_after = saved.annotations_after;
        Ok(())
    }

    fn marker(&self) -> Marker {
        (
            self.handshakes_after,
            self.bodies_after,
            self.annotations_after,
            self.groups
                .values()
                .map(|h| (h.after, h.update_at, h.epochs.len(), self.mls.epoch(&h.gid)))
                .collect(),
        )
    }

    /// Writes the MLS state to a new file and puts it in place of the last one.
    fn save(&mut self) -> anyhow::Result<()> {
        let mut groups = Vec::new();
        for held in self.groups.values() {
            groups.push(SavedGroup {
                blob: b64(&self.mls.export_group(&held.gid)?),
                after: held.after,
                joined: held.joined,
                update_at: held.update_at,
                epochs: held
                    .epochs
                    .iter()
                    .map(|(epoch, e)| SavedEpoch {
                        epoch: *epoch,
                        content: b64(e.content.as_ref()),
                        ephemeral: b64(e.ephemeral.as_ref()),
                        at: e.at,
                    })
                    .collect(),
            });
        }
        let text = Zeroizing::new(serde_json::to_vec(&Saved {
            v: 1,
            device_id: self.device_id.clone(),
            packages: b64(&self.mls.export_packages()),
            groups,
            handshakes_after: self.handshakes_after,
            bodies_after: self.bodies_after,
            annotations_after: self.annotations_after,
        })?);
        let path = self.paths.state_file();
        let mut tmp = path.clone().into_os_string();
        tmp.push(".new");
        let tmp = PathBuf::from(tmp);
        let _ = std::fs::remove_file(&tmp);
        let mut file = keys::private_file(&tmp)?;
        std::io::Write::write_all(&mut file, &text)?;
        file.sync_all()?;
        std::fs::rename(&tmp, &path)?;
        self.saved = Some(self.marker());
        Ok(())
    }

    /// Registers the device under the instance compliance key, replaces any other compliance
    /// device, and publishes the key.
    async fn register(&self, state: &AppState) -> anyhow::Result<()> {
        let now = state.clock.unix();
        let signature_pub = self.mls.signature_pub();
        let cert = cert_bytes(
            Kind::Compliance,
            "-",
            &self.device_id,
            &signature_pub,
            &signature_pub,
            now as u64,
            1,
        )?;
        let cert = json!({"issued_at": now, "identity_seq": 1, "sig": b64(&self.keys.sign(&cert))});
        let mut tx = state.db.begin().await?;
        sqlx::query("INSERT INTO e2ee_devices(id, username, kind, signature_pub, history_pub, cert, label, state, created_at, approved_at, last_seen_at) VALUES($1, '-', 'compliance', $2, $2, $3, 'Compliance', 'active', $4, $4, $4) ON CONFLICT(id) DO UPDATE SET cert = excluded.cert, state = 'active', revoked_reason = NULL, revoked_at = NULL, last_seen_at = excluded.last_seen_at")
            .bind(&self.device_id)
            .bind(b64(&signature_pub))
            .bind(cert.to_string())
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE e2ee_devices SET state = 'revoked', revoked_reason = 'replaced', revoked_at = $2 WHERE kind = 'compliance' AND id <> $1 AND state <> 'revoked'")
            .bind(&self.device_id)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO settings(key, value) VALUES($1, $2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
            .bind(super::COMPLIANCE_KEY)
            .bind(b64(&self.keys.instance_public()))
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Brings the KeyPackage stock back up when fewer than half are usable, and replaces the
    /// last-resort one when it is two weeks old. The state is saved before the server holds
    /// them, so no Welcome names a key the device lost.
    async fn stock(&mut self, state: &AppState) -> anyhow::Result<()> {
        let now = state.clock.unix();
        let limits = &state.limits;
        let usable = keypackages::usable(&state.db, limits, &self.device_id, now).await?;
        let full = i64::from(limits.e2ee_keypackages_per_device);
        let last: Option<i64> = sqlx::query_scalar(
            "SELECT created_at FROM e2ee_keypackages WHERE device_id = $1 AND last_resort = 1",
        )
        .bind(&self.device_id)
        .fetch_optional(&state.db)
        .await?;
        let single = match usable < full / 2 {
            true => usize::try_from(full - usable).unwrap_or(0),
            false => 0,
        };
        let resort = last.is_none_or(|at| at < now - LAST_RESORT_DAYS * DAY);
        self.stock_at = now + STOCK_SECS;
        if single == 0 && !resort {
            return Ok(());
        }
        let days = limits.e2ee_keypackage_days;
        let mut made = Vec::new();
        for (n, last_resort) in [(single, false), (usize::from(resort), true)] {
            if n > 0 {
                for kp in self.mls.key_packages(n, last_resort, now as u64, days)? {
                    made.push((b64(&kp), last_resort));
                }
            }
        }
        self.save()?;
        let signature_pub = self.mls.signature_pub();
        let owner = Owner {
            kind: Kind::Compliance,
            username: "-",
            device_id: &self.device_id,
            signature_pub: &signature_pub,
        };
        let checked = made
            .iter()
            .map(|(kp, last_resort)| {
                keypackages::check(kp, &owner, *last_resort, now, "keypackages")
                    .map_err(|e| anyhow::anyhow!("{}", e.error()))
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let mut conn = state.db.acquire().await?;
        keypackages::store(&mut conn, &self.device_id, checked, now).await?;
        Ok(())
    }

    /// One pass: Welcomes, then the logs, then new content and annotations, then self-updates
    /// that are due and the KeyPackage stock.
    pub async fn tick(&mut self, state: &AppState) -> anyhow::Result<()> {
        self.welcomes(state).await?;
        self.handshakes(state).await?;
        self.contents(state, Source::Bodies).await?;
        self.contents(state, Source::Annotations).await?;
        self.rotate(state).await?;
        self.forget_old(state);
        if self.stock_at <= state.clock.unix() {
            self.stock(state).await?;
        }
        match self.saved.as_ref() == Some(&self.marker()) {
            true => Ok(()),
            false => self.save(),
        }
    }

    async fn welcomes(&mut self, state: &AppState) -> anyhow::Result<()> {
        let db = &state.db;
        let now = state.clock.unix();
        let rows = sqlx::query("SELECT id, group_id, epoch, data FROM e2ee_welcomes WHERE device_id = $1 ORDER BY id LIMIT $2")
            .bind(&self.device_id)
            .bind(BATCH)
            .fetch_all(db)
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let mut done = Vec::new();
        for r in &rows {
            let (id, group, epoch, data): (i64, String, i64, Vec<u8>) =
                (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, r.try_get(3)?);
            done.push(id);
            let Some(tree) = crate::e2ee::trees::tree_at(db, &group, epoch, now)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e.error()))?
            else {
                tracing::warn!("a compliance Welcome came without a tree it could use");
                continue;
            };
            let joined = match self.mls.join_welcome(&data, &tree) {
                Ok(joined) => joined,
                Err(e) => {
                    tracing::warn!("the compliance device could not join a group: {e}");
                    continue;
                }
            };
            let ext = &joined.ext;
            if !ext.compliance
                || ext.compliance_key != self.keys.instance_public()
                || hex(&joined.gid) != group
            {
                tracing::warn!("a group declared another compliance key; not archived");
                self.mls.forget(&joined.gid);
                continue;
            }
            let after: i64 = sqlx::query_scalar(
                "SELECT COALESCE(MAX(id), 0) FROM e2ee_handshakes WHERE group_id = $1 AND epoch < $2",
            )
            .bind(&group)
            .bind(epoch)
            .fetch_one(db)
            .await?;
            let mut epochs = BTreeMap::new();
            epochs.insert(epoch, Epoch::of(&joined.exports, now));
            self.groups.insert(
                group.clone(),
                Held {
                    gid: joined.gid,
                    after,
                    joined: epoch,
                    update_at: next_rotation(now),
                    epochs,
                },
            );
            self.catch_up(state, &group).await?;
        }
        self.save()?;
        for id in done {
            sqlx::query("DELETE FROM e2ee_welcomes WHERE id = $1 AND device_id = $2")
                .bind(id)
                .bind(&self.device_id)
                .execute(db)
                .await?;
        }
        Ok(())
    }

    /// Reads the log of one group from its own cursor up to the shared one.
    async fn catch_up(&mut self, state: &AppState, group: &str) -> anyhow::Result<()> {
        loop {
            let Some(after) = self.groups.get(group).map(|h| h.after) else {
                return Ok(());
            };
            let rows = sqlx::query("SELECT id, epoch, kind, sender, data, created_at FROM e2ee_handshakes WHERE group_id = $1 AND id > $2 AND id <= $3 ORDER BY id LIMIT $4")
                .bind(group)
                .bind(after)
                .bind(self.handshakes_after)
                .bind(BATCH)
                .fetch_all(&state.db)
                .await?;
            if rows.is_empty() {
                return Ok(());
            }
            for r in &rows {
                self.read(state, group, Logged::of(r)?).await?;
            }
        }
    }

    async fn handshakes(&mut self, state: &AppState) -> anyhow::Result<()> {
        loop {
            let last: Option<i64> = sqlx::query_scalar("SELECT MAX(id) FROM e2ee_handshakes")
                .fetch_one(&state.db)
                .await?;
            let rows = sqlx::query("SELECT h.id, h.epoch, h.kind, h.sender, h.data, h.created_at, h.group_id FROM e2ee_handshakes h JOIN e2ee_groups g ON g.id = h.group_id WHERE g.compliance = 1 AND h.id > $1 ORDER BY h.id LIMIT $2")
                .bind(self.handshakes_after)
                .bind(BATCH)
                .fetch_all(&state.db)
                .await?;
            for r in &rows {
                let group: String = r.try_get(6)?;
                let logged = Logged::of(r)?;
                let id = logged.id;
                if self.groups.get(&group).is_some_and(|h| h.after < id) {
                    self.read(state, &group, logged).await?;
                }
                self.handshakes_after = id;
            }
            if (rows.len() as i64) < BATCH {
                self.handshakes_after = self.handshakes_after.max(last.unwrap_or(0));
                return Ok(());
            }
        }
    }

    /// Reads one logged handshake of a group the device is in. A group whose log can't be
    /// read any more is dropped and noted as a problem.
    async fn read(&mut self, state: &AppState, group: &str, h: Logged) -> anyhow::Result<()> {
        let Some(held) = self.groups.get_mut(group) else {
            return Ok(());
        };
        held.after = h.id;
        let gid = held.gid;
        let at_epoch = self.mls.epoch(&gid).and_then(|e| i64::try_from(e).ok());
        let own = h.kind == "commit" && h.sender == self.device_id;
        let merged = match (own, at_epoch == Some(h.epoch)) {
            (true, true) => Some(self.mls.confirm(&gid)),
            (true, false) => None,
            (false, _) if at_epoch.is_some_and(|e| h.epoch < e) => None,
            (false, _) => match self.mls.stage(&gid, &h.data) {
                Ok(Incoming::Proposal { .. }) => None,
                Ok(Incoming::Commit(_)) => Some(self.mls.merge(&gid)),
                Err(e) => Some(Err(e)),
            },
        };
        match merged {
            None => {}
            Some(Ok(exports)) => {
                if let (Some(held), Ok(epoch)) =
                    (self.groups.get_mut(group), i64::try_from(exports.epoch))
                {
                    held.epochs.insert(epoch, Epoch::of(&exports, h.created_at));
                }
            }
            Some(Err(rchat_e2ee::Error::Removed)) => {
                self.groups.remove(group);
            }
            Some(Err(e)) => {
                tracing::warn!("the compliance device lost a group's log: {e}");
                self.mls.discard(&gid);
                self.mls.forget(&gid);
                self.groups.remove(group);
                note_problem(&state.db, group, "decrypt", state.clock.unix()).await?;
            }
        }
        Ok(())
    }

    async fn contents(&mut self, state: &AppState, source: Source) -> anyhow::Result<()> {
        let db = &state.db;
        let now = state.clock.unix();
        let after = match source {
            Source::Bodies => self.bodies_after,
            Source::Annotations => self.annotations_after,
        };
        let sql = match source {
            Source::Bodies => {
                "SELECT b.message_id, b.group_id, b.epoch, m.created_at FROM e2ee_bodies b JOIN messages m ON m.id = b.message_id JOIN e2ee_groups g ON g.id = b.group_id WHERE g.compliance = 1 AND b.message_id > $1 ORDER BY b.message_id LIMIT $2"
            }
            Source::Annotations => {
                "SELECT a.id, a.group_id, a.epoch, a.created_at FROM e2ee_annotations a JOIN e2ee_groups g ON g.id = a.group_id WHERE g.compliance = 1 AND a.id > $1 ORDER BY a.id LIMIT $2"
            }
        };
        let rows = sqlx::query(sql)
            .bind(after)
            .bind(BATCH)
            .fetch_all(db)
            .await?;
        let mut lines = Vec::new();
        let mut cursor = after;
        for r in &rows {
            let (id, group, epoch, at): (i64, String, i64, i64) =
                (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?, r.try_get(3)?);
            let target = match source {
                Source::Bodies => FrankTarget::Message(id),
                Source::Annotations => FrankTarget::Annotation(id),
            };
            match self.verdict(state, &group, epoch, at, target).await? {
                Verdict::File(at, line) => lines.push((at, line)),
                Verdict::Skip => {}
                Verdict::Wait if now - at < WAIT_SECS => break,
                Verdict::Wait => {}
            }
            cursor = id;
        }
        self.archive.append(&lines)?;
        match source {
            Source::Bodies => self.bodies_after = cursor,
            Source::Annotations => self.annotations_after = cursor,
        }
        Ok(())
    }

    async fn verdict(
        &self,
        state: &AppState,
        group: &str,
        epoch: i64,
        at: i64,
        target: FrankTarget,
    ) -> anyhow::Result<Verdict> {
        let Some(held) = self.groups.get(group) else {
            let invited: Option<i64> = sqlx::query_scalar("SELECT 1 FROM e2ee_welcomes WHERE group_id = $1 AND device_id = $2 UNION SELECT 1 FROM e2ee_pending WHERE group_id = $1 AND device_id = $2 AND op = 'add'")
                .bind(group)
                .bind(&self.device_id)
                .fetch_optional(&state.db)
                .await?;
            return Ok(match invited {
                Some(_) => Verdict::Wait,
                None => Verdict::Skip,
            });
        };
        if epoch < held.joined {
            return Ok(Verdict::Skip);
        }
        let Some(keys) = held.epochs.get(&epoch) else {
            return Ok(match self.mls.epoch(&held.gid) {
                Some(current) if epoch > current as i64 => Verdict::Wait,
                _ => Verdict::Skip,
            });
        };
        let Some(row) = sealed_row(&state.db, target)
            .await
            .map_err(|e| anyhow::anyhow!("{}", e.error()))?
        else {
            return Ok(Verdict::Skip);
        };
        let Some(inner) = opened(&row, keys) else {
            note_problem(&state.db, group, "decrypt", state.clock.unix()).await?;
            return Ok(Verdict::Skip);
        };
        let server: Option<String> = match row.channel {
            Some(channel) => {
                sqlx::query_scalar("SELECT server FROM channels WHERE id = $1")
                    .bind(channel)
                    .fetch_optional(&state.db)
                    .await?
            }
            None => None,
        };
        let kind = match row.row {
            Row::Message => "msg",
            Row::Edit => "edit",
            Row::React => "react",
            Row::Vote => "vote",
            Row::PollClose => "poll_close",
        };
        let mut line = json!({
            "at": at,
            "message_id": row.message,
            "author": row.author,
            "device": row.device,
            "kind": kind,
            "inner": inner,
        });
        for (name, value) in [
            ("server", server.map(Value::from)),
            ("channel", row.channel.map(Value::from)),
            ("dm", row.dm.map(Value::from)),
        ] {
            if let (Some(value), Value::Object(fields)) = (value, &mut line) {
                fields.insert(name.to_string(), value);
            }
        }
        Ok(Verdict::File(at, line))
    }

    async fn rotate(&mut self, state: &AppState) -> anyhow::Result<()> {
        let now = state.clock.unix();
        let due: Vec<String> = self
            .groups
            .iter()
            .filter(|(_, h)| h.update_at <= now)
            .map(|(g, _)| g.clone())
            .collect();
        for group in due {
            self.rotate_one(state, &group, now).await?;
        }
        Ok(())
    }

    /// Commits a self-update in `group` once the device has read its whole log.
    async fn rotate_one(&mut self, state: &AppState, group: &str, now: i64) -> anyhow::Result<()> {
        let Some(held) = self.groups.get_mut(group) else {
            return Ok(());
        };
        let gid = held.gid;
        let row = crate::e2ee::store::group_row(&state.db, group).await?;
        let mine = self.mls.epoch(&gid).and_then(|e| i64::try_from(e).ok());
        let Some(row) = row.filter(|r| r.state == "live" && Some(r.epoch) == mine) else {
            held.update_at = now + RETRY_SECS;
            return Ok(());
        };
        let Ok(on) = E2eeOn::of(&state.db).await else {
            held.update_at = now + RETRY_SECS;
            return Ok(());
        };
        let made = self.mls.self_update(&gid, &[])?;
        self.save()?;
        let req = CommitReq {
            epoch: row.epoch,
            after: self.groups.get(group).map_or(0, |h| h.after),
            refs: Vec::new(),
            commit: b64(&made.commit),
            group_info: b64(&made.group_info),
            welcome: None,
        };
        let device = E2eeDevice::compliance(on, self.device_id.clone());
        let accepted = Box::pin(accept_commit(state, group, &device, req, now)).await;
        let Some(held) = self.groups.get_mut(group) else {
            return Ok(());
        };
        match accepted {
            Ok(accepted) => {
                let exports = self.mls.confirm(&gid)?;
                held.after = accepted.id;
                held.epochs.insert(accepted.epoch, Epoch::of(&exports, now));
                held.update_at = next_rotation(now);
            }
            Err(_) => {
                self.mls.discard(&gid);
                held.update_at = now + RETRY_SECS;
            }
        }
        self.save()
    }

    /// Drops the secrets of epochs that ended more than the kept log's days ago.
    fn forget_old(&mut self, state: &AppState) {
        let keep = i64::from(state.limits.e2ee_key_retention_days) * DAY;
        let cutoff = state.clock.unix() - keep;
        for held in self.groups.values_mut() {
            let ended: Vec<i64> = held
                .epochs
                .iter()
                .zip(held.epochs.iter().skip(1))
                .filter(|(_, (_, next))| next.at < cutoff)
                .map(|((epoch, _), _)| *epoch)
                .collect();
            for epoch in ended {
                held.epochs.remove(&epoch);
            }
        }
    }
}

/// Where content comes from.
#[derive(Clone, Copy)]
enum Source {
    Bodies,
    Annotations,
}

/// A logged handshake.
struct Logged {
    id: i64,
    epoch: i64,
    kind: String,
    sender: String,
    data: Vec<u8>,
    created_at: i64,
}

impl Logged {
    fn of(r: &sqlx::any::AnyRow) -> sqlx::Result<Logged> {
        Ok(Logged {
            id: r.try_get(0)?,
            epoch: r.try_get(1)?,
            kind: r.try_get(2)?,
            sender: r.try_get(3)?,
            data: r.try_get(4)?,
            created_at: r.try_get(5)?,
        })
    }
}

/// The inner payload of `row`, opened with the secrets of its epoch.
fn opened(row: &SealedRow, keys: &Epoch) -> Option<Value> {
    let env = &row.env;
    let root = match env.timer {
        0 => keys.content.clone(),
        _ if env.window > WINDOWS_MAX => return None,
        timer => {
            let mut k = Zeroizing::new(timer_key(&keys.ephemeral, timer).ok()?);
            for _ in 0..env.window {
                k = Zeroizing::new(step(&k).ok()?);
            }
            k
        }
    };
    let secret = Zeroizing::new(scope_secret(&root, &row.scope).ok()?);
    let key = Zeroizing::new(content_key(&secret, env.sender_leaf).ok()?);
    let (inner, _sig) = open(&key, &env.nonce, &row.aad, &env.ciphertext, SIG_LEN).ok()?;
    serde_json::from_slice(&inner).ok()
}
