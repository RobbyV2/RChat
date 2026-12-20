//! The roster driver: which devices each group should hold, the pending Adds and removals that
//! get it there, and the proposals the delivery service issues for them.

use std::collections::HashSet;

use sqlx::{AnyConnection, Row};

use crate::api::ApiError;
use crate::db::Db;
use crate::e2ee::keypackages::usable_after;
use crate::e2ee::log;
use crate::e2ee::store::{Views, group_row};
use crate::state::AppState;

/// Seconds between reconcile sweeps.
pub const SWEEP_SECS: u64 = 60;
/// Groups one reconcile sweep handles at most.
pub const SWEEP_GROUPS: i64 = 200;

/// Reasons whose removal waits for the group's housekeeping commit: the device wiped its keys,
/// sat idle, was replaced in the same browser, or left the group itself.
const HOUSEKEEPING: [&str; 4] = ["signout", "idle", "replaced", "left"];

/// What changed the rosters.
pub enum Change<'a> {
    /// A device of `user` was registered, approved, replaced or revoked.
    Device { user: &'a str },
    /// The group moved to a new epoch, or a sweep looks at it again.
    Group { gid: &'a str },
}

/// The devices group `gid` should hold; `None` for groups the driver doesn't steer. A group
/// declared with the compliance member holds its live device too.
pub(crate) async fn target(
    db: &mut AnyConnection,
    gid: &str,
    now: i64,
) -> sqlx::Result<Option<HashSet<String>>> {
    let pair = sqlx::query("SELECT d.user_a, d.user_b, g.compliance FROM e2ee_groups g JOIN e2ee_spaces s ON s.id = g.space_id JOIN dms d ON d.id = s.dm_id WHERE g.id = $1 AND g.audience = 'dm'")
        .bind(gid)
        .fetch_optional(&mut *db)
        .await?;
    let Some(pair) = pair else {
        return Ok(None);
    };
    let (a, b): (String, String) = (pair.try_get(0)?, pair.try_get(1)?);
    let compliance = pair.try_get::<i64, _>(2)? != 0;
    let devices: Vec<(String,i64)> = sqlx::query_as("SELECT d.id, d.cert_versions FROM e2ee_devices d LEFT JOIN e2ee_accounts a ON a.username = d.username WHERE d.username IN ($1, $2) AND d.kind = 'device' AND d.app_id IS NULL AND d.state <> 'revoked' AND NOT (d.state = 'pending' AND COALESCE(a.approved_only, 0) <> 0) AND NOT EXISTS(SELECT 1 FROM e2ee_left l WHERE l.group_id = $3 AND l.device_id = d.id)")
        .bind(&a)
        .bind(&b)
        .bind(gid)
        .fetch_all(&mut *db)
        .await?;
    let compatible = devices.iter().all(|(_, version)| *version >= 2);
    let mut rows: Vec<String> = devices.into_iter().map(|(id, _)| id).collect();
    if compatible && sqlx::query("SELECT 1 FROM e2ee_leaves l LEFT JOIN e2ee_devices d ON d.id=l.device_id WHERE l.group_id=$1 AND l.kind='device' AND COALESCE(d.cert_versions,1)<2 LIMIT 1")
        .bind(gid).fetch_optional(&mut *db).await?.is_none() {
        rows.extend(super::application::dm_devices(db,gid,now).await?);
    }
    if compliance {
        let member: Option<String> = sqlx::query_scalar("SELECT id FROM e2ee_devices WHERE kind = 'compliance' AND state = 'active' ORDER BY created_at DESC, id LIMIT 1")
            .fetch_optional(&mut *db)
            .await?;
        rows.extend(member);
    }
    Ok(Some(rows.into_iter().collect()))
}

/// The live groups that hold, or should hold, devices of `user`.
async fn groups_of(db: &Db, user: &str) -> sqlx::Result<Vec<String>> {
    sqlx::query_scalar("SELECT g.id FROM e2ee_groups g JOIN e2ee_spaces s ON s.id = g.space_id JOIN dms d ON d.id = s.dm_id WHERE (d.user_a = $1 OR d.user_b = $1) AND g.state = 'live'")
        .bind(user)
        .fetch_all(db)
        .await
}

/// Writes the pending rows that bring `gid` to its target: an Add for each target device
/// without a leaf, a removal for each leaf whose device left the target. A removal is a
/// security one unless its device's revoke reason is a housekeeping one; housekeeping removals
/// fall due one batch period after the group's last.
async fn diff(state: &AppState, gid: &str, now: i64) -> Result<(), ApiError> {
    let db = &state.db;
    let Some(target) = target(&mut *db.acquire().await?, gid, now).await? else {
        return Ok(());
    };
    let leaves: Vec<(String, String)> = sqlx::query_as(
        "SELECT l.device_id, COALESCE(d.revoked_reason, '') FROM e2ee_leaves l LEFT JOIN e2ee_devices d ON d.id = l.device_id WHERE l.group_id = $1",
    )
    .bind(gid)
    .fetch_all(db)
    .await?;
    let left: HashSet<String> =
        sqlx::query_scalar("SELECT device_id FROM e2ee_left WHERE group_id = $1")
            .bind(gid)
            .fetch_all(db)
            .await?
            .into_iter()
            .collect();
    let pending: Vec<(String, String)> =
        sqlx::query_as("SELECT device_id, op FROM e2ee_pending WHERE group_id = $1")
            .bind(gid)
            .fetch_all(db)
            .await?;
    let held: HashSet<&str> = leaves.iter().map(|(d, _)| d.as_str()).collect();
    let housekeeping_at: i64 =
        sqlx::query_scalar("SELECT last_housekeeping_at FROM e2ee_groups WHERE id = $1")
            .bind(gid)
            .fetch_one(db)
            .await?;
    let batch = i64::from(state.limits.e2ee_remove_batch_secs);
    let mut tx = db.begin().await?;
    let mut outstanding = HashSet::new();
    for (device, op) in pending {
        if op == "add" && !target.contains(&device) {
            sqlx::query("DELETE FROM e2ee_pending WHERE group_id=$1 AND device_id=$2 AND op='add'")
                .bind(gid)
                .bind(device)
                .execute(&mut *tx)
                .await?;
        } else {
            outstanding.insert(device);
        }
    }
    for device in &target {
        if !held.contains(device.as_str()) && !outstanding.contains(device) {
            sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, due_at, created_at) VALUES($1, $2, 'add', 1, 'roster', $3, $3) ON CONFLICT(group_id, device_id) DO NOTHING")
                .bind(gid)
                .bind(device)
                .bind(now)
                .execute(&mut *tx)
                .await?;
        }
    }
    for (device, reason) in &leaves {
        if target.contains(device) || outstanding.contains(device) {
            continue;
        }
        let reason = match left.contains(device) {
            true => "left",
            false => reason.as_str(),
        };
        let housekeeping = HOUSEKEEPING.contains(&reason);
        let due = match housekeeping {
            true => now.max(housekeeping_at + batch),
            false => now,
        };
        let why = match reason {
            "" => "roster",
            other => other,
        };
        sqlx::query("INSERT INTO e2ee_pending(group_id, device_id, op, urgent, reason, due_at, created_at) VALUES($1, $2, 'remove', $3, $4, $5, $6) ON CONFLICT(group_id, device_id) DO NOTHING")
            .bind(gid)
            .bind(device)
            .bind(i64::from(!housekeeping))
            .bind(why)
            .bind(due)
            .bind(now)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// A due pending row.
struct Due {
    device: String,
    op: String,
    urgent: bool,
}

/// Issues proposals for the due rows of `gid` at its current epoch: an Add takes a KeyPackage of
/// the device that outlives the kept log by a week (single-use first, else its last-resort one,
/// which stays), a removal names the device's leaf. A proposal is logged only when the same
/// transaction claims its row for the epoch the group is still at, so copies never issue twice.
/// No Adds or housekeeping removals while a resync holds the group; no Adds past
/// `E2EE_MAX_GROUP_LEAVES`; nothing for a group of an older suite. Returns the handshake ids it
/// logged.
pub async fn issue(state: &AppState, gid: &str, now: i64) -> Result<Vec<i64>, ApiError> {
    let db = &state.db;
    let Some(group) = group_row(db, gid).await? else {
        return Ok(Vec::new());
    };
    if group.state != "live" || group.request_kind.is_some() {
        return Ok(Vec::new());
    }
    let held = crate::e2ee::holds::Holds::shared().held(gid, tokio::time::Instant::now());
    let due = sqlx::query("SELECT device_id, op, urgent FROM e2ee_pending WHERE group_id = $1 AND proposal_ref IS NULL AND due_at <= $2 ORDER BY created_at, device_id")
        .bind(gid)
        .bind(now)
        .fetch_all(db)
        .await?
        .iter()
        .map(|r| -> sqlx::Result<Due> {
            Ok(Due {
                device: r.try_get(0)?,
                op: r.try_get(1)?,
                urgent: r.try_get::<i64, _>(2)? != 0,
            })
        })
        .collect::<sqlx::Result<Vec<_>>>()?;
    if due.is_empty() {
        return Ok(Vec::new());
    }
    let keys = crate::e2ee::ds_keys(db).await?;
    // A group of an older suite takes no proposal of the service's: reading it closes it.
    let Some((epoch, view)) = Views::shared().usable(db, gid).await? else {
        return Ok(Vec::new());
    };
    let issued_adds: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM e2ee_pending WHERE group_id = $1 AND op = 'add' AND proposal_ref IS NOT NULL AND epoch = $2")
        .bind(gid)
        .bind(epoch)
        .fetch_one(db)
        .await?;
    let mut room = i64::from(state.limits.e2ee_max_group_leaves) - group.leaves - issued_adds;
    let floor = usable_after(&state.limits, now);
    let mut logged = Vec::new();
    for Due { device, op, urgent } in due {
        let made = match op.as_str() {
            "add" => {
                if held || room <= 0 {
                    continue;
                }
                let kp = sqlx::query("SELECT k.ref, k.data FROM e2ee_keypackages k WHERE k.device_id = $1 AND (k.last_resort = 1 OR k.expires_at > $2) AND k.expires_at > $3 AND NOT EXISTS(SELECT 1 FROM e2ee_pending p WHERE p.kp_ref = k.ref) ORDER BY k.last_resort, k.expires_at LIMIT 1")
                    .bind(&device)
                    .bind(floor)
                    .bind(now)
                    .fetch_optional(db)
                    .await?;
                let Some(kp) = kp else {
                    continue;
                };
                let data: Vec<u8> = kp.try_get(1)?;
                // A KeyPackage of another ciphersuite can join no group made now: it is used up
                // here, so the device's next one is tried and the device tops up.
                if !rchat_e2ee::ds::current_key_package(&data) {
                    let kp_ref: String = kp.try_get(0)?;
                    sqlx::query("DELETE FROM e2ee_keypackages WHERE device_id = $1 AND ref = $2")
                        .bind(&device)
                        .bind(&kp_ref)
                        .execute(db)
                        .await?;
                    continue;
                }
                let Ok((proposed, kp_ref)) = view.add_proposal(&data, &keys.signer) else {
                    continue;
                };
                room -= 1;
                (proposed, Some(hex::encode(kp_ref)))
            }
            _ => {
                if held && !urgent {
                    continue;
                }
                let leaf: Option<i64> = sqlx::query_scalar(
                    "SELECT leaf FROM e2ee_leaves WHERE group_id = $1 AND device_id = $2",
                )
                .bind(gid)
                .bind(&device)
                .fetch_optional(db)
                .await?;
                let Some(Ok(leaf)) = leaf.map(u32::try_from) else {
                    sqlx::query("DELETE FROM e2ee_pending WHERE group_id = $1 AND device_id = $2 AND proposal_ref IS NULL")
                        .bind(gid)
                        .bind(&device)
                        .execute(db)
                        .await?;
                    continue;
                };
                let Ok(proposed) = view.remove_proposal(leaf, &keys.signer) else {
                    continue;
                };
                (proposed, None)
            }
        };
        let (proposed, kp_ref) = made;
        let r#ref = hex::encode(&proposed.r#ref);
        let mut tx = db.begin().await?;
        let claimed = sqlx::query("UPDATE e2ee_pending SET proposal_ref = $3, kp_ref = $4, epoch = $5 WHERE group_id = $1 AND device_id = $2 AND proposal_ref IS NULL AND EXISTS(SELECT 1 FROM e2ee_groups g WHERE g.id = $1 AND g.epoch = $5 AND g.state = 'live' AND g.request_kind IS NULL)")
            .bind(gid)
            .bind(&device)
            .bind(&r#ref)
            .bind(kp_ref)
            .bind(epoch)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        if claimed != 1 {
            continue;
        }
        let id = log::append(
            &mut tx,
            gid,
            epoch,
            "proposal",
            log::DS,
            Some(&r#ref),
            &proposed.message,
            now,
        )
        .await?;
        tx.commit().await?;
        crate::api::e2ee::groups::announce(state, gid, id, epoch, "proposal", &proposed.message)
            .await;
        logged.push(id);
    }
    Ok(logged)
}

/// Brings the groups `change` touches to their targets and issues what is due.
pub async fn changed(state: &AppState, change: Change<'_>) -> Result<(), ApiError> {
    let now = state.clock.unix();
    let groups = match change {
        Change::Device { user } => groups_of(&state.db, user).await?,
        Change::Group { gid } => vec![gid.to_string()],
    };
    for gid in groups {
        diff(state, &gid, now).await?;
        issue(state, &gid, now).await?;
        crate::e2ee::committer::request(state, &gid, None, None).await?;
    }
    Ok(())
}

/// The KeyPackages the Adds among `refs` consumed: single-use ones go once the commit holding
/// them is accepted.
pub async fn consume(conn: &mut AnyConnection, gid: &str, refs: &[String]) -> sqlx::Result<()> {
    for r in refs {
        sqlx::query("DELETE FROM e2ee_keypackages WHERE last_resort = 0 AND ref IN (SELECT kp_ref FROM e2ee_pending WHERE group_id = $1 AND proposal_ref = $2 AND kp_ref IS NOT NULL)")
            .bind(gid)
            .bind(r)
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// One reconcile pass: up to `SWEEP_GROUPS` live groups with leaves, after `after` in id order,
/// brought to their targets with what is due issued. Returns the last group it looked at, or
/// `None` when it reached the end.
pub async fn sweep(state: &AppState, after: &str) -> Result<Option<String>, ApiError> {
    let groups: Vec<String> = sqlx::query_scalar("SELECT id FROM e2ee_groups WHERE state = 'live' AND leaves > 0 AND id > $1 ORDER BY id LIMIT $2")
        .bind(after)
        .bind(SWEEP_GROUPS)
        .fetch_all(&state.db)
        .await?;
    for gid in &groups {
        if let Err(e) = changed(state, Change::Group { gid }).await {
            tracing::warn!("an encryption group could not be reconciled: {}", e.error());
        }
    }
    Ok(match groups.len() as i64 == SWEEP_GROUPS {
        true => groups.last().cloned(),
        false => None,
    })
}
