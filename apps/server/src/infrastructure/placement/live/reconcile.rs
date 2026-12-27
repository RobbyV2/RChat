//! Compute the final group counts and all server moves before writing.
//! A swap between two groups is one move per server, regardless of file order.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::ensure;
use serde_json::json;
use sqlx::AnyConnection;

use super::{File, PlacementGroup, PlacementRealtime, groups, limits};
use crate::api::{instance_audit, placeholders};

type Existing = BTreeMap<String, groups::PlacementEntry>;

fn same_policy(a: &PlacementGroup, b: &PlacementGroup) -> bool {
    // The API preserves the order entered by an admin. Tag order is immaterial.
    let same_tags =
        |a: &[String], b: &[String]| a.len() == b.len() && a.iter().all(|tag| b.contains(tag));
    a.name == b.name
        && a.realtime == b.realtime
        && a.store == b.store
        && a.apps_db == b.apps_db
        && a.note == b.note
        && same_tags(&a.require, &b.require)
        && same_tags(&a.prefer, &b.prefer)
}

fn check_limits(file: &File, current: &Existing) -> anyhow::Result<()> {
    let mut total = file.groups.len();
    let mut own = file
        .groups
        .values()
        .filter(|g| g.realtime == PlacementRealtime::Own)
        .count();
    // The unnamed groups, including ones released by this file, remain active.
    for (key, old) in current {
        if !file.groups.contains_key(key) {
            total += 1;
            own += usize::from(old.group.own());
        }
    }
    limits(total, own)
}

struct Move {
    server: String,
    from: Option<String>,
    to: Option<String>,
}

async fn moves(conn: &mut AnyConnection, file: &File) -> anyhow::Result<Vec<Move>> {
    let mut assigned = BTreeMap::new();
    let mut exact = BTreeSet::new();
    for (key, rule) in &file.groups {
        if let Some(servers) = &rule.servers {
            exact.insert(key.as_str());
            for server in servers {
                if let Some(prior) = assigned.insert(server.clone(), key.clone()) {
                    ensure!(
                        prior == *key,
                        "A server cannot belong to both placement groups {prior} and {key}."
                    );
                }
            }
        }
    }
    if exact.is_empty() {
        return Ok(Vec::new());
    }

    // Read only affected rows. The exact list may be empty. An incoming
    // server can already be in an unrelated group, which its audit must name.
    let mut prior = BTreeMap::new();
    let sql = format!(
        "SELECT server,group_key FROM placement_servers WHERE group_key IN ({})",
        placeholders(1, exact.len())
    );
    let mut q = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(sql));
    for key in exact {
        q = q.bind(key);
    }
    prior.extend(q.fetch_all(&mut *conn).await?);

    let incoming: Vec<_> = assigned
        .keys()
        .filter(|s| !prior.contains_key(*s))
        .collect();
    for batch in incoming.chunks(500) {
        let sql = format!(
            "SELECT server,group_key FROM placement_servers WHERE server IN ({})",
            placeholders(1, batch.len())
        );
        let mut q = sqlx::query_as::<_, (String, String)>(sqlx::AssertSqlSafe(sql));
        for server in batch {
            q = q.bind(server.as_str());
        }
        prior.extend(q.fetch_all(&mut *conn).await?);
    }
    let mut moves = Vec::new();
    for (server, to) in assigned {
        let from = prior.remove(&server);
        if from.as_ref() != Some(&to) {
            moves.push(Move {
                server,
                from,
                to: Some(to),
            });
        }
    }
    // Only exact-list rows can remain. Every incoming server was removed.
    moves.extend(prior.into_iter().map(|(server, from)| Move {
        server,
        from: Some(from),
        to: None,
    }));
    Ok(moves)
}

async fn write_policy(conn: &mut AnyConnection, g: &PlacementGroup) -> sqlx::Result<()> {
    // A configuration apply can also run at startup or from the CLI, where
    // there is no hub. Never replace an active reader's saved stream position.
    sqlx::query(
        "INSERT INTO placement_groups(key,name,realtime,required_tags,preferred_tags,store,apps_db,note,stream_start)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,'0-0')
         ON CONFLICT(key) DO UPDATE SET name=excluded.name,realtime=excluded.realtime,
         required_tags=excluded.required_tags,preferred_tags=excluded.preferred_tags,
         store=excluded.store,apps_db=excluded.apps_db,note=excluded.note")
        .bind(&g.key).bind(&g.name).bind(if g.own() { "own" } else { "shared" })
        .bind(g.require.join(",")).bind(g.prefer.join(","))
        .bind(g.store.as_deref()).bind(g.apps_db.as_deref()).bind(&g.note)
        .execute(conn).await?;
    Ok(())
}

async fn move_server(conn: &mut AnyConnection, change: Move, now: i64) -> anyhow::Result<()> {
    if let Some(key) = &change.to {
        sqlx::query("INSERT INTO placement_servers(server,group_key) VALUES($1,$2) ON CONFLICT(server) DO UPDATE SET group_key=excluded.group_key")
            .bind(&change.server).bind(key).execute(&mut *conn).await?;
    } else {
        sqlx::query("DELETE FROM placement_servers WHERE server=$1")
            .bind(&change.server)
            .execute(&mut *conn)
            .await?;
    }
    instance_audit::record_config(
        conn,
        "placement.move",
        Some(&change.server),
        json!({"from":change.from,"group":change.to}),
        now,
    )
    .await?;
    Ok(())
}

/// Caller holds the same site-admin lock as the admin endpoints. A check
/// executes all writes under a rollback. There are no external side effects.
pub(crate) async fn apply_file(
    conn: &mut AnyConnection,
    file: &File,
    now: i64,
) -> anyhow::Result<()> {
    file.validate()?;
    if file.groups.is_empty()
        && sqlx::query("SELECT group_key FROM placement_file_groups LIMIT 1")
            .fetch_optional(&mut *conn)
            .await?
            .is_none()
    {
        return Ok(());
    }
    let mut current: Existing = groups::read_groups(conn)
        .await?
        .into_iter()
        .map(|entry| (entry.group.key.clone(), entry))
        .collect();
    check_limits(file, &current)?;
    let moves = moves(conn, file).await?;
    let mut changed = !moves.is_empty();
    for (key, rule) in &file.groups {
        let group = rule.placement(key);
        let old = current.remove(key);
        let policy_changed = old.as_ref().is_none_or(|e| !same_policy(&group, &e.group));
        let exact = rule.servers.is_some();
        let pin_changed = old
            .as_ref()
            .is_none_or(|e| !e.locked || e.servers_locked != exact);
        if !policy_changed && !pin_changed {
            continue;
        }
        if policy_changed {
            write_policy(conn, &group).await?;
        }
        if pin_changed {
            sqlx::query(
                "INSERT INTO placement_file_groups(group_key,servers_locked) VALUES($1,$2)
                ON CONFLICT(group_key) DO UPDATE SET servers_locked=excluded.servers_locked",
            )
            .bind(key)
            .bind(i64::from(exact))
            .execute(&mut *conn)
            .await?;
        }
        let action = if old.is_none() {
            "placement.create"
        } else {
            "placement.update"
        };
        instance_audit::record_config(
            conn,
            action,
            Some(key),
            json!({
                "realtime":group.realtime,"locked":true,"servers_locked":exact
            }),
            now,
        )
        .await?;
        changed = true;
    }
    for (key, old) in current {
        if old.locked {
            sqlx::query("DELETE FROM placement_file_groups WHERE group_key=$1")
                .bind(&key)
                .execute(&mut *conn)
                .await?;
            instance_audit::record_config(
                conn,
                "placement.update",
                Some(&key),
                json!({
                    "locked":false,"servers_locked":false
                }),
                now,
            )
            .await?;
            changed = true;
        }
    }
    for change in moves {
        move_server(conn, change, now).await?;
    }
    if changed {
        sqlx::query(
            "INSERT INTO placement_revision(singleton,revision) VALUES(1,1)
            ON CONFLICT(singleton) DO UPDATE SET revision=placement_revision.revision+1",
        )
        .execute(conn)
        .await?;
    }
    Ok(())
}
