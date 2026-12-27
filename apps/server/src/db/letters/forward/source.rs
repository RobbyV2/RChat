//! Snapshot only the bytes from the forwarder's verified, accepted path.
use super::*;
use crate::db::{
    User,
    letters::{
        WireCoreOwned,
        mixed::history::{self, Held},
    },
};

fn missing() -> sqlx::Error {
    sqlx::Error::Protocol("parent is not held by this recipient".into())
}

async fn source(
    tx: &mut AnyConnection,
    user: &User,
    host: &str,
    cid: &str,
    id: &str,
    files: bool,
) -> sqlx::Result<(SnapshotCore, Option<String>)> {
    // accepted checks the exact core id, parent and text against this box.
    // Also bind the caller to the current registration and the visible author.
    let held = history::accepted(tx, &user.username, cid, id)
        .await?
        .ok_or_else(missing)?;
    let row = sqlx::query(
        "SELECT b.files,b.from_addr,o.author,o.ts FROM letter_box b
         JOIN letter_objects o ON o.id=b.id AND o.cid=b.cid
         JOIN users u ON u.username=b.username AND u.uid=$4
         JOIN letter_threads t ON t.username=b.username AND t.cid=b.cid
         WHERE b.username=$1 AND b.cid=$2 AND b.id=$3 AND t.folder<>'requests'
         AND b.hidden=0 AND b.mod_removed=0 AND b.request=0 AND o.verified=1
         AND NOT EXISTS (SELECT 1 FROM letter_ann_box ab JOIN letter_anns a ON a.aid=ab.aid
              WHERE ab.username=b.username AND ab.parked=0 AND a.id=b.id AND a.kind='retract')",
    )
    .bind(&user.username)
    .bind(cid)
    .bind(id)
    .bind(user.uid)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(missing)?;
    let stored: String = row.try_get("author")?;
    let from: String = row.try_get("from_addr")?;
    let (author, ts, subject, body, parent, attached) = match held {
        Held::Legacy(legacy) => {
            let old: WireCoreOwned =
                serde_json::from_slice(&legacy.bytes).map_err(|_| invalid())?;
            if old.author != stored || legacy.from != from || old.author.contains('@') {
                return Err(invalid());
            }
            // Legacy hosted cores have bare usernames. Only the authenticated
            // delivery row is allowed to qualify a remote author.
            let author = if from == old.author {
                format!("{from}@{host}")
            } else if mixed::account(&from)?.0 == old.author {
                from
            } else {
                return Err(invalid());
            };
            // A legacy token is never copied into the snapshot or its metadata.
            if files && !old.files.is_empty() {
                return Err(invalid());
            }
            (author, old.ts, old.subject, old.body, old.parent, vec![])
        }
        Held::Signed(msg) => {
            let c = msg.core;
            if c.author != stored || c.author != from {
                return Err(invalid());
            }
            let parent = (!c.parent.is_empty()).then_some(c.parent);
            (c.author, c.ts, c.subject, c.body, parent, c.files)
        }
    };
    source_author(&author)?;
    if ts != row.try_get::<i64, _>("ts")?
        || ts <= 0
        || (files && !attached.is_empty() && row.try_get::<i64, _>("files")? == 0)
    {
        return Err(missing());
    }
    Ok((
        SnapshotCore {
            v: 1,
            source: id.to_owned(),
            author,
            ts,
            subject,
            body,
            forwarder: format!("{}@{host}", user.username),
            files: if files { attached } else { vec![] },
            ..Default::default()
        },
        parent,
    ))
}

/// The set is explicit by default. History adds parents one by one, never
/// siblings, descendants, or other snapshots embedded in a selected forward.
pub(crate) async fn selection(
    tx: &mut AnyConnection,
    user: &User,
    host: &str,
    items: &[(String, String)],
    history: bool,
    files: bool,
) -> sqlx::Result<Vec<(String, SnapshotCore)>> {
    if !(1..=MAX_ITEMS).contains(&items.len()) {
        return Err(invalid());
    }
    let mut selected = Vec::new();
    let mut seen = BTreeSet::new();
    let mut bytes = 0;
    let mut attachments = Vec::new();
    for (cid, id) in items {
        if cid.len() != 43 || id.len() != 43 {
            return Err(missing());
        }
        let mut branch = Vec::new();
        let mut next = Some(id.clone());
        while let Some(current) = next {
            if !seen.insert((cid, current.clone())) {
                break;
            }
            if seen.len() > MAX_ITEMS {
                return Err(invalid());
            }
            let (snapshot, parent) = source(tx, user, host, cid, &current, files).await?;
            bytes += snapshot.encoded_len();
            attachments.extend_from_slice(&snapshot.files);
            if bytes > MAX_BUNDLE || !mixed::valid_files(&attachments) {
                return Err(invalid());
            }
            branch.push((cid.clone(), snapshot));
            next = if history { parent } else { None };
        }
        selected.extend(branch.into_iter().rev());
    }
    selected.sort_by_key(|(_, s)| s.ts);
    Ok(selected)
}
