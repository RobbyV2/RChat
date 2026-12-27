//! A job advances its UID cursor in the transaction that changes memberships.
//! A restart or failed transaction can safely retry a chunk. A newer assignment
//! supersedes old work, and a username claimed again cannot inherit a move.
use super::*;
use crate::api::{
    audit, instance_audit,
    onboarding::members::{Joining, enter},
    servers,
};
use crate::fed::rooms::{admission, frozen};
use crate::ws::WsEvent;

#[derive(Default)]
struct Batch {
    joins: Vec<String>,
    leaves: Vec<String>,
}

const CHUNK: i64 = rchat_access_policy::decide::CHUNK as i64;

#[derive(Default, Deserialize, Serialize)]
pub(super) struct Skips(BTreeMap<String, i64>);

impl Skips {
    fn add(&mut self, reason: &str, count: i64) {
        *self.0.entry(reason.to_string()).or_default() += count;
    }

    fn encode(&self) -> Option<String> {
        (!self.0.is_empty()).then(|| json!(self).to_string())
    }

    pub(super) fn summary(raw: String) -> String {
        let Ok(counts) = serde_json::from_str::<Self>(&raw) else {
            return raw;
        };
        counts
            .0
            .into_iter()
            .map(|(reason, n)| format!("{reason} ({n})"))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

// A refused shared membership counts as a skip. Database failures still
// abort the entire chunk so the job can retry from its previous cursor.
fn membership<T>(shared: bool, result: Result<Option<T>, ApiError>) -> Result<Option<T>, ApiError> {
    match result {
        Err(e) if shared && e.status().is_client_error() => Ok(None),
        result => result,
    }
}

/// A move's snapshot can outlive any account in it. Never look it up by the
/// old name. A successful individual change also advances the policy revision.
async fn move_chunk(
    conn: &mut AnyConnection,
    job: &sqlx::any::AnyRow,
    after: i64,
    skips: &mut Skips,
    now: i64,
) -> Result<Vec<(i64, Option<String>)>, ApiError> {
    let id: i64 = job.try_get("id")?;
    let target: i64 = job.try_get("target_profile")?;
    let actor: Option<String> = job.try_get("actor")?;
    let Some(actor) = sqlx::query_scalar::<_, String>(
        "SELECT username FROM users WHERE username=$1 AND is_site_admin=1
            AND suspended_at IS NULL AND password_hash<>'!purging'",
    )
    .bind(actor)
    .fetch_optional(&mut *conn)
    .await?
    else {
        sqlx::query("UPDATE profile_jobs SET status='failed',finished_at=$2,note='The administrator who requested this move is no longer active.' WHERE id=$1")
            .bind(id).bind(now).execute(&mut *conn).await?;
        return Ok(vec![]);
    };
    let keep = job.try_get::<i64, _>("keep_current")? != 0;
    let Some(default) = sqlx::query_scalar::<_, i64>(
        "SELECT is_default FROM profiles WHERE id=$1 AND archived_at IS NULL",
    )
    .bind(target)
    .fetch_optional(&mut *conn)
    .await?
    else {
        sqlx::query("UPDATE profile_jobs SET status='failed',finished_at=$2,note='The destination profile is no longer active.' WHERE id=$1")
            .bind(id).bind(now).execute(&mut *conn).await?;
        return Ok(vec![]);
    };
    let profile = (default == 0).then_some(target);
    let snapshot=sqlx::query_as::<_,(i64,i64)>(
        "SELECT uid,policy_rev FROM profile_job_targets WHERE job_id=$1 AND uid>$2 ORDER BY uid LIMIT $3"
    ).bind(id).bind(after).bind(CHUNK).fetch_all(&mut *conn).await?;
    let mut accounts = Vec::with_capacity(snapshot.len());
    for (uid, rev) in snapshot {
        let old = sqlx::query_scalar::<_, Option<i64>>("SELECT profile_id FROM users WHERE uid=$1")
            .bind(uid)
            .fetch_optional(&mut *conn)
            .await?;
        let name=sqlx::query_scalar::<_,String>(
            "UPDATE users SET profile_id=$3,profile_source='site',policy_rev=policy_rev+1
             WHERE uid=$1 AND policy_rev=$2 AND password_hash<>'!purging' AND is_site_admin=0 AND policy_locked=0
             AND NOT EXISTS(SELECT 1 FROM profile_job_targets t WHERE t.uid=$1 AND t.job_id>$4)
             RETURNING username"
        ).bind(uid).bind(rev).bind(profile).bind(id).fetch_optional(&mut *conn).await?;
        if let Some(name) = &name {
            instance_audit::record_in(conn,&actor,"profile.assign",Some(name),
                json!({"job":id,"uid":uid,"from":old.flatten(),"to":profile,"source":"site","keep_current":keep}),now).await?;
        } else {
            skips.add("Administrators, locked or changed accounts", 1);
        }
        accounts.push((uid, name));
    }
    Ok(accounts)
}

/// Apply a bounded group of assignments. Database serialization is necessary
/// even when the bus has granted this process a lease.
pub(crate) async fn run_due(state: &AppState) -> Result<(), ApiError> {
    // Keep an idle worker out of the signing key store and the write queue.
    if sqlx::query("SELECT 1 FROM profile_jobs WHERE status='running' LIMIT 1")
        .fetch_optional(&db::writer(&state.db))
        .await?
        .is_none()
    {
        return Ok(());
    }
    let settings = Settings::cached(&state.db).await;
    let defaults = super::super::policy::Policy::cached(&state.db).await;
    let sealer = crate::crypt::secrets::Sealer::of(&state.db).await?;
    let mut tx = db::begin_write(&state.db).await?;
    requirements::hold_site_admins(&mut tx).await?;
    lock_profiles(&mut tx).await?;
    let Some(job) = sqlx::query(
        "SELECT id,profile_id,uid,keep_current,cursor,target_profile,actor,kind,note,server
        FROM profile_jobs WHERE status='running' AND kind IN ('apply','move','join') ORDER BY id LIMIT 1",
    )
    .fetch_optional(&mut *tx)
    .await?
    else {
        tx.commit().await?;
        return Ok(());
    };
    let id: i64 = job.try_get(0)?;
    let profile: Option<i64> = job.try_get(1)?;
    let uid: Option<i64> = job.try_get(2)?;
    let keep = job.try_get::<i64, _>(3)? != 0;
    let after = job.try_get::<String, _>(4)?.parse::<i64>().unwrap_or(0);
    let now = state.clock.unix();
    let mut skips: Skips = job
        .try_get::<Option<String>, _>("note")?
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let kind = job.try_get::<String, _>("kind")?;
    let moving = kind == "move";
    let batch_job = moving || profile.is_some();
    let accounts = if moving {
        move_chunk(&mut tx, &job, after, &mut skips, now).await?
    } else {
        sqlx::query_as::<_,(i64,Option<String>)>(
            "SELECT u.uid,u.username FROM users u WHERE u.uid>$1 AND u.password_hash<>'!purging'
               AND (u.uid=$2 OR (CAST($2 AS BIGINT) IS NULL AND (u.profile_id=$3 OR (u.profile_id IS NULL AND EXISTS(SELECT 1 FROM profiles WHERE id=$3 AND is_default=1)))))
               AND NOT EXISTS(SELECT 1 FROM profile_jobs j WHERE j.id>$4 AND j.uid=u.uid AND j.kind='apply')
             ORDER BY u.uid LIMIT $5"
        ).bind(after).bind(uid).bind(profile).bind(id).bind(CHUNK).fetch_all(&mut *tx).await?
    };
    let mut groups = BTreeMap::<String, Batch>::new();
    let mut rosters = BTreeMap::<String, Batch>::new();
    let mut affected = BTreeSet::new();
    let mut changes = vec![];
    let mut announced = vec![];
    for (uid, name) in &accounts {
        let Some(name) = name else { continue };
        servers::lock_account(&mut tx, name).await?;
        let Some(admin)=sqlx::query_scalar::<_,i64>("SELECT is_site_admin FROM users WHERE username=$1 AND uid=$2 AND password_hash<>'!purging'")
            .bind(name)
            .bind(uid)
            .fetch_optional(&mut *tx)
            .await? else {continue};
        if batch_job {
            changes.push(requirements::changed(&mut tx, &settings, name, now).await?);
        }
        let stored = layers(&mut tx, name, None).await?;
        let mut options = site(&settings, Some(&state.limits));
        options
            .settings
            .insert("default_servers".into(), json!(defaults.default_servers));
        let effective = stored.resolve(options, &account(*uid, admin != 0));
        let mut memberships = Servers::new();
        let mut owned = Servers::new();
        let rows=sqlx::query("SELECT m.server,s.creator FROM members m JOIN servers s ON s.name=m.server WHERE m.username=$1")
            .bind(name).fetch_all(&mut *tx).await?;
        for r in rows {
            let key: String = r.try_get(0)?;
            if r.try_get::<Option<String>, _>(1)?.as_ref() == Some(name) {
                owned.insert(key.clone());
            }
            memberships.insert(key);
        }
        if kind == "join" {
            // A signup may also have a code-only server outside auto-join.
            // Recheck the current list and the exact sharing before signing.
            let room: String = job.try_get("server")?;
            match admission::initial_server(&mut tx, &room).await? {
                Some(key) if memberships.contains(&key) => {}
                Some(key) if effective.can_read(&key, false) => {
                    groups.entry(key).or_default().joins.push(name.clone());
                }
                _ => skips.add("Shared server unavailable", 1),
            }
            continue;
        }
        let plan = effective.changes(&memberships, &Servers::new(), &owned, keep);
        if plan.held {
            skips.add("Removals held due to unreadable rules", 1);
        }
        for key in plan.leave {
            groups.entry(key).or_default().leaves.push(name.clone());
        }
        for key in plan.join {
            groups.entry(key).or_default().joins.push(name.clone());
        }
    }
    for server in groups.keys() {
        db::lock_server(&mut tx, server).await?;
    }
    // Release old memberships first so a move at the cap can replace the old server.
    for (server, batch) in &groups {
        if batch.leaves.is_empty() {
            continue;
        }
        let shared = frozen(&mut tx, server).await?;
        let mut removed = 0;
        let mut sample = vec![];
        let owner =
            sqlx::query_scalar::<_, Option<String>>("SELECT creator FROM servers WHERE name=$1")
                .bind(server)
                .fetch_optional(&mut *tx)
                .await?
                .flatten();
        for name in &batch.leaves {
            if owner.as_ref() == Some(name) {
                continue;
            }
            let action = shared.then_some(admission::Managed::Leave);
            let left = admission::managed(state, &mut tx, server, name, action, async |conn| {
                Ok(servers::end_profile_membership(conn, server, name, now)
                    .await?
                    .then_some(()))
            })
            .await;
            if membership(shared, left)?.is_some() {
                removed += 1;
                if sample.len() < 20 {
                    sample.push(name);
                }
                if batch_job {
                    affected.insert(name.as_str());
                    rosters
                        .entry(server.clone())
                        .or_default()
                        .leaves
                        .push(name.clone());
                } else {
                    changes.push(WsEvent::MemberLeft {
                        server: server.clone(),
                        username: name.clone(),
                    });
                }
            } else if shared {
                skips.add("Shared server departure unavailable", 1);
            }
        }
        if removed > 0 {
            db::shift_member_count(&mut tx, server, -removed).await?;
            audit::profile_members(&mut tx, server, false, removed).await?;
            instance_audit::record_system(
                &mut tx,
                "profile.leave",
                Some(server),
                json!({"job":id,"count":removed,"accounts":sample}),
                now,
            )
            .await?;
        }
    }
    for (server, batch) in &groups {
        let mut added = 0;
        let mut sample = vec![];
        if batch.joins.is_empty() {
            continue;
        }
        let shared = frozen(&mut tx, server).await?;
        let Some((count,creator))=sqlx::query_as::<_,(i64,Option<String>)>("SELECT member_count,creator FROM servers WHERE name=$1 AND COALESCE(password_hash,'')<>'!purging'")
            .bind(server).fetch_optional(&mut *tx).await? else{skips.add("Server unavailable",batch.joins.len() as i64);continue;};
        for name in &batch.joins {
            let cap = state.limits.server_members_max;
            if cap > 0 && count + added >= cap {
                skips.add("Server full", 1);
                continue;
            }
            if !servers::account_has_room(&mut tx, &state.limits, name).await? {
                skips.add("Account membership limit", 1);
                continue;
            }
            let action = shared.then_some(admission::Managed::Join(&sealer));
            let joined = admission::managed(state, &mut tx, server, name, action, async |conn| {
                let result = sqlx::query(
                    "INSERT INTO members(server,username,joined_at,joined_kind,joined_via)
                     SELECT $1,$2,$3,'instance',NULL WHERE NOT EXISTS(
                        SELECT 1 FROM server_bans WHERE server=$1 AND username=$2
                        AND (expires_at IS NULL OR expires_at>$3))
                     ON CONFLICT(server,username) DO NOTHING",
                )
                .bind(server)
                .bind(name)
                .bind(now)
                .execute(&mut *conn)
                .await?;
                if result.rows_affected() == 0 {
                    return Ok(None);
                }
                let gate = enter(
                    &state.db,
                    conn,
                    &settings,
                    server,
                    name,
                    Joining::Asked(None),
                    now,
                )
                .await?;
                crate::automations::members::joined(conn, server, name, "managed", gate).await?;
                Ok(Some(gate))
            })
            .await;
            let Some(gate) = membership(shared, joined)? else {
                skips.add("Membership unavailable", 1);
                continue;
            };
            added += 1;
            if sample.len() < 20 {
                sample.push(name);
            }
            if batch_job {
                affected.insert(name.as_str());
                if gate == rchat_automation::onboarding::Gate::In {
                    rosters
                        .entry(server.clone())
                        .or_default()
                        .joins
                        .push(name.clone());
                }
            } else if gate == rchat_automation::onboarding::Gate::In {
                announced.push((server.clone(), creator.clone(), name.clone()));
            }
        }
        if added > 0 {
            db::shift_member_count(&mut tx, server, added).await?;
            audit::profile_members(&mut tx, server, true, added).await?;
            instance_audit::record_system(
                &mut tx,
                "profile.join",
                Some(server),
                json!({"job":id,"count":added,"accounts":sample}),
                now,
            )
            .await?;
        }
    }
    let finished = accounts.len() < rchat_access_policy::decide::CHUNK;
    let cursor = accounts.last().map_or(after, |a| a.0).to_string();
    sqlx::query(
        "UPDATE profile_jobs SET cursor=$2,done=done+$3,skipped=$4,status=$5,
        finished_at=$6,note=$7 WHERE id=$1 AND status='running'",
    )
    .bind(id)
    .bind(cursor)
    .bind(accounts.len() as i64)
    .bind(skips.0.values().sum::<i64>())
    .bind(if finished { "done" } else { "running" })
    .bind(finished.then_some(now))
    .bind(skips.encode())
    .execute(&mut *tx)
    .await?;
    if moving && finished {
        sqlx::query("DELETE FROM profile_job_targets WHERE job_id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    // A move invalidates even a member with no joins or leaves. A profile
    // application only needs a second, targeted refresh for changed memberships.
    for (uid, name) in &accounts {
        if let Some(name) = name
            && (moving || affected.contains(name.as_str()))
        {
            state.hub.broadcast(events::account(*uid, name));
        }
    }
    for (server, batch) in rosters {
        state
            .hub
            .broadcast(bulk::members_changed(server, batch.joins, batch.leaves));
    }
    for change in changes {
        state.hub.broadcast(change);
    }
    for (server, creator, username) in announced {
        servers::announce_join(state, &server, creator.as_deref(), &username, None).await?;
    }
    Ok(())
}
