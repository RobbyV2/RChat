//! Files of an accepted remote ancestor must be served by the new sender's
//! instance. Fetch using the replier's own grant, never a new recipient's.
//! Copy before opening the write transaction. Recheck the exact held path
//! and bind the new ordinary upload tokens inside the send transaction.
use super::*;
use crate::{api::letters::forward, db::User};
use sqlx::AnyConnection;

pub(super) struct Copy {
    id: String,
    tokens: Vec<String>,
}

fn listed(m: &Plain) -> Vec<pb::LetterFile> {
    if m.core.kind() == pb::LetterKind::Forward {
        m.snapshots.files()
    } else {
        m.core.files.clone()
    }
}

pub(super) async fn prepare(
    state: &AppState,
    user: &User,
    cid: &str,
    parent: &str,
) -> Result<Vec<Copy>, ApiError> {
    if parent.is_empty() {
        return Ok(vec![]);
    }
    let needed = {
        let mut conn = state.db.acquire().await?;
        if sqlx::query(
            "SELECT 1 FROM letter_box b JOIN letter_files f ON f.id=b.id
            WHERE b.username=$1 AND b.cid=$2 AND b.hidden=0 AND b.request=0 AND b.mod_removed=0
              AND b.files=1 AND f.media_id IS NULL LIMIT 1",
        )
        .bind(&user.username)
        .bind(cid)
        .fetch_optional(&mut *conn)
        .await?
        .is_none()
        {
            return Ok(vec![]);
        }
        let (_, path) = mixed::history::held(&mut conn, &user.username, cid, parent)
            .await
            .map_err(db_error)?;
        let mut needed = Vec::new();
        for msg in path {
            if !msg.has_files() {
                continue;
            }
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM letter_files WHERE id=$1 AND media_id IS NULL",
            )
            .bind(&msg.wire.id)
            .fetch_one(&mut *conn)
            .await?;
            if count == 0 {
                continue;
            }
            let files = listed(&msg);
            if count as usize != files.len() {
                return Err(not_found());
            }
            needed.push((
                cid.to_owned(),
                pb::SnapshotCore {
                    source: msg.wire.id,
                    files,
                    ..Default::default()
                },
            ));
        }
        needed
    };
    if needed.is_empty() {
        return Ok(vec![]);
    }
    if !db::setting_on(&state.db, "letters_files").await? {
        return Err(not_found());
    }
    let mut tokens = forward::files::copies(state, user, &needed)
        .await?
        .into_iter();
    Ok(needed
        .into_iter()
        .map(|(_, m)| Copy {
            id: m.source,
            tokens: tokens.by_ref().take(m.files.len()).collect(),
        })
        .collect())
}

pub(super) async fn commit(
    tx: &mut AnyConnection,
    user: &User,
    path: &[Plain],
    copies: Vec<Copy>,
    now: i64,
) -> Result<(), ApiError> {
    for copy in copies {
        let original = path
            .iter()
            .find(|m| m.wire.id == copy.id)
            .ok_or_else(not_found)?;
        if listed(original).len() != copy.tokens.len() {
            return Err(not_found());
        }
        sqlx::query("SELECT 1 FROM letter_box b JOIN letter_mixed_holders h ON h.cid=b.cid AND h.username=b.username
                JOIN users u ON u.uid=h.uid AND u.username=h.username
                WHERE b.username=$1 AND b.id=$2 AND b.cid=$3 AND u.uid=$4 AND b.hidden=0
                AND b.mod_removed=0 AND b.request=0 AND b.files=1")
            .bind(&user.username).bind(&copy.id).bind(&original.cid).bind(user.uid).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
        files::attach(tx, &user.username, &copy.id, &copy.tokens, now).await?;
    }
    Ok(())
}

// A path returning to its origin may already have valid local media. Never
// replace that grant or renew its expiry. For a root newly received by the
// peer's instance, attach its own checked uploads atomically with the reply.
pub(super) async fn peer_files(
    tx: &mut AnyConnection,
    user: &str,
    root: &Plain,
    tokens: &[String],
    now: i64,
) -> Result<(), ApiError> {
    let id = &root.wire.id;
    let held: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM letter_files WHERE id=$1 AND media_id IS NOT NULL",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if held == 0 {
        files::attach(tx, user, id, tokens, now).await?;
    } else if held as usize != tokens.len() {
        return Err(invalid());
    }
    Ok(())
}
