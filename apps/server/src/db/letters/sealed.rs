//! Store immutable binary cores, never the subject, file names or text. A wrap
//! belongs to one registration's box row. Earlier objects have no direct wrap.

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use prost::Message;
use rchat_crypto::{Suite, random};
use rchat_fed::pb::{
    self, KeyWrap, LetterCore, LetterFile, LetterKind, LetterObject, Snapshot, SnapshotCore, Via,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Row, any::AnyRow};
use std::collections::{BTreeMap, BTreeSet};
use utoipa::ToSchema;

use super::{
    CreatedLetter, LocalDelivery, RemoteBundle, RemoteDelivery, accept_in, content_id, insert_box,
    insert_recipients, rejoin_in,
};

pub(crate) const MAX_FILE_BYTES: usize = 1_100_000;
pub(crate) const MAX_CORE: usize = 128 * 1024;

/// The encrypted message and material available to this recipient for opening it.
#[derive(Clone, Debug, Serialize, ToSchema)]
pub struct SealedCopy {
    /// Exact LetterCore protobuf encoded as base64url.
    pub core: String,
    /// This account's base64url key wrap, absent for an earlier message on a shared path.
    pub wrap: Option<String>,
    /// Encrypted snapshot protobuf encoded as base64url when the message is a forward.
    pub snapshot: Option<String>,
}

pub(super) fn copy(row: &AnyRow) -> sqlx::Result<Option<SealedCopy>> {
    let Some(core) = row.try_get::<Option<Vec<u8>>, _>("sealed_core")? else {
        return Ok(None);
    };
    Ok(Some(SealedCopy {
        core: B64.encode(core),
        wrap: row
            .try_get::<Option<Vec<u8>>, _>("wrapped")?
            .map(|b| B64.encode(b)),
        snapshot: row
            .try_get::<Option<Vec<u8>>, _>("snapshot")?
            .map(|b| B64.encode(b)),
    }))
}

pub(crate) fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("invalid Letter core".into())
}

pub(crate) fn parts(address: &str) -> sqlx::Result<(&str, &str)> {
    let (name, host) = address.split_once('@').ok_or_else(invalid)?;
    if name.is_empty()
        || name.len() > 100
        || host.is_empty()
        || host.len() > 260
        || host.contains('@')
        || address != address.to_ascii_lowercase()
        || address.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(invalid());
    }
    Ok((name, host))
}

fn addresses(entries: &[pb::LetterEntry]) -> sqlx::Result<Vec<String>> {
    entries
        .iter()
        .map(|entry| {
            let Some(pb::letter_entry::Who::Acct(user)) = &entry.who else {
                return Err(invalid());
            };
            parts(user)?;
            Ok(user.clone())
        })
        .collect()
}

fn protected(bytes: &[u8]) -> bool {
    matches!(
        bytes.len().checked_sub(28),
        Some(256 | 1024 | 4096 | 16384 | 65536)
    )
}

pub(crate) struct Object {
    pub object: LetterObject,
    pub core: LetterCore,
    pub cid: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub snapshot: Option<Snapshot>,
    snapshot_files: Vec<LetterFile>,
}

impl Object {
    /// Storage and download positions put the forwarder's own files first.
    pub(crate) fn files(&self) -> impl Iterator<Item = &LetterFile> {
        self.core.files.iter().chain(&self.snapshot_files)
    }

    pub(crate) fn has_files(&self) -> bool {
        !self.core.files.is_empty() || !self.snapshot_files.is_empty()
    }

    pub fn parse(object: LetterObject, snapshot: Option<Snapshot>) -> sqlx::Result<Self> {
        let core = pb::decode::<LetterCore>(&object.core, MAX_CORE).map_err(|_| invalid())?;
        let root = core.parent.is_empty();
        let kind = core.kind();
        parts(&core.author)?;
        if core.v != 1
            || !matches!(kind, LetterKind::Message | LetterKind::Forward)
            || core.uid.is_empty()
            || core.uid.len() > 128
            || core.ts <= 0
            || !core.subject.is_empty()
            || !core.body.is_empty()
            || core.kc.len() != 32
            || !protected(&core.sealed)
            || object.id != content_id(&object.core)
            || root != core.cid.is_empty()
            || core.salt.len() != if root { 16 } else { 0 }
            || core.parent_proof.len() != if root { 0 } else { 32 }
            || core.share.len() > 199
            || core.share.iter().any(|id| id.len() != 43)
            || core.to.len() + core.cc.len() > 50
            || core.share.iter().collect::<BTreeSet<_>>().len() != core.share.len()
        {
            return Err(invalid());
        }
        let mut snapshot_files = Vec::new();
        if kind == LetterKind::Forward {
            let snap = snapshot.as_ref().ok_or_else(invalid)?;
            let s = pb::decode::<SnapshotCore>(&snap.core, MAX_CORE).map_err(|_| invalid())?;
            let id = B64.encode(Sha256::digest(
                [b"rchat-letter-snap1\0".as_slice(), &snap.core].concat(),
            ));
            parts(&s.author)?;
            if !root
                || s.v != 1
                || s.ts <= 0
                || core.share.len() != 1
                || core.share[0] != id
                || snap.id != id
                || s.source.len() != 43
                || s.forwarder != core.author
                || s.removed
                || !s.subject.is_empty()
                || !s.body.is_empty()
                || !protected(&s.sealed)
            {
                return Err(invalid());
            }
            snapshot_files = s.files;
        } else if snapshot.is_some()
            || (root && !core.share.is_empty())
            || (!root
                && (core.share.last() != Some(&core.parent)
                    || core.share.first() != Some(&core.cid)))
        {
            return Err(invalid());
        }
        let to = addresses(&core.to)?;
        let cc = addresses(&core.cc)?;
        if to.iter().chain(&cc).any(|addr| addr == &core.author)
            || to.iter().chain(&cc).collect::<BTreeSet<_>>().len() != to.len() + cc.len()
        {
            return Err(invalid());
        }
        let cid = if root {
            object.id.clone()
        } else {
            core.cid.clone()
        };
        let parsed = Self {
            object,
            core,
            cid,
            to,
            cc,
            snapshot,
            snapshot_files,
        };
        if parsed.files().count() > 10
            || parsed.files().any(|f| {
                !f.name.is_empty()
                    || !f.mime.is_empty()
                    || f.sha256.len() != 32
                    || f.size < 65560
                    || f.size > MAX_FILE_BYTES as u64
                    || (f.size - 8) % 65552 != 0
            })
            || parsed.files().map(|f| f.size).sum::<u64>() > MAX_FILE_BYTES as u64
        {
            return Err(invalid());
        }
        Ok(parsed)
    }

    pub fn via(&self, address: &str) -> Via {
        if self.to.iter().any(|a| a == address) {
            Via::To
        } else if self.cc.iter().any(|a| a == address) {
            Via::Cc
        } else {
            Via::Bcc
        }
    }

    pub fn path(&self) -> &[String] {
        if self.core.kind() == LetterKind::Message {
            &self.core.share
        } else {
            &[]
        }
    }

    pub fn check_parent(&self, path: &[LetterObject]) -> sqlx::Result<()> {
        if !self.path().iter().eq(path.iter().map(|p| &p.id)) {
            return Err(invalid());
        }
        if let Some(parent) = path.last() {
            let digest = Sha256::digest(
                [
                    b"rchat-letter-pp2\0".as_slice(),
                    &parent.core,
                    &[0],
                    self.core.author.as_bytes(),
                    &[0],
                    self.core.uid.as_bytes(),
                ]
                .concat(),
            );
            if self.core.parent_proof != digest[..] {
                return Err(invalid());
            }
        }
        Ok(())
    }

    /// Load only this sender's own held path, in its original order.
    async fn held(
        &self,
        tx: &mut AnyConnection,
        sender: &str,
    ) -> sqlx::Result<(Vec<LetterObject>, Vec<Snapshot>)> {
        let mut snapshots = Vec::new();
        if let Some(snapshot) = &self.snapshot {
            let s = SnapshotCore::decode(snapshot.core.as_slice()).map_err(|_| invalid())?;
            let held = sqlx::query(
                "SELECT b.files,o.core FROM letter_box b
                 JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
                 JOIN letter_sealed s ON s.id=b.id
                 WHERE b.username=$1 AND b.id=$2 AND o.author=$3 AND o.ts=$4
                 AND b.hidden=0 AND b.request=0 AND b.mod_removed=0",
            )
            .bind(sender)
            .bind(s.source)
            .bind(s.author)
            .bind(s.ts)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(invalid)?;
            if !self.snapshot_files.is_empty() {
                let raw: Vec<u8> = held.try_get("core")?;
                let source = pb::decode::<LetterCore>(&raw, MAX_CORE).map_err(|_| invalid())?;
                if held.try_get::<i64, _>("files")? == 0
                    || self.snapshot_files.len() != source.files.len()
                {
                    return Err(invalid());
                }
            }
            snapshots.push(snapshot.clone());
        }
        let mut path = Vec::new();
        for (i, id) in self.path().iter().enumerate() {
            let r=sqlx::query("SELECT o.core,o.seal,o.parent,s.snapshot FROM letter_box b JOIN letter_objects o ON o.id=b.id AND b.cid=o.cid
                JOIN letter_sealed s ON s.id=b.id WHERE b.username=$1 AND b.cid=$2 AND b.id=$3
                AND b.hidden=0 AND b.request=0 AND b.mod_removed=0")
                .bind(sender).bind(&self.cid).bind(id).fetch_optional(&mut *tx).await?.ok_or_else(invalid)?;
            if r.try_get::<Option<String>, _>("parent")?.as_ref()
                != i.checked_sub(1).map(|j| &self.path()[j])
            {
                return Err(invalid());
            }
            if let Some(raw) = r.try_get::<Option<Vec<u8>>, _>("snapshot")? {
                snapshots.push(Snapshot::decode(raw.as_slice()).map_err(|_| invalid())?);
            }
            path.push(LetterObject {
                id: id.clone(),
                core: r.try_get("core")?,
                seal: r.try_get("seal")?,
                ..Default::default()
            });
        }
        self.check_parent(&path)?;
        Ok((path, snapshots))
    }

    pub async fn store(
        &self,
        tx: &mut AnyConnection,
        local: Option<&str>,
        now: i64,
        files: &[Vec<u8>],
    ) -> sqlx::Result<()> {
        let id = &self.object.id;
        let c = &self.core;
        let inserted=sqlx::query("INSERT INTO letter_objects(id,cid,parent,author,uid,local_author,kind,core,seal,subject,body,size,ts,received_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'',NULL,$10,$11,$12) ON CONFLICT(id) DO NOTHING")
            .bind(id).bind(&self.cid).bind((!c.parent.is_empty()).then_some(&c.parent)).bind(&c.author).bind(&c.uid)
            .bind(local).bind(if self.snapshot.is_some() {"fwd"}else{"msg"}).bind(&self.object.core).bind(&self.object.seal)
            .bind(self.object.core.len() as i64).bind(c.ts).bind(now).execute(&mut *tx).await?.rows_affected();
        if inserted == 0 {
            if local.is_some() {
                return Err(invalid());
            }
            return Ok(());
        }
        sqlx::query("INSERT INTO letter_sealed(id,snapshot) VALUES($1,$2)")
            .bind(id)
            .bind(self.snapshot.as_ref().map(Message::encode_to_vec))
            .execute(&mut *tx)
            .await?;
        insert_recipients(tx, id, "to", &self.to).await?;
        insert_recipients(tx, id, "cc", &self.cc).await?;
        for (ord, shared) in self.path().iter().enumerate() {
            sqlx::query("INSERT INTO letter_share(id,shared,ord) VALUES($1,$2,$3)")
                .bind(id)
                .bind(shared)
                .bind(ord as i64)
                .execute(&mut *tx)
                .await?;
        }
        for (ord, f) in self.files().enumerate() {
            sqlx::query(
                "INSERT INTO letter_files(id,ord,sha256,name,mime,size) VALUES($1,$2,$3,'','',$4)",
            )
            .bind(id)
            .bind(ord as i64)
            .bind(hex::encode(&f.sha256))
            .bind(f.size as i64)
            .execute(&mut *tx)
            .await?;
            if let Some(data) = files.get(ord) {
                sqlx::query("INSERT INTO letter_sealed_files(id,ord,data) VALUES($1,$2,$3)")
                    .bind(id)
                    .bind(ord as i64)
                    .bind(data)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn deliver(
        &self,
        tx: &mut AnyConnection,
        name: &str,
        reason: &str,
        wrap: &KeyWrap,
        now: i64,
        screen: bool,
    ) -> sqlx::Result<()> {
        let id = &self.object.id;
        let cid = &self.cid;
        insert_box(tx, name, cid, id, reason, &self.core.author, now, screen).await?;
        // Out-of-order delivery can bring a shared ancestor before its direct
        // copy. Restore the direct reason (especially Bcc) without counting it
        // twice, reopening a hidden message, or overriding an existing envelope.
        if reason != "author" {
            sqlx::query(
                "UPDATE letter_box SET reasons=$4,by_id=NULL
                WHERE username=$1 AND cid=$2 AND id=$3 AND reasons='chain'
                AND hidden=0 AND mod_removed=0 AND request=0
                AND EXISTS(SELECT 1 FROM letter_threads WHERE username=$1 AND cid=$2
                    AND left_at IS NULL AND folder<>'requests')",
            )
            .bind(name)
            .bind(cid)
            .bind(id)
            .bind(reason)
            .execute(&mut *tx)
            .await?;
        }
        sqlx::query("INSERT INTO letter_wraps(username,cid,id,uid,wrapped)
            SELECT b.username,b.cid,b.id,u.uid,$4 FROM letter_box b JOIN users u ON u.username=b.username
            WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.reasons=$5
            AND b.hidden=0 AND b.mod_removed=0 ON CONFLICT DO NOTHING")
            .bind(name).bind(cid).bind(id).bind(wrap.encode_to_vec()).bind(reason).execute(&mut *tx).await?;
        if !self.path().is_empty() {
            copy_ancestors(tx, name, cid, Some(id)).await?;
        }
        Ok(())
    }
}

/// Supplying the shared path must not create extra notifications. Requests
/// receive the direct object only until explicitly accepted.
pub(super) async fn copy_path(tx: &mut AnyConnection, name: &str, cid: &str) -> sqlx::Result<()> {
    copy_ancestors(tx, name, cid, None).await
}

async fn copy_ancestors(
    tx: &mut AnyConnection,
    name: &str,
    cid: &str,
    direct: Option<&str>,
) -> sqlx::Result<()> {
    let added = sqlx::query(
        "INSERT INTO letter_box(username,cid,id,reasons,from_addr,at,is_read,by_id)
        SELECT b.username,b.cid,o.id,'chain',o.author,o.ts,1,MIN(b.id)
        FROM letter_box b JOIN letter_share s ON s.id=b.id
        JOIN letter_sealed d ON d.id=b.id
        JOIN letter_wraps w ON w.username=b.username AND w.cid=b.cid AND w.id=b.id
        JOIN users u ON u.username=b.username AND u.uid=w.uid
        JOIN letter_objects o ON o.id=s.shared AND o.cid=b.cid
        JOIN letter_sealed z ON z.id=o.id
        WHERE b.username=$1 AND b.cid=$2 AND b.request=0 AND b.hidden=0 AND b.mod_removed=0
        AND b.reasons IN ('to','cc','bcc') AND (b.id=$3 OR $3 IS NULL)
        GROUP BY b.username,b.cid,o.id,o.author,o.ts
        ON CONFLICT(username,cid,id) DO NOTHING",
    )
    .bind(name)
    .bind(cid)
    .bind(direct)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if added != 0 {
        sqlx::query("UPDATE letter_threads SET count=count+$3 WHERE username=$1 AND cid=$2")
            .bind(name)
            .bind(cid)
            .bind(added as i64)
            .execute(&mut *tx)
            .await?;
    }
    Ok(())
}

pub(crate) fn valid_wrap(w: &KeyWrap, id: &str, public: &str) -> bool {
    w.object == id
        && w.key == public
        && w.wrap.first() == Some(&Suite::H1.id())
        && w.wrap.len() == 1 + Suite::H1.info().ciphertext_len + 32 + 16
}

/// Recheck the active key in the delivery transaction, so a rotation or
/// registration change between lookup and send holds the whole submission.
pub(crate) async fn local_key(tx: &mut AnyConnection, name: &str) -> sqlx::Result<String> {
    sqlx::query_scalar(
        "SELECT k.public FROM letter_keys k JOIN users u ON k.uid=u.uid AND k.username=u.username
        JOIN e2ee_accounts a ON a.username=u.username AND a.identity_pub=k.aek
        JOIN e2ee_backups b ON b.username=u.username AND b.phrase_pub<>''
        WHERE k.username=$1 AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
        ORDER BY k.created DESC LIMIT 1",
    )
    .bind(name)
    .fetch_optional(tx)
    .await?
    .ok_or_else(invalid)
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn send(
    tx: &mut AnyConnection,
    sender: &str,
    host: &str,
    msg: &Object,
    wraps: &BTreeMap<String, KeyWrap>,
    bcc: &[String],
    files: &[Vec<u8>],
    now: i64,
) -> sqlx::Result<CreatedLetter> {
    let id = &msg.object.id;
    let cid = &msg.cid;
    let remote_hosts = wraps
        .keys()
        .filter_map(|a| a.split_once('@').map(|(_, h)| h))
        .filter(|&h| h != host);
    if !crate::api::access_profiles::letters_allowed(tx, sender, remote_hosts, msg.has_files())
        .await?
    {
        return Err(sqlx::Error::Protocol("letters_off".into()));
    }
    if !msg.path().is_empty() {
        // Acceptance restores the sender's missing ancestors. It rolls back
        // together with the reply if any path, key or recipient check fails.
        accept_in(tx, sender, cid).await?;
        rejoin_in(tx, sender, cid).await?;
    }
    let (path, snapshots) = msg.held(tx, sender).await?;
    msg.store(tx, Some(sender), now, files).await?;
    for address in bcc {
        sqlx::query("INSERT INTO letter_bcc(id,address) VALUES($1,$2) ON CONFLICT DO NOTHING")
            .bind(id)
            .bind(address)
            .execute(&mut *tx)
            .await?;
    }
    let mut local = Vec::new();
    let mut remote = BTreeMap::<&str, Vec<String>>::new();
    for (address, wrap) in wraps {
        let (name, peer) = parts(address)?;
        let own = address == &msg.core.author;
        let via = msg.via(address);
        if peer != host {
            remote.entry(peer).or_default().push(address.clone());
            continue;
        }
        if !own {
            let allowed =
                crate::api::access_profiles::letters_allowed(tx, name, [], msg.has_files()).await?;
            let blocked = sqlx::query(
                "SELECT 1 FROM blocks WHERE (blocker=$1 AND blocked=$2) OR (blocked=$1 AND blocker=$2)",
            )
            .bind(name)
            .bind(sender)
            .fetch_optional(&mut *tx)
            .await?;
            if !allowed || blocked.is_some() {
                return Err(sqlx::Error::Protocol("letters_blocked".into()));
            }
            if !path.is_empty() && sqlx::query(
                "SELECT 1 FROM letter_name_holds h JOIN users u ON u.username=h.username
                 JOIN letter_share s ON s.id=$2 JOIN letter_objects o ON o.id=s.shared AND o.ts<u.created_at
                 WHERE h.username=$1 AND (o.author=$3 OR EXISTS(
                     SELECT 1 FROM letter_rcpts r WHERE r.id=o.id AND r.address=$3)) LIMIT 1",
            )
            .bind(name)
            .bind(id)
            .bind(address)
            .fetch_optional(&mut *tx)
            .await?
            .is_some() {
                return Err(sqlx::Error::Protocol("new_recipient_account".into()));
            }
        }
        let public = local_key(tx, name).await?;
        if !valid_wrap(wrap, id, &public) {
            return Err(invalid());
        }
        let screen=sqlx::query_scalar::<_,i64>("SELECT CASE WHEN EXISTS (SELECT 1 FROM privacy WHERE username=$1 AND letters='known')
            AND NOT EXISTS (SELECT 1 FROM friends WHERE username=$1 AND friend=$2)
            AND NOT EXISTS (SELECT 1 FROM letter_known WHERE username=$1 AND address=$2) THEN 1 ELSE 0 END")
            .bind(name).bind(sender).fetch_one(&mut *tx).await?!=0;
        let reason = if own {
            "author"
        } else {
            match via {
                Via::To => "to",
                Via::Cc => "cc",
                _ => "bcc",
            }
        };
        msg.deliver(tx, name, reason, wrap, now, screen).await?;
        if !own {
            local.push(LocalDelivery {
                to: name.into(),
                status: "delivered".into(),
            });
        }
    }
    let mut queued = Vec::new();
    for (peer, recipients) in remote {
        super::remember_host(tx, sender, peer, now).await?;
        let mut request = pb::DeliverRequest {
            objects: vec![msg.object.clone()],
            snapshots: snapshots.clone(),
            bundle: random::array::<16>().map_err(|_| invalid())?.to_vec(),
            ..Default::default()
        };
        request.objects.extend_from_slice(&path);
        for address in &recipients {
            request.rcpt.push(pb::Delivery {
                to: parts(address)?.0.to_owned(),
                via: msg.via(address) as i32,
                object: id.clone(),
                wraps: vec![wraps[address].clone()],
            });
        }
        if request.encoded_len() > 2 * 1024 * 1024 {
            return Err(invalid());
        }
        let bundle = RemoteBundle {
            version: 2,
            host: peer.into(),
            sender: sender.into(),
            recipient: recipients[0].clone(),
            recipients: recipients.clone(),
            id: id.clone(),
            cid: cid.clone(),
            core: request.encode_to_vec(),
            to: msg.to.clone(),
            cc: msg.cc.clone(),
            bcc: recipients.iter().any(|a| msg.via(a) == Via::Bcc),
        };
        sqlx::query("INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at)
                     VALUES($1,'bundle',$2,$3,$4,$5,$6,$7,$7,$8)")
            .bind(sender).bind(peer).bind(cid).bind(id).bind(serde_json::to_string(&recipients).map_err(|_|invalid())?)
            .bind(serde_json::to_vec(&bundle).map_err(|_|invalid())?).bind(now).bind(now+7*86400).execute(&mut *tx).await?;
        queued.push(RemoteDelivery {
            host: peer.into(),
            state: "queued".into(),
        });
    }
    Ok(CreatedLetter {
        cid: cid.clone(),
        id: id.clone(),
        local,
        remote: queued,
    })
}

#[cfg(test)]
mod tests;
