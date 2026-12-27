//! Plain protobuf Letters. The signed core is immutable, while the sender's
//! private envelope, recipient boxes and instance jobs are separate records.
use std::collections::{BTreeMap, BTreeSet};
pub(crate) mod history;
use history::Prefix;

use prost::Message;
use rchat_fed::pb::{self, LetterCore, LetterKind, LetterObject, Via, letter_entry::Who};
use sha2::{Digest, Sha256};
use sqlx::{AnyConnection, Row};

use super::{
    CreatedLetter, LocalDelivery, RemoteBundle, RemoteDelivery, content_id, insert_box,
    sealed::{invalid, parts},
};

const MAX_PATH: usize = 500;
const MAX_BUNDLE: usize = 2 * 1024 * 1024;

pub(crate) fn account(address: &str) -> sqlx::Result<(&str, &str)> {
    let (name, host) = parts(address)?;
    if !name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    {
        return Err(invalid());
    }
    Ok((name, host))
}

pub(crate) fn valid_files(files: &[pb::LetterFile]) -> bool {
    files.len() <= 10
        && files.iter().all(|f| {
            f.size <= 25 * 1024 * 1024
                && f.sha256.len() == 32
                && crate::api::media::clean_filename(&f.name) == f.name
                && crate::api::media::clean_mime(&f.mime) == f.mime
        })
        && files.iter().map(|f| f.size).sum::<u64>() <= 25 * 1024 * 1024
}

fn valid_blind(value: &str) -> bool {
    value.len() == 22
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn addresses(entries: &[pb::LetterEntry]) -> sqlx::Result<Vec<String>> {
    entries
        .iter()
        .map(|e| match &e.who {
            Some(Who::Acct(a)) => {
                account(a)?;
                Ok(a.clone())
            }
            Some(Who::P2p(p)) if valid_blind(&p.blind) => Ok(format!("p2p~{}", p.blind)),
            _ => Err(invalid()),
        })
        .collect()
}

pub(crate) fn proof(parent: &[u8], author: &str, uid: &str) -> Vec<u8> {
    Sha256::digest(
        [
            b"rchat-letter-pp2\0".as_slice(),
            parent,
            &[0],
            author.as_bytes(),
            &[0],
            uid.as_bytes(),
        ]
        .concat(),
    )
    .to_vec()
}

pub(crate) struct Plain {
    pub wire: LetterObject,
    pub core: LetterCore,
    pub cid: String,
    pub to: Vec<String>,
    pub cc: Vec<String>,
    pub snapshots: super::forward::Snapshots,
}

impl Plain {
    pub(crate) fn ancestors(&self) -> &[String] {
        if self.core.kind() == LetterKind::Forward {
            &[]
        } else {
            &self.core.share
        }
    }

    pub fn has_files(&self) -> bool {
        !self.core.files.is_empty() || self.snapshots.has_files()
    }

    pub fn parse(wire: LetterObject) -> sqlx::Result<Self> {
        let core = pb::decode::<LetterCore>(&wire.core, 128 * 1024).map_err(|_| invalid())?;
        let root = core.parent.is_empty();
        let forward = core.kind() == LetterKind::Forward;
        if forward {
            super::forward::check_root(&core)?;
        }
        if core.v != 1
            || (!forward && core.kind() != LetterKind::Message)
            || !core.kc.is_empty()
            || !core.sealed.is_empty()
            || !valid_files(&core.files)
            || core.ts <= 0
            || (!forward && core.body.trim().is_empty() && core.files.is_empty())
            || core.body.chars().count() > 20_000
            || core.subject.contains(['\r', '\n', '\0'])
            || core.body.contains('\0')
            || core.subject.chars().count() > 200
            || core.to.len() + core.cc.len() > 50
            || root != core.cid.is_empty()
            || (!forward && root != core.share.is_empty())
            || core.salt.len() != if root { 16 } else { 0 }
            || core.parent_proof.len() != if root { 0 } else { 32 }
            || core.share.len() >= MAX_PATH
            || core.share.iter().any(|id| {
                id.len() != 43
                    || id == &wire.id
                    || !id
                        .bytes()
                        .all(|ch| ch.is_ascii_alphanumeric() || b"-_".contains(&ch))
            })
            || core.share.iter().collect::<BTreeSet<_>>().len() != core.share.len()
            || (!root
                && (core.share.last() != Some(&core.parent)
                    || core.share.first() != Some(&core.cid)))
            || wire.id != content_id(&wire.core)
            || wire.seal.is_empty()
            || wire.encoded_len() > 150_000
        {
            return Err(invalid());
        }
        if let Some(ik) = core.author.strip_prefix("p2p:") {
            if crate::identity::p2p_key(ik).is_none()
                || !core.uid.is_empty()
                || wire.binding.is_empty()
                || wire.certs.is_empty()
            {
                return Err(invalid());
            }
        } else {
            account(&core.author)?;
            if core.uid.is_empty()
                || core.uid.len() > 128
                || !wire.certs.is_empty()
                || !wire.binding.is_empty()
            {
                return Err(invalid());
            }
        }
        let to = addresses(&core.to)?;
        let cc = addresses(&core.cc)?;
        if to.iter().chain(&cc).any(|a| a == &core.author)
            || to.iter().chain(&cc).collect::<BTreeSet<_>>().len() != to.len() + cc.len()
        {
            return Err(invalid());
        }
        let cid = if root {
            wire.id.clone()
        } else {
            core.cid.clone()
        };
        Ok(Self {
            wire,
            core,
            cid,
            to,
            cc,
            snapshots: Default::default(),
        })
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

    pub fn check_path(&self, path: &[Plain]) -> sqlx::Result<()> {
        if !self.ancestors().iter().eq(path.iter().map(|m| &m.wire.id))
            || path.iter().any(|m| m.cid != self.cid)
        {
            return Err(invalid());
        }
        if let Some(parent) = path.last()
            && (self.core.parent != parent.wire.id
                || self.core.parent_proof
                    != proof(&parent.wire.core, &self.core.author, &self.core.uid))
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub async fn store(
        &self,
        tx: &mut AnyConnection,
        local: Option<&str>,
        salt: &[u8],
        now: i64,
    ) -> sqlx::Result<()> {
        let c = &self.core;
        let w = &self.wire;
        let inserted = sqlx::query("INSERT INTO letter_objects(id,cid,parent,author,uid,local_author,core,seal,certs,binding,subject,body,salt,size,ts,received_at)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) ON CONFLICT(id) DO NOTHING")
            .bind(&w.id).bind(&self.cid).bind((!c.parent.is_empty()).then_some(&c.parent))
            .bind(&c.author).bind(&c.uid).bind(local).bind(&w.core).bind(&w.seal).bind(&w.certs).bind(&w.binding)
            .bind(&c.subject).bind(&c.body).bind(salt).bind(w.core.len() as i64).bind(c.ts.min(now.saturating_add(300))).bind(now)
            .execute(&mut *tx).await?.rows_affected();
        if inserted == 0 {
            if local.is_some() || sqlx::query("SELECT 1 FROM letter_objects WHERE id=$1 AND core=$2 AND salt IS NOT NULL AND (salt=$3 OR length(salt)=0 OR length($3)=0) AND author=$4 AND cid=$5")
                .bind(&w.id).bind(&w.core).bind(salt).bind(&c.author).bind(&self.cid)
                .fetch_optional(&mut *tx).await?.is_none() {
                return Err(invalid());
            }
            return Ok(());
        }
        for (ord, f) in c.files.iter().enumerate() {
            sqlx::query(
                "INSERT INTO letter_files(id,ord,sha256,name,mime,size) VALUES($1,$2,$3,$4,$5,$6)",
            )
            .bind(&w.id)
            .bind(ord as i64)
            .bind(hex::encode(&f.sha256))
            .bind(&f.name)
            .bind(&f.mime)
            .bind(f.size as i64)
            .execute(&mut *tx)
            .await?;
        }
        // Blinds are case-sensitive. Never use the username folding helper here.
        for (field, values) in [("to", &self.to), ("cc", &self.cc)] {
            for (ord, address) in values.iter().enumerate() {
                sqlx::query("INSERT INTO letter_rcpts(id,field,address,ord) VALUES($1,$2,$3,$4)")
                    .bind(&w.id)
                    .bind(field)
                    .bind(address)
                    .bind(ord as i64)
                    .execute(&mut *tx)
                    .await?;
            }
        }
        for (ord, shared) in self.ancestors().iter().enumerate() {
            sqlx::query("INSERT INTO letter_share(id,shared,ord) VALUES($1,$2,$3)")
                .bind(&w.id)
                .bind(shared)
                .bind(ord as i64)
                .execute(&mut *tx)
                .await?;
        }
        if c.kind() == LetterKind::Forward {
            super::forward::store(tx, self).await?;
        }
        Ok(())
    }
}

/// The authenticated, complete share of an accepted direct copy, never a
/// branch inferred from other participants' holdings or a still-pending request.
pub(super) async fn copy_path(
    tx: &mut AnyConnection,
    name: &str,
    cid: &str,
    direct: Option<&str>,
) -> sqlx::Result<()> {
    let n = sqlx::query(
        "INSERT INTO letter_box(username,cid,id,reasons,from_addr,at,is_read,by_id)
        SELECT b.username,b.cid,a.id,'chain',COALESCE(src.from_addr,a.author),a.ts,1,MIN(b.id)
        FROM letter_box b JOIN letter_objects d ON d.id=b.id AND d.cid=b.cid
        JOIN letter_share s ON s.id=d.id JOIN letter_objects a ON a.id=s.shared AND a.cid=d.cid
        LEFT JOIN letter_box src ON src.username=d.local_author AND src.id=a.id AND src.cid=d.cid
           AND d.author NOT LIKE 'p2p:%' AND src.hidden=0 AND src.mod_removed=0 AND src.request=0
        WHERE b.username=$1 AND b.cid=$2 AND (b.id=$3 OR $3 IS NULL)
        AND b.request=0 AND b.hidden=0 AND b.mod_removed=0 AND b.reasons IN ('to','cc','bcc')
        AND d.salt IS NOT NULL AND a.verified=1 AND d.verified=1 AND a.body IS NOT NULL
        AND NOT EXISTS (SELECT 1 FROM letter_sealed z WHERE z.id=a.id)
        AND NOT EXISTS (SELECT 1 FROM letter_gaps g WHERE g.username=b.username AND g.cid=b.cid AND g.id=a.id)
        AND (d.local_author IS NULL OR d.author LIKE 'p2p:%' OR src.id IS NOT NULL)
        AND (a.salt IS NOT NULL OR (length(d.salt)=0 AND src.id IS NOT NULL))
        AND (src.id IS NULL OR EXISTS(SELECT 1 FROM letter_mixed_holders hm JOIN users um ON um.username=hm.username
             AND um.uid=hm.uid WHERE hm.username=src.username AND hm.cid=src.cid))
        AND EXISTS(SELECT 1 FROM letter_mixed_holders h JOIN users u ON u.username=h.username AND h.uid=u.uid
            WHERE h.username=b.username AND h.cid=b.cid)
        GROUP BY b.username,b.cid,a.id,a.author,a.ts,src.from_addr
        ON CONFLICT(username,cid,id) DO NOTHING",
    )
    .bind(name)
    .bind(cid)
    .bind(direct)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n > 0 {
        sqlx::query("UPDATE letter_threads SET count=count+$3 WHERE username=$1 AND cid=$2")
            .bind(name)
            .bind(cid)
            .bind(n as i64)
            .execute(tx)
            .await?;
    }
    Ok(())
}

// A username can be reused. A thread and every copy in it belong to one registration.
async fn bind_holder(tx: &mut AnyConnection, name: &str, msg: &Plain) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO letter_mixed_holders(username,cid,uid)
        SELECT u.username,b.cid,u.uid FROM users u JOIN letter_box b ON u.username=b.username
        WHERE u.username=$1 AND b.cid=$2 AND b.id=$3 AND u.uid IS NOT NULL
        ON CONFLICT(username,cid) DO NOTHING",
    )
    .bind(name)
    .bind(&msg.cid)
    .bind(&msg.wire.id)
    .execute(&mut *tx)
    .await?;
    if sqlx::query(
        "SELECT 1 FROM letter_mixed_holders h JOIN users u ON u.username=h.username
            WHERE h.username=$1 AND h.cid=$2 AND h.uid<>u.uid",
    )
    .bind(name)
    .bind(&msg.cid)
    .fetch_optional(&mut *tx)
    .await?
    .is_some()
    {
        return Err(sqlx::Error::Protocol("new_recipient_account".into()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn deliver(
    tx: &mut AnyConnection,
    name: &str,
    host: &str,
    carrier: &str,
    msg: &Plain,
    prefix: &Prefix,
    remote: Option<&str>,
    now: i64,
) -> sqlx::Result<()> {
    let address = format!("{name}@{host}");
    let row = sqlx::query("SELECT u.created_at,COALESCE(p.letters_remote,'requests') AS remote,
            CASE WHEN p.letters='known' AND NOT EXISTS(SELECT 1 FROM friends WHERE username=$1 AND friend=$2)
            AND NOT EXISTS(SELECT 1 FROM letter_known WHERE username=$1 AND address=$3) THEN 1 ELSE 0 END AS screen
            FROM users u LEFT JOIN privacy p ON p.username=u.username
            WHERE u.username=$1 AND u.password_hash<>'!purging' AND u.suspended_at IS NULL")
        .bind(name).bind(carrier).bind(&msg.core.author).fetch_optional(&mut *tx).await?
        .ok_or_else(|| sqlx::Error::Protocol("unknown local recipient".into()))?;
    if !crate::api::access_profiles::letters_allowed(tx, name, remote, msg.has_files()).await? {
        return Err(sqlx::Error::Protocol("letters_blocked".into()));
    }
    let policy: String = row.try_get("remote")?;
    if (remote.is_some() && policy == "off")
        || sqlx::query(
            "SELECT 1 FROM blocks WHERE (blocker=$1 AND blocked=$2) OR (blocker=$2 AND blocked=$1)",
        )
        .bind(name)
        .bind(carrier)
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    {
        return Ok(());
    }
    for block in sqlx::query("SELECT pattern,subdomains FROM letter_blocks WHERE username=$1")
        .bind(name)
        .fetch_all(&mut *tx)
        .await?
    {
        let pattern: String = block.try_get("pattern")?;
        for from in [&msg.core.author[..], carrier] {
            let domain = from.split_once('@').map(|(_, h)| h).unwrap_or("");
            if from == pattern
                || domain == pattern
                || (block.try_get::<i64, _>("subdomains")? != 0
                    && domain.ends_with(&format!(".{pattern}")))
            {
                return Ok(());
            }
        }
    }
    if sqlx::query("SELECT 1 FROM letter_name_holds h JOIN letter_share s ON s.id=$2
        JOIN letter_objects a ON a.id=s.shared WHERE h.username=$1 AND a.ts<$3
        AND (a.author=$4 OR EXISTS(SELECT 1 FROM letter_rcpts r WHERE r.id=a.id AND r.address=$4)) LIMIT 1")
        .bind(name).bind(&msg.wire.id).bind(row.try_get::<i64,_>("created_at")?).bind(&address)
        .fetch_optional(&mut *tx).await?.is_some() {
        return Err(sqlx::Error::Protocol("new_recipient_account".into()));
    }
    let screen = if remote.is_some() {
        policy == "requests"
    } else {
        row.try_get::<i64, _>("screen")? != 0
    };
    let reason = match msg.via(&address) {
        Via::To => "to",
        Via::Cc => "cc",
        Via::Bcc => "bcc",
        _ => return Err(invalid()),
    };
    insert_box(
        tx,
        name,
        &msg.cid,
        &msg.wire.id,
        reason,
        &msg.core.author,
        now,
        screen,
    )
    .await?;
    bind_holder(tx, name, msg).await?;
    prefix.note(tx, name, msg, now).await?;
    copy_path(tx, name, &msg.cid, Some(&msg.wire.id)).await
}

pub(crate) async fn send(
    tx: &mut AnyConnection,
    sender: &str,
    host: &str,
    msg: &Plain,
    path: &[Plain],
    bcc: &[String],
    now: i64,
) -> sqlx::Result<CreatedLetter> {
    send_on(tx, sender, host, msg, path, &Prefix::default(), bcc, now).await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn send_on(
    tx: &mut AnyConnection,
    sender: &str,
    host: &str,
    msg: &Plain,
    path: &[Plain],
    prefix: &Prefix,
    bcc: &[String],
    now: i64,
) -> sqlx::Result<CreatedLetter> {
    prefix.check(msg, path)?;
    let mut seen = BTreeSet::new();
    let mut local = Vec::new();
    let mut remote = BTreeMap::<&str, Vec<String>>::new();
    for entry in msg.to.iter().chain(&msg.cc).chain(bcc) {
        if !seen.insert(entry) || seen.len() > 50 || entry == &msg.core.author {
            return Err(invalid());
        }
        if let Some(blind) = entry.strip_prefix("p2p~") {
            if !valid_blind(blind) {
                return Err(invalid());
            }
            continue;
        }
        let (name, peer) = account(entry)?;
        if peer == host {
            local.push(name);
        } else {
            prefix.can_deliver(tx, entry, !path.is_empty()).await?;
            remote.entry(peer).or_default().push(entry.clone());
        }
    }
    let peer_author = msg.core.author.starts_with("p2p:");
    if seen.is_empty()
        || remote.len() > 10
        || (peer_author && local.is_empty() && remote.is_empty())
    {
        return Err(invalid());
    }
    if !crate::api::access_profiles::letters_allowed(
        tx,
        sender,
        remote.keys().copied(),
        msg.has_files() || path.iter().any(Plain::has_files),
    )
    .await?
    {
        return Err(sqlx::Error::Protocol("letters_off".into()));
    }
    let salt = prefix.salt(msg, path);
    for earlier in path {
        earlier.store(tx, None, salt, now).await?;
    }
    msg.store(tx, Some(sender), salt, now).await?;
    // A carrier is not an author or recipient. Its mailbox cannot read the peer's Bcc envelope.
    if !peer_author {
        for entry in bcc {
            sqlx::query("INSERT INTO letter_bcc(id,address) VALUES($1,$2)")
                .bind(&msg.wire.id)
                .bind(entry)
                .execute(&mut *tx)
                .await?;
        }
        if !msg.core.parent.is_empty() {
            super::rejoin_in(tx, sender, &msg.cid).await?;
        }
        insert_box(
            tx,
            sender,
            &msg.cid,
            &msg.wire.id,
            "author",
            &msg.core.author,
            now,
            false,
        )
        .await?;
        bind_holder(tx, sender, msg).await?;
        prefix.note(tx, sender, msg, now).await?;
    }
    let mut accepted = Vec::new();
    for name in local {
        deliver(tx, name, host, sender, msg, prefix, None, now).await?;
        accepted.push(LocalDelivery {
            to: name.into(),
            status: "accepted".into(),
        });
    }
    let snapshots = super::forward::for_delivery(tx, msg, path).await?;
    let mut queued = Vec::new();
    for (peer, recipients) in remote {
        super::remember_host(tx, sender, peer, now).await?;
        let mut request = pb::DeliverRequest {
            objects: vec![msg.wire.clone()],
            snapshots: snapshots.clone(),
            bundle: rchat_crypto::random::array::<16>()
                .map_err(|_| invalid())?
                .to_vec(),
            ..Default::default()
        };
        request.objects.extend(path.iter().map(|p| p.wire.clone()));
        for address in &recipients {
            request.rcpt.push(pb::Delivery {
                to: account(address)?.0.to_string(),
                via: msg.via(address) as i32,
                object: msg.wire.id.clone(),
                wraps: vec![],
            });
        }
        if request.encoded_len() > MAX_BUNDLE {
            return Err(invalid());
        }
        let bundle = RemoteBundle {
            version: 2,
            host: peer.into(),
            sender: sender.into(),
            recipient: recipients[0].clone(),
            recipients: recipients.clone(),
            id: msg.wire.id.clone(),
            cid: msg.cid.clone(),
            core: request.encode_to_vec(),
            to: msg.to.clone(),
            cc: msg.cc.clone(),
            bcc: recipients.iter().any(|a| msg.via(a) == Via::Bcc),
        };
        sqlx::query("INSERT INTO letter_outbox(username,kind,host,cid,msg,rcpts,body,next_at,created_at,expires_at)
            VALUES($1,'bundle',$2,$3,$4,$5,$6,$7,$7,$8)")
            .bind(sender).bind(peer).bind(&msg.cid).bind(&msg.wire.id)
            .bind(serde_json::to_string(&recipients).map_err(|_|invalid())?)
            .bind(serde_json::to_vec(&bundle).map_err(|_|invalid())?).bind(now).bind(now+7*86400)
            .execute(&mut *tx).await?;
        queued.push(RemoteDelivery {
            host: peer.into(),
            state: "queued".into(),
        });
    }
    Ok(CreatedLetter {
        cid: msg.cid.clone(),
        id: msg.wire.id.clone(),
        local: accepted,
        remote: queued,
    })
}

/// Signed file metadata. The upload token never leaves the uploader's instance.
#[derive(Clone, Debug, serde::Serialize, utoipa::ToSchema)]
pub struct MixedFile {
    /// Original file name.
    pub name: String,
    /// Size in bytes.
    pub size: u64,
    /// Base64url SHA-256 block root.
    pub root: String,
}

pub(super) fn metadata(row: &sqlx::any::AnyRow) -> sqlx::Result<Vec<MixedFile>> {
    let Some(bytes) = row.try_get::<Option<Vec<u8>>, _>("mixed_core")? else {
        return Ok(vec![]);
    };
    let core = pb::decode::<LetterCore>(&bytes, 128 * 1024).map_err(|_| invalid())?;
    Ok(core
        .files
        .into_iter()
        .map(|f| MixedFile {
            name: f.name,
            size: f.size,
            root: rchat_p2p_proto::bytes::b64u(&f.sha256),
        })
        .collect())
}
