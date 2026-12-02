//! Welcomes and the trees they join with: the queue per device, checkpoints, rebuilds and the
//! store's budget.

use rchat_e2ee::ds::View;
use sqlx::{AnyConnection, Row};

use crate::api::ApiError;
use crate::db::Db;

/// Epochs between checkpoints at most.
pub const CHECKPOINT_EPOCHS: i64 = 64;
/// Seconds between checkpoints at most.
pub const CHECKPOINT_SECS: i64 = 6 * 3_600;
/// Most commits a rebuild replays.
pub const REPLAY_CAP: usize = 4_000;

/// Queues each Welcome part for its device; returns the ids with their devices.
pub async fn queue(
    conn: &mut AnyConnection,
    gid: &str,
    epoch: i64,
    parts: &[(String, Vec<u8>)],
    now: i64,
) -> sqlx::Result<Vec<(i64, String)>> {
    let mut out = Vec::with_capacity(parts.len());
    for (device, part) in parts {
        let id: i64 = sqlx::query_scalar("INSERT INTO e2ee_welcomes(device_id, group_id, epoch, data, created_at) VALUES($1, $2, $3, $4, $5) RETURNING id")
            .bind(device)
            .bind(gid)
            .bind(epoch)
            .bind(part)
            .bind(now)
            .fetch_one(&mut *conn)
            .await?;
        out.push((id, device.clone()));
    }
    Ok(out)
}

/// Whether the group's next stored tree is a checkpoint: none yet, or the newest is at least
/// `CHECKPOINT_EPOCHS` behind `epoch` or `CHECKPOINT_SECS` old.
pub async fn checkpoint_due(
    conn: &mut AnyConnection,
    gid: &str,
    epoch: i64,
    now: i64,
) -> sqlx::Result<bool> {
    let newest = sqlx::query("SELECT epoch, created_at FROM e2ee_trees WHERE group_id = $1 AND kind = 'checkpoint' ORDER BY epoch DESC LIMIT 1")
        .bind(gid)
        .fetch_optional(&mut *conn)
        .await?;
    Ok(match newest {
        Some(r) => {
            let (at, made): (i64, i64) = (r.try_get(0)?, r.try_get(1)?);
            epoch - at >= CHECKPOINT_EPOCHS || now - made >= CHECKPOINT_SECS
        }
        None => true,
    })
}

/// Keeps the tree and GroupInfo of `epoch` for the Welcomes that join there.
pub async fn keep(
    conn: &mut AnyConnection,
    gid: &str,
    epoch: i64,
    tree: &[u8],
    group_info: &[u8],
    now: i64,
) -> sqlx::Result<()> {
    let kind = match checkpoint_due(conn, gid, epoch, now).await? {
        true => "checkpoint",
        false => "cache",
    };
    sqlx::query("INSERT INTO e2ee_trees(group_id, epoch, tree, group_info, bytes, kind, created_at) VALUES($1, $2, $3, $4, $5, $6, $7) ON CONFLICT(group_id, epoch) DO NOTHING")
        .bind(gid)
        .bind(epoch)
        .bind(tree)
        .bind(group_info)
        .bind((tree.len() + group_info.len()) as i64)
        .bind(kind)
        .bind(now)
        .execute(&mut *conn)
        .await
        .map(|_| ())
}

fn unreadable() -> ApiError {
    ApiError::internal("a stored encryption tree cannot be read")
}

/// The tree of `gid` at `epoch`: kept, or rebuilt from the newest checkpoint at or before it
/// by replaying the logged handshakes (at most `REPLAY_CAP` commits), then kept as a cache.
/// `None` when neither is possible.
pub async fn tree_at(
    db: &Db,
    gid: &str,
    epoch: i64,
    now: i64,
) -> Result<Option<Vec<u8>>, ApiError> {
    let kept: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT tree FROM e2ee_trees WHERE group_id = $1 AND epoch = $2")
            .bind(gid)
            .bind(epoch)
            .fetch_optional(db)
            .await?;
    if kept.is_some() {
        return Ok(kept);
    }
    let base = sqlx::query("SELECT epoch, tree, group_info FROM e2ee_trees WHERE group_id = $1 AND kind = 'checkpoint' AND epoch < $2 ORDER BY epoch DESC LIMIT 1")
        .bind(gid)
        .bind(epoch)
        .fetch_optional(db)
        .await?;
    let Some(base) = base else {
        return Ok(None);
    };
    let (from, tree, info): (i64, Vec<u8>, Vec<u8>) =
        (base.try_get(0)?, base.try_get(1)?, base.try_get(2)?);
    if usize::try_from(epoch - from).unwrap_or(usize::MAX) > REPLAY_CAP {
        return Ok(None);
    }
    let mut view = View::from_group_info(&info, &tree).map_err(|_| unreadable())?;
    let rows = sqlx::query("SELECT epoch, kind, data FROM e2ee_handshakes WHERE group_id = $1 AND epoch >= $2 AND epoch < $3 ORDER BY id")
        .bind(gid)
        .bind(from)
        .bind(epoch)
        .fetch_all(db)
        .await?;
    for r in rows {
        let (at, kind, data): (i64, String, Vec<u8>) =
            (r.try_get(0)?, r.try_get(1)?, r.try_get(2)?);
        if at != view.epoch() as i64 {
            return Ok(None);
        }
        match kind.as_str() {
            "proposal" => {
                view.store_proposal(&data).map_err(|_| unreadable())?;
            }
            _ => {
                let checked = view.check_commit(&data).map_err(|_| unreadable())?;
                view.merge(checked).map_err(|_| unreadable())?;
            }
        }
    }
    if view.epoch() as i64 != epoch {
        return Ok(None);
    }
    let tree = view.tree().map_err(|_| unreadable())?;
    sqlx::query("INSERT INTO e2ee_trees(group_id, epoch, tree, group_info, bytes, kind, created_at) VALUES($1, $2, $3, $4, $5, 'cache', $6) ON CONFLICT(group_id, epoch) DO NOTHING")
        .bind(gid)
        .bind(epoch)
        .bind(&tree)
        .bind(Vec::<u8>::new())
        .bind(tree.len() as i64)
        .bind(now)
        .execute(db)
        .await?;
    Ok(Some(tree))
}

/// The fewest checkpoints of `checkpoints` (ascending) that leave every Welcome of `needed` at
/// most `REPLAY_CAP` commits after one: for the oldest Welcome not covered yet, the newest
/// checkpoint at or before it. A Welcome with no such checkpoint stays uncovered.
fn cover(checkpoints: &[i64], needed: &[i64]) -> Vec<i64> {
    let cap = REPLAY_CAP as i64;
    let mut out: Vec<i64> = Vec::new();
    let mut sorted = needed.to_vec();
    sorted.sort_unstable();
    for e in sorted {
        if out.last().is_some_and(|c| *c <= e && e - c <= cap) {
            continue;
        }
        if let Some(c) = checkpoints
            .iter()
            .rev()
            .find(|c| **c <= e && e - **c <= cap)
            && !out.contains(c)
        {
            out.push(*c);
            out.sort_unstable();
        }
    }
    out
}

/// The checkpoints to keep of `checkpoints` (ascending epochs) for Welcomes at `needed`, at
/// most `keep` of them where the replay cap allows: the fewest that keep every Welcome within
/// `REPLAY_CAP` commits of a checkpoint stay, and of the others, each round drops the one whose
/// loss adds the least replay.
pub fn thin(checkpoints: &[i64], needed: &[i64], keep: usize) -> Vec<i64> {
    let must = cover(checkpoints, needed);
    let mut kept: Vec<i64> = checkpoints.to_vec();
    let mut uses: Vec<usize> = vec![0; kept.len()];
    for e in needed {
        if let Some(i) = kept.iter().rposition(|c| c <= e) {
            uses[i] += 1;
        }
    }
    while kept.len() > keep.max(1) {
        let best = (0..kept.len())
            .filter(|i| !must.contains(&kept[*i]) && (*i > 0 || uses[0] == 0))
            .map(|i| {
                let added = match i {
                    0 => 0,
                    _ => uses[i] as i64 * (kept[i] - kept[i - 1]),
                };
                (added, i)
            })
            .min();
        let Some((_, i)) = best else {
            break;
        };
        if i > 0 {
            uses[i - 1] += uses[i];
        }
        kept.remove(i);
        uses.remove(i);
    }
    kept
}

/// Keeps the trees of `gid` within `budget` bytes: trees no queued Welcome needs go, then
/// caches, then checkpoints by `thin`.
pub async fn prune(db: &Db, gid: &str, budget: i64) -> sqlx::Result<()> {
    let needed: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT epoch FROM e2ee_welcomes WHERE group_id = $1 ORDER BY epoch",
    )
    .bind(gid)
    .fetch_all(db)
    .await?;
    let rows =
        sqlx::query("SELECT epoch, kind, bytes FROM e2ee_trees WHERE group_id = $1 ORDER BY epoch")
            .bind(gid)
            .fetch_all(db)
            .await?;
    let mut trees: Vec<(i64, String, i64)> = rows
        .iter()
        .map(|r| Ok((r.try_get(0)?, r.try_get(1)?, r.try_get(2)?)))
        .collect::<sqlx::Result<_>>()?;
    let checkpoints: Vec<i64> = trees
        .iter()
        .filter(|(_, kind, _)| kind == "checkpoint")
        .map(|(e, _, _)| *e)
        .collect();
    let bases: Vec<i64> = needed
        .iter()
        .filter_map(|e| checkpoints.iter().rev().find(|c| *c <= e).copied())
        .collect();
    let mut gone = Vec::new();
    trees.retain(|(epoch, kind, _)| {
        let wanted = needed.contains(epoch) || (kind == "checkpoint" && bases.contains(epoch));
        if !wanted {
            gone.push(*epoch);
        }
        wanted
    });
    let mut total: i64 = trees.iter().map(|(_, _, b)| b).sum();
    for (epoch, kind, bytes) in trees.iter() {
        if total <= budget {
            break;
        }
        if kind == "cache" {
            gone.push(*epoch);
            total -= bytes;
        }
    }
    if total > budget {
        let kept_checkpoints: Vec<i64> = trees
            .iter()
            .filter(|(_, kind, _)| kind == "checkpoint")
            .map(|(e, _, _)| *e)
            .collect();
        let per = total / kept_checkpoints.len().max(1) as i64;
        let room = usize::try_from(budget / per.max(1)).unwrap_or(1);
        let thinned = thin(&kept_checkpoints, &needed, room);
        gone.extend(kept_checkpoints.iter().filter(|c| !thinned.contains(c)));
    }
    for epoch in gone {
        sqlx::query("DELETE FROM e2ee_trees WHERE group_id = $1 AND epoch = $2")
            .bind(gid)
            .bind(epoch)
            .execute(db)
            .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinning_keeps_replay_short_and_every_welcome_covered() {
        assert_eq!(thin(&[0, 10, 20, 30], &[25], 2), vec![20, 30]);
        assert_eq!(thin(&[0, 10, 20, 30], &[5, 35], 2), vec![0, 30]);
        let kept = thin(&[0, 10, 20], &[15], 1);
        assert_eq!(kept, vec![10]);
        let day = 2_950;
        let checkpoints: Vec<i64> = (0..30 * day / 64).map(|i| i * 64).collect();
        let needed: Vec<i64> = (0..30 * day).step_by(97).collect();
        let kept = thin(&checkpoints, &needed, 23);
        assert!(kept.len() <= 23);
        for e in &needed {
            let base = kept.iter().rev().find(|c| *c <= e).expect("a base");
            assert!(e - base <= REPLAY_CAP as i64, "{e} from {base}");
        }
    }
}
