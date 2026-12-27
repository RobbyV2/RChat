//! Paths are read from one recipient's accepted box. A legacy core may prove
//! the immediate parent locally, but is never turned into a signed object or
//! placed on a peer or federation wire.
use super::*;
use crate::db::letters::WireCoreOwned;

pub(crate) struct Legacy {
    id: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) from: String,
    parent: Option<String>,
    earlier: Vec<String>,
}

pub(crate) enum Held {
    Legacy(Legacy),
    Signed(Box<Plain>),
}

#[derive(Default)]
pub(crate) struct Prefix {
    pub gaps: Vec<String>,
    pub unchecked: bool,
    legacy: Vec<Legacy>,
}

fn missing() -> sqlx::Error {
    sqlx::Error::Protocol("parent is not held by this recipient".into())
}

impl Prefix {
    pub fn complete(&self) -> bool {
        self.gaps.is_empty() && self.legacy.is_empty()
    }

    fn ids<'a>(&'a self, signed: &'a [Plain]) -> impl Iterator<Item = &'a String> {
        self.gaps
            .iter()
            .chain(self.legacy.iter().map(|m| &m.id))
            .chain(signed.iter().map(|m| &m.wire.id))
    }

    fn parent<'a>(&'a self, signed: &'a [Plain]) -> Option<&'a [u8]> {
        signed
            .last()
            .map(|m| m.wire.core.as_slice())
            .or_else(|| self.legacy.last().map(|m| m.bytes.as_slice()))
    }

    pub fn reply(&self, core: &mut LetterCore, signed: &[Plain]) {
        if let Some(bytes) = self.parent(signed) {
            core.share = self.ids(signed).cloned().collect();
            core.parent_proof = proof(bytes, &core.author, &core.uid);
        }
    }

    pub fn check(&self, msg: &Plain, signed: &[Plain]) -> sqlx::Result<()> {
        if msg.ancestors().len() >= MAX_PATH
            || !msg.ancestors().iter().eq(self.ids(signed))
            || signed.iter().any(|m| m.cid != msg.cid)
        {
            return Err(invalid());
        }
        if msg.core.parent.is_empty() {
            return if msg.ancestors().is_empty() {
                Ok(())
            } else {
                Err(invalid())
            };
        }
        let bytes = self.parent(signed).ok_or_else(missing)?;
        if msg.ancestors().last() != Some(&msg.core.parent)
            || msg.core.parent_proof != proof(bytes, &msg.core.author, &msg.core.uid)
        {
            return Err(invalid());
        }
        Ok(())
    }

    // Check the contiguous suffix in root-to-leaf order. A hole can only
    // precede the first checked ancestor, never the direct message itself.
    pub fn check_earlier(&self, path: &[Plain]) -> sqlx::Result<()> {
        for (i, m) in path.iter().enumerate() {
            if i == 0 && !self.gaps.is_empty() && self.legacy.is_empty() {
                if m.ancestors() != self.gaps || m.ancestors().last() != Some(&m.core.parent) {
                    return Err(invalid());
                }
            } else {
                self.check(m, &path[..i])?;
            }
        }
        Ok(())
    }

    pub fn salt<'a>(&self, msg: &'a Plain, path: &'a [Plain]) -> &'a [u8] {
        if !self.complete() {
            return &[];
        }
        &path.first().unwrap_or(msg).core.salt
    }

    // Legacy bytes may contain old private upload handles. The destination
    // must already have the immediate parent. Never infer this from a To line.
    pub async fn can_deliver(
        &self,
        tx: &mut AnyConnection,
        address: &str,
        has_signed_parent: bool,
    ) -> sqlx::Result<()> {
        if has_signed_parent {
            return Ok(());
        }
        let Some(last) = self.legacy.last() else {
            return Ok(());
        };
        if last.from == address {
            return Ok(());
        }
        let (name, host) = account(address)?;
        if sqlx::query("SELECT 1 FROM letter_delivered WHERE host=$1 AND username=$2 AND id=$3")
            .bind(host)
            .bind(name)
            .bind(&last.id)
            .fetch_optional(&mut *tx)
            .await?
            .is_none()
        {
            return Err(missing());
        }
        Ok(())
    }
}

/// A previous local copy is the only admissible substitute for a missing
/// object. Never read legacy file tokens into the returned attachment lists.
pub(crate) async fn accepted(
    tx: &mut AnyConnection,
    user: &str,
    cid: &str,
    id: &str,
) -> sqlx::Result<Option<Held>> {
    let Some(row)=sqlx::query("SELECT b.from_addr,o.core,o.seal,o.certs,o.binding,o.salt,o.parent,o.subject,o.body
        FROM letter_box b JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
        JOIN users u ON u.username=b.username AND u.password_hash<>'!purging' AND u.suspended_at IS NULL
        LEFT JOIN letter_mixed_holders h ON h.username=b.username AND h.cid=b.cid
        WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND b.request=0 AND b.hidden=0 AND b.mod_removed=0
          AND o.body IS NOT NULL AND o.verified=1 AND (h.uid=u.uid OR (h.uid IS NULL AND o.salt IS NULL))
          AND NOT EXISTS (SELECT 1 FROM letter_sealed s WHERE s.id=b.id)")
        .bind(user).bind(cid).bind(id).fetch_optional(&mut *tx).await? else {return Ok(None)};
    let bytes: Vec<u8> = row.try_get("core")?;
    let parent: Option<String> = row.try_get("parent")?;
    let body: String = row.try_get("body")?;
    let subject: String = row.try_get("subject")?;
    if content_id(&bytes) != id {
        return Err(invalid());
    }
    if row.try_get::<Option<Vec<u8>>, _>("salt")?.is_some() {
        let signed = Plain::parse(LetterObject {
            id: id.into(),
            core: bytes,
            seal: row.try_get("seal")?,
            certs: row.try_get("certs")?,
            binding: row.try_get("binding")?,
        })?;
        if signed.cid != cid
            || signed.core.parent != parent.as_deref().unwrap_or("")
            || signed.core.body != body
            || signed.core.subject != subject
        {
            return Err(invalid());
        }
        Ok(Some(Held::Signed(Box::new(signed))))
    } else {
        let old: WireCoreOwned = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let root = parent.is_none();
        if old.v != 1
            || old.kind != "msg"
            || old.parent != parent
            || old.body != body
            || old.subject != subject
            || (if root {
                id != cid || !old.cid.is_empty()
            } else {
                old.cid != cid
            })
        {
            return Err(invalid());
        }
        #[derive(serde::Deserialize)]
        struct Share {
            #[serde(default)]
            share: Vec<String>,
        }
        let earlier = serde_json::from_slice::<Share>(&bytes)
            .map_err(|_| invalid())?
            .share;
        if earlier.len() >= MAX_PATH || earlier.last() != parent.as_ref() {
            return Err(invalid());
        }
        Ok(Some(Held::Legacy(Legacy {
            id: id.into(),
            bytes,
            from: row.try_get("from_addr")?,
            parent,
            earlier,
        })))
    }
}

pub(crate) async fn held(
    tx: &mut AnyConnection,
    user: &str,
    cid: &str,
    parent: &str,
) -> sqlx::Result<(Prefix, Vec<Plain>)> {
    let mut prefix = Prefix::default();
    let mut path = Vec::new();
    let mut cursor = parent.to_owned();
    let mut seen = BTreeSet::new();
    while !cursor.is_empty() {
        if !seen.insert(cursor.clone()) || seen.len() >= MAX_PATH {
            return Err(invalid());
        }
        match accepted(tx, user, cid, &cursor).await? {
            Some(Held::Signed(mut m)) => {
                if m.core.kind() == LetterKind::Forward {
                    m.snapshots = super::super::forward::stored(tx, &m).await?;
                }
                if m.has_files() && sqlx::query("SELECT 1 FROM letter_box WHERE username=$1 AND cid=$2 AND id=$3 AND files=1")
                    .bind(user).bind(cid).bind(&cursor).fetch_optional(&mut *tx).await?.is_none(){
                    return Err(missing());
                }
                if !prefix.legacy.is_empty() {
                    return Err(invalid());
                }
                cursor = m.core.parent.clone();
                path.push(*m);
            }
            Some(Held::Legacy(m)) => {
                cursor = m.parent.clone().unwrap_or_default();
                prefix.legacy.push(m);
            }
            None => {
                if path.is_empty() && prefix.legacy.is_empty() {
                    return Err(missing());
                }
                prefix.gaps = if let Some(last) = prefix.legacy.last() {
                    last.earlier.clone()
                } else {
                    path.last().ok_or_else(missing)?.ancestors().to_vec()
                };
                if prefix.gaps.last() != Some(&cursor) {
                    return Err(invalid());
                }
                break;
            }
        }
    }
    prefix.legacy.reverse();
    path.reverse();
    prefix.check_earlier(&path)?;
    Ok((prefix, path))
}

impl Prefix {
    pub async fn note(
        &self,
        tx: &mut AnyConnection,
        user: &str,
        msg: &Plain,
        now: i64,
    ) -> sqlx::Result<()> {
        for id in &self.gaps {
            sqlx::query("INSERT INTO letter_gaps(username,cid,id,why,at)
                SELECT $1,$2,$3,$4,$5 WHERE EXISTS(SELECT 1 FROM letter_box b
                 WHERE b.username=$1 AND b.cid=$2 AND b.id=$6 AND b.hidden=0 AND b.mod_removed=0)
                AND NOT EXISTS(SELECT 1 FROM letter_box held WHERE held.username=$1 AND held.cid=$2 AND held.id=$3)
                ON CONFLICT DO NOTHING")
                .bind(user).bind(&msg.cid).bind(id).bind(if self.unchecked {"unchecked"}else{"unavailable"}).bind(now)
                .bind(&msg.wire.id).execute(&mut *tx).await?;
        }
        Ok(())
    }
}
