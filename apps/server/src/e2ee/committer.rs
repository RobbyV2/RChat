//! Who commits: the delivery service names one device of a group to commit what it issued, or
//! to create a reserved group, and names the next one when that device doesn't answer in time.

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use sqlx::Row;

use crate::api::ApiError;
use crate::e2ee::store::{GroupRow, group_row};
use crate::state::AppState;
use crate::ws::WsEvent;

/// Seconds between the checks of open requests.
pub const CHECK_SECS: u64 = 5;

/// A device that may commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub device: String,
    pub username: String,
    /// Unix seconds of its last accepted commit in the group; 0 when it never committed.
    pub last_commit_at: i64,
}

fn keyed(secret: &[u8; 32], gid: &str, epoch: u64, device: &str) -> Vec<u8> {
    let Ok(mut mac) = Hmac::<Sha256>::new_from_slice(secret) else {
        return Vec::new();
    };
    mac.update(gid.as_bytes());
    mac.update(&epoch.to_be_bytes());
    mac.update(device.as_bytes());
    mac.finalize().into_bytes().to_vec()
}

/// `cands` in the order they are asked: those that never committed first, then by their last
/// commit, oldest first; the first of all is, among the first three, the one with the lowest
/// keyed hash of the group, the epoch and its id, so members can't tell who would be picked.
pub fn order(
    mut cands: Vec<Candidate>,
    gid: &str,
    epoch: u64,
    commit_secret: &[u8; 32],
) -> Vec<Candidate> {
    cands.sort_by(|a, b| {
        a.last_commit_at
            .cmp(&b.last_commit_at)
            .then_with(|| a.device.cmp(&b.device))
    });
    let head = cands.len().min(3);
    if let Some(pick) =
        (0..head).min_by_key(|i| keyed(commit_secret, gid, epoch, &cands[*i].device))
    {
        let first = cands.remove(pick);
        cands.insert(0, first);
    }
    cands
}

/// The devices that may commit in `group`: for a live group its leaves, for one being created
/// the devices it should hold; account devices only, bound to a session of an account online
/// now, and not the subject of a pending removal. `skip` was asked last and didn't answer.
async fn candidates(
    state: &AppState,
    group: &GroupRow,
    skip: Option<&str>,
) -> Result<Vec<Candidate>, ApiError> {
    let rows = match group.state.as_str() {
        "creating" => sqlx::query("SELECT d.id, d.username, 0 FROM e2ee_devices d JOIN e2ee_spaces s ON s.id = $1 JOIN dms m ON m.id = s.dm_id WHERE d.username IN (m.user_a, m.user_b) AND d.kind = 'device' AND d.state <> 'revoked' AND d.app_id IS NULL AND d.session IS NOT NULL")
            .bind(&group.space_id)
            .fetch_all(&state.db)
            .await?,
        _ => sqlx::query("SELECT l.device_id, l.username, l.last_commit_at FROM e2ee_leaves l JOIN e2ee_devices d ON d.id = l.device_id WHERE l.group_id = $1 AND l.kind = 'device' AND d.state <> 'revoked' AND d.app_id IS NULL AND d.session IS NOT NULL AND NOT EXISTS(SELECT 1 FROM e2ee_pending p WHERE p.group_id = l.group_id AND p.device_id = l.device_id AND p.op = 'remove' AND p.proposal_ref IS NOT NULL)")
            .bind(&group.id)
            .fetch_all(&state.db)
            .await?,
    };
    let mut out = Vec::new();
    for r in rows {
        let cand = Candidate {
            device: r.try_get(0)?,
            username: r.try_get(1)?,
            last_commit_at: r.try_get(2)?,
        };
        if Some(cand.device.as_str()) != skip && state.hub.is_online_anywhere(&cand.username) {
            out.push(cand);
        }
    }
    Ok(out)
}

/// Opens a request for `gid` when it needs one and none is open: a create request for a group
/// being created, a commit request for a live group with proposals issued at its epoch. Names
/// `prefer` when it may commit, else the first candidate, and tells its account's apps.
/// Returns the device it named.
pub async fn request(
    state: &AppState,
    gid: &str,
    skip: Option<&str>,
    prefer: Option<&str>,
) -> Result<Option<String>, ApiError> {
    let db = &state.db;
    let now = state.clock.unix();
    let Some(group) = group_row(db, gid).await? else {
        return Ok(None);
    };
    if group.request_device.is_some() {
        return Ok(None);
    }
    let issued = sqlx::query("SELECT proposal_ref, op FROM e2ee_pending WHERE group_id = $1 AND epoch = $2 AND proposal_ref IS NOT NULL ORDER BY created_at, device_id")
        .bind(gid)
        .bind(group.epoch)
        .fetch_all(db)
        .await?;
    let kind = match (group.state.as_str(), issued.is_empty()) {
        ("creating", _) => "create",
        ("live", false) => "commit",
        (_, _) => return Ok(None),
    };
    let keys = crate::e2ee::ds_keys(db).await?;
    let epoch = u64::try_from(group.epoch).unwrap_or(0);
    let mut ordered = order(
        candidates(state, &group, skip).await?,
        gid,
        epoch,
        &keys.commit_secret,
    );
    if let Some(i) = ordered
        .iter()
        .position(|c| Some(c.device.as_str()) == prefer)
    {
        let first = ordered.remove(i);
        ordered.insert(0, first);
    }
    let Some(chosen) = ordered.into_iter().next() else {
        return Ok(None);
    };
    let opened = sqlx::query("UPDATE e2ee_groups SET request_kind = $2, request_device = $3, request_at = $4 WHERE id = $1 AND epoch = $5 AND state = $6 AND (request_kind IS NULL OR request_kind = 'create')")
        .bind(gid)
        .bind(kind)
        .bind(&chosen.device)
        .bind(now)
        .bind(group.epoch)
        .bind(&group.state)
        .execute(db)
        .await?
        .rows_affected();
    if opened != 1 {
        return Ok(None);
    }
    let deadline = now + i64::from(state.limits.e2ee_commit_timeout_secs);
    match kind {
        "create" => {
            let space = sqlx::query("SELECT public FROM e2ee_spaces WHERE id = $1")
                .bind(&group.space_id)
                .fetch_one(db)
                .await?;
            state.hub.broadcast(WsEvent::E2eeCreateRequest {
                space: group.space_id.clone(),
                group: gid.to_string(),
                audience: group.audience.clone(),
                compliance: group.compliance,
                public: space.try_get::<i64, _>(0)? != 0,
                deadline,
                device_id: chosen.device.clone(),
                username: chosen.username.clone(),
            });
        }
        _ => {
            let mut conn = db.acquire().await?;
            let after = crate::e2ee::log::last_id(&mut conn, gid).await?;
            let mut refs = Vec::with_capacity(issued.len());
            let mut removes = false;
            for r in &issued {
                refs.push(r.try_get::<String, _>(0)?);
                removes |= r.try_get::<String, _>(1)? == "remove";
            }
            state.hub.broadcast(WsEvent::E2eeCommitRequest {
                group: gid.to_string(),
                epoch: group.epoch,
                after,
                refs,
                reason: match removes {
                    true => "remove",
                    false => "add",
                }
                .to_string(),
                deadline,
                device_id: chosen.device.clone(),
                username: chosen.username.clone(),
            });
        }
    }
    Ok(Some(chosen.device))
}

/// Moves requests that got no answer within `E2EE_COMMIT_TIMEOUT_SECS` to the next device, and
/// opens the requests that waited for a device to come online.
pub async fn check(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let late = sqlx::query_as::<_, (String, String)>("SELECT id, request_device FROM e2ee_groups WHERE request_at IS NOT NULL AND request_at <= $1 AND request_device IS NOT NULL LIMIT 200")
        .bind(now - i64::from(state.limits.e2ee_commit_timeout_secs))
        .fetch_all(&state.db)
        .await?;
    for (gid, device) in late {
        let cleared = sqlx::query("UPDATE e2ee_groups SET request_kind = CASE WHEN state = 'creating' THEN request_kind ELSE NULL END, request_device = NULL, request_at = NULL WHERE id = $1 AND request_device = $2")
            .bind(&gid)
            .bind(&device)
            .execute(&state.db)
            .await?
            .rows_affected();
        if cleared == 1 {
            request(state, &gid, Some(&device), None).await?;
        }
    }
    let waiting: Vec<String> = sqlx::query_scalar("SELECT g.id FROM e2ee_groups g WHERE g.request_device IS NULL AND (g.state = 'creating' OR EXISTS(SELECT 1 FROM e2ee_pending p WHERE p.group_id = g.id AND p.epoch = g.epoch AND p.proposal_ref IS NOT NULL)) LIMIT 200")
        .fetch_all(&state.db)
        .await?;
    for gid in waiting {
        request(state, &gid, None, None).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(device: &str, last: i64) -> Candidate {
        Candidate {
            device: device.to_string(),
            username: "u".to_string(),
            last_commit_at: last,
        }
    }

    #[test]
    fn devices_that_committed_least_lately_go_first_and_the_pick_is_keyed() {
        let all = vec![
            cand("d", 50),
            cand("a", 0),
            cand("b", 0),
            cand("c", 10),
            cand("e", 0),
        ];
        let ordered = order(all.clone(), "g", 1, &[1; 32]);
        let firsts: Vec<&str> = ordered[..3].iter().map(|c| c.device.as_str()).collect();
        for never in ["a", "b", "e"] {
            assert!(firsts.contains(&never), "{firsts:?}");
        }
        assert_eq!(ordered[3].device, "c");
        assert_eq!(ordered[4].device, "d");
        let picks: std::collections::HashSet<String> = (0..64)
            .map(|epoch| order(all.clone(), "g", epoch, &[1; 32])[0].device.clone())
            .collect();
        assert!(picks.len() > 1, "the pick moves with the epoch");
        let other_secret = order(all.clone(), "g", 1, &[2; 32]);
        let same = (0..64).all(|epoch| {
            order(all.clone(), "g", epoch, &[1; 32])[0]
                == order(all.clone(), "g", epoch, &[2; 32])[0]
        });
        assert!(!same, "another secret picks otherwise");
        assert_eq!(other_secret.len(), 5);
    }
}
