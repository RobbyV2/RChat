//! A plain forward is a fresh signed root. Its share names immutable snapshots,
//! never the source messages. No snapshot has its own mailbox or envelope.
mod source;
pub(crate) use source::selection;

use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_fed::pb::{self, LetterCore, LetterKind, Snapshot, SnapshotCore};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::{
    content_id,
    mixed::{self, MixedFile, Plain},
    sealed::invalid,
};
use crate::db::Db;

pub(crate) const MAX_ITEMS: usize = 200;
pub(crate) const MAX_BUNDLE: usize = 2 * 1024 * 1024;

/// A read-only snapshot, attributed to the original author by the forwarder.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct ForwardSnapshot {
    /// Content id of the snapshot.
    pub id: String,
    /// Original content id. This does not grant access to the source.
    pub source: String,
    /// Original author as the forwarder saw it.
    pub author: String,
    /// Hosted account or peer identity that signed this copy.
    pub forwarder: String,
    /// Time of the selected message in Unix seconds.
    pub ts: i64,
    /// Copied subject.
    pub subject: String,
    /// Copied body.
    pub body: String,
    /// Zero-based position of the first file on the enclosing forward.
    pub file_start: i64,
    /// Signed file descriptions in download order.
    pub files: Vec<MixedFile>,
}

pub(crate) fn snapshot_id(core: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"rchat-letter-snap1\0");
    hash.update(core);
    B64.encode(hash.finalize())
}

fn source_author(address: &str) -> sqlx::Result<()> {
    if let Some(ik) = address.strip_prefix("p2p:") {
        if crate::identity::p2p_key(ik).is_none() {
            return Err(invalid());
        }
    } else {
        mixed::account(address)?;
    }
    Ok(())
}

pub(super) fn check_root(c: &LetterCore) -> sqlx::Result<()> {
    if c.kind() != LetterKind::Forward
        || !c.parent.is_empty()
        || !c.cid.is_empty()
        || !c.files.is_empty()
        || !c.sealed.is_empty()
        || !c.kc.is_empty()
        || !(1..=MAX_ITEMS).contains(&c.share.len())
        || c.share.iter().any(|id| id.len() != 43)
        || c.share.iter().collect::<BTreeSet<_>>().len() != c.share.len()
        || c.to.iter().chain(&c.cc).any(|e| match &e.who {
            Some(pb::letter_entry::Who::Acct(a)) => a == &c.author || mixed::account(a).is_err(),
            Some(pb::letter_entry::Who::P2p(p)) => {
                p.blind.len() != 22
                    || !p
                        .blind
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            }
            None => true,
        })
    {
        return Err(invalid());
    }
    source_author(&c.author)?;
    Ok(())
}

// Keep the authenticated bytes intact for subsequent deliveries. Decode the
// public file list once so that sender and recipient policy see the same files.
#[derive(Default)]
pub(crate) struct Snapshots {
    wire: Vec<Snapshot>,
    decoded: Vec<SnapshotCore>,
}

/// Caller verifies the original delivery's badge (live, or at the time of
/// authorship for an ancestor). Every snapshot must use that same device.
pub(crate) fn device_snapshots(root: &Plain, encoded: &[String]) -> sqlx::Result<Snapshots> {
    if encoded.len() != root.core.share.len() || encoded.len() > MAX_ITEMS {
        return Err(invalid());
    }
    let wire = encoded
        .iter()
        .map(|s| {
            if s.len() > 200_000 {
                return Err(invalid());
            }
            decode(B64.decode(s).map_err(|_| invalid())?)
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    device_signed(root, wire)
}

pub(crate) fn device_signed(root: &Plain, wire: Vec<Snapshot>) -> sqlx::Result<Snapshots> {
    let ik = root.core.author.strip_prefix("p2p:").ok_or_else(invalid)?;
    if root.wire.binding.is_empty() {
        return Err(invalid());
    }
    let checked = Snapshots::checked(&root.core, wire)?;
    let key = crate::api::letters::mixed_auth::device_key(ik, &root.wire).map_err(|_| invalid())?;
    for snapshot in &checked.wire {
        let bytes = [b"rchat-letter-p2p-sig1\0".as_slice(), &snapshot.core].concat();
        if !rchat_p2p_proto::keys::verify_hybrid_sig(&key, &bytes, &snapshot.seal) {
            return Err(invalid());
        }
    }
    Ok(checked)
}

impl Snapshots {
    pub(crate) fn encoded(&self) -> Vec<String> {
        self.wire
            .iter()
            .map(|s| B64.encode(s.encode_to_vec()))
            .collect()
    }
    pub(crate) fn checked(root: &LetterCore, wire: Vec<Snapshot>) -> sqlx::Result<Self> {
        check_root(root)?;
        if wire.len() != root.share.len()
            || wire.iter().map(Message::encoded_len).sum::<usize>() + root.encoded_len()
                > MAX_BUNDLE
        {
            return Err(invalid());
        }
        let mut sources = BTreeSet::new();
        let mut decoded = Vec::with_capacity(wire.len());
        let mut files = Vec::new();
        for (id, snap) in root.share.iter().zip(&wire) {
            if id != &snap.id
                || snapshot_id(&snap.core) != *id
                || snap.seal.is_empty()
                || snap.seal.len() > 8192
            {
                return Err(invalid());
            }
            let c = pb::decode::<SnapshotCore>(&snap.core, 128 * 1024).map_err(|_| invalid())?;
            if c.v != 1
                || c.removed
                || !c.sealed.is_empty()
                || c.forwarder != root.author
                || c.ts <= 0
                || c.source.len() != 43
                || !B64.decode(&c.source).is_ok_and(|v| v.len() == 32)
                || !sources.insert(c.source.clone())
                || c.subject.chars().count() > 200
                || c.body.chars().count() > 20_000
                || c.subject.contains(['\0', '\n', '\r'])
                || c.body.contains('\0')
                || files.len() + c.files.len() > 10
            {
                return Err(invalid());
            }
            source_author(&c.author)?;
            files.extend_from_slice(&c.files);
            decoded.push(c);
        }
        if !mixed::valid_files(&files) {
            return Err(invalid());
        }
        Ok(Self { wire, decoded })
    }

    pub(super) fn has_files(&self) -> bool {
        self.decoded.iter().any(|s| !s.files.is_empty())
    }

    pub(crate) fn files(&self) -> Vec<pb::LetterFile> {
        self.decoded
            .iter()
            .flat_map(|s| s.files.iter().cloned())
            .collect()
    }

    fn view(self, include_files: bool) -> Vec<ForwardSnapshot> {
        let mut file_start = 0;
        self.wire
            .into_iter()
            .zip(self.decoded)
            .map(|(s, c)| {
                let first = file_start;
                let files = if include_files {
                    file_start += c.files.len() as i64;
                    c.files
                        .into_iter()
                        .map(|f| MixedFile {
                            name: f.name,
                            size: f.size,
                            root: B64.encode(f.sha256),
                        })
                        .collect()
                } else {
                    Vec::new()
                };
                ForwardSnapshot {
                    id: s.id,
                    source: c.source,
                    author: c.author,
                    forwarder: c.forwarder,
                    ts: c.ts,
                    subject: c.subject,
                    body: c.body,
                    file_start: first,
                    files,
                }
            })
            .collect()
    }
}

/// The same local and remote storage path. Remote objects never carry local
/// upload tokens. The sender separately binds newly hosted files in this tx.
pub(super) async fn store(tx: &mut AnyConnection, msg: &Plain) -> sqlx::Result<()> {
    if msg.snapshots.wire.is_empty()
        || !msg
            .snapshots
            .wire
            .iter()
            .map(|s| &s.id)
            .eq(msg.core.share.iter())
    {
        return Err(invalid());
    }
    sqlx::query("UPDATE letter_objects SET kind='fwd' WHERE id=$1")
        .bind(&msg.wire.id)
        .execute(&mut *tx)
        .await?;
    for (ord, snap) in msg.snapshots.wire.iter().enumerate() {
        sqlx::query("INSERT INTO letter_forward_snapshots(id,ord,snapshot) VALUES($1,$2,$3)")
            .bind(&msg.wire.id)
            .bind(ord as i64)
            .bind(snap.encode_to_vec())
            .execute(&mut *tx)
            .await?;
    }
    for (ord, file) in msg
        .snapshots
        .decoded
        .iter()
        .flat_map(|s| &s.files)
        .enumerate()
    {
        sqlx::query(
            "INSERT INTO letter_files(id,ord,sha256,name,mime,size) VALUES($1,$2,$3,$4,$5,$6)",
        )
        .bind(&msg.wire.id)
        .bind(ord as i64)
        .bind(hex::encode(&file.sha256))
        .bind(&file.name)
        .bind(&file.mime)
        .bind(file.size as i64)
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

fn decode(bytes: Vec<u8>) -> sqlx::Result<Snapshot> {
    pb::decode(&bytes, 150_000).map_err(|_| invalid())
}

pub(crate) async fn stored(tx: &mut AnyConnection, root: &Plain) -> sqlx::Result<Snapshots> {
    let snapshots = sqlx::query_scalar::<_, Vec<u8>>(
        "SELECT snapshot FROM letter_forward_snapshots WHERE id=$1 ORDER BY ord",
    )
    .bind(&root.wire.id)
    .fetch_all(tx)
    .await?
    .into_iter()
    .map(decode)
    .collect::<sqlx::Result<_>>()?;
    Snapshots::checked(&root.core, snapshots)
}

pub(super) async fn for_delivery(
    tx: &mut AnyConnection,
    msg: &Plain,
    path: &[Plain],
) -> sqlx::Result<Vec<Snapshot>> {
    let root = path.first().unwrap_or(msg);
    if root.core.kind() != LetterKind::Forward {
        return Ok(vec![]);
    }
    if !root.snapshots.wire.is_empty() {
        return Ok(root.snapshots.wire.clone());
    }
    Ok(stored(tx, root).await?.wire)
}

/// Read snapshots only through the accepted root in this registration's box.
/// An accepted reply can grant a chain holding of that root, never its source.
pub(super) async fn visible(
    db: &Db,
    username: &str,
    cid: &str,
) -> sqlx::Result<BTreeMap<String, Vec<ForwardSnapshot>>> {
    let rows = sqlx::query(
        "SELECT CASE WHEN s.ord=0 THEN o.core END AS root,s.snapshot,b.files
         FROM letter_box b JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         JOIN letter_mixed_holders h ON h.username=b.username AND h.cid=b.cid
         JOIN users u ON u.username=h.username AND u.uid=h.uid
         JOIN letter_forward_snapshots s ON s.id=o.id
         WHERE b.username=$1 AND b.cid=$2 AND b.id=$2 AND b.hidden=0 AND b.mod_removed=0
           AND b.request=0 AND o.kind='fwd' AND o.verified=1 AND o.salt IS NOT NULL
           AND NOT EXISTS(SELECT 1 FROM letter_sealed z WHERE z.id=o.id)
         ORDER BY s.ord",
    )
    .bind(username)
    .bind(cid)
    .fetch_all(db)
    .await?;
    let Some(first) = rows.first() else {
        return Ok(BTreeMap::new());
    };
    let bytes: Vec<u8> = first.try_get("root")?;
    let include_files = first.try_get::<i64, _>("files")? != 0;
    if content_id(&bytes) != cid {
        return Err(invalid());
    }
    let root = pb::decode::<LetterCore>(&bytes, 128 * 1024).map_err(|_| invalid())?;
    let wire = rows
        .into_iter()
        .map(|row| decode(row.try_get("snapshot")?))
        .collect::<sqlx::Result<_>>()?;
    let snapshots = Snapshots::checked(&root, wire)?.view(include_files);
    Ok(BTreeMap::from([(cid.to_owned(), snapshots)]))
}
