//! Role memory: with a server's "Give back roles when people rejoin" on, the roles a member held
//! when they left are kept `ROLE_MEMORY_DAYS` (a kick, a ban or the end of a managed membership
//! keeps nothing), and given back when they are let in again, while the setting's owner still
//! manages admins and automations: those the owner may still hand out (below their rank, within
//! their bits) and that a member may get by their own act (`grants::self_service`), so a role with
//! permissions never comes back on its own. A role given back is the member's own act: its
//! `role_added` answers to them.

use rchat_automation::grants::self_service;
use rchat_perms::Mask;
use rchat_perms::hier::{self, Actor};
use rchat_perms::masks::MGMT;
use rchat_perms::rules::HOSTED;
use sqlx::{AnyConnection, Row};

use crate::api::access::perms::Perm;
use crate::api::access::{plain_member_perms_in, ranks};

/// How long the roles of a member who left are kept.
pub const ROLE_MEMORY_DAYS: i64 = 30;

/// Who turned role memory on in `server`, `None` while it is off.
pub async fn owner_of(conn: &mut AnyConnection, server: &str) -> sqlx::Result<Option<String>> {
    Ok(
        sqlx::query("SELECT role_memory_by FROM servers WHERE name = $1")
            .bind(server)
            .fetch_optional(&mut *conn)
            .await?
            .map(|r| r.try_get::<Option<String>, _>(0))
            .transpose()?
            .flatten(),
    )
}

/// Keeps the roles member `username` holds in `server` at `at`, as their membership ends, while
/// role memory is on. Call before their roles go.
pub async fn remember(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    at: i64,
) -> sqlx::Result<()> {
    if owner_of(&mut *conn, server).await?.is_none() {
        return Ok(());
    }
    let member = sqlx::query(crate::api::access::stored::MEMBER)
        .bind(server)
        .bind(username)
        .fetch_optional(&mut *conn)
        .await?
        .is_some();
    if !member {
        return Ok(());
    }
    let roles: Vec<i64> = sqlx::query(
        "SELECT role_id FROM user_roles WHERE server = $1 AND username = $2 ORDER BY role_id",
    )
    .bind(server)
    .bind(username)
    .fetch_all(&mut *conn)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<sqlx::Result<_>>()?;
    if roles.is_empty() {
        sqlx::query("DELETE FROM role_memory WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(username)
            .execute(&mut *conn)
            .await?;
        return Ok(());
    }
    let kept = serde_json::to_string(&roles).unwrap_or_else(|_| "[]".to_string());
    sqlx::query("INSERT INTO role_memory(server, username, roles, left_at) VALUES($1, $2, $3, $4) ON CONFLICT(server, username) DO UPDATE SET roles = excluded.roles, left_at = excluded.left_at")
        .bind(server)
        .bind(username)
        .bind(kept)
        .bind(at)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Drops what was kept for `username` in `server`: their membership ended other than by leaving.
pub async fn forget(conn: &mut AnyConnection, server: &str, username: &str) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM role_memory WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(username)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Gives `username` back the roles kept when they left `server`, as they are let in at `at`:
/// those the setting's owner may still hand out and that a member may get by their own act. The
/// kept roles go either way. Answers the roles given.
pub async fn restore(
    conn: &mut AnyConnection,
    server: &str,
    username: &str,
    at: i64,
) -> sqlx::Result<Vec<i64>> {
    let row =
        sqlx::query("SELECT roles, left_at FROM role_memory WHERE server = $1 AND username = $2")
            .bind(server)
            .bind(username)
            .fetch_optional(&mut *conn)
            .await?;
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    if crate::fed::rooms::frozen(conn, server).await? {
        return Ok(Vec::new());
    }
    sqlx::query("DELETE FROM role_memory WHERE server = $1 AND username = $2")
        .bind(server)
        .bind(username)
        .execute(&mut *conn)
        .await?;
    let (kept, left_at): (String, i64) = (row.try_get(0)?, row.try_get(1)?);
    if left_at < at - ROLE_MEMORY_DAYS * 86_400 {
        return Ok(Vec::new());
    }
    let Some(owner) = owner_of(&mut *conn, server).await? else {
        return Ok(Vec::new());
    };
    let member: bool = sqlx::query(crate::api::access::stored::MEMBER)
        .bind(server)
        .bind(&owner)
        .fetch_optional(&mut *conn)
        .await?
        .is_some();
    if !member {
        return Ok(Vec::new());
    }
    let giver = Actor {
        rank: ranks::rank_in(&mut *conn, server, &owner).await?,
        bits: plain_member_perms_in(&mut *conn, server, &owner).await? as Mask,
    };
    let setting = Perm::ManageAdmins as Mask | Perm::ManageAutomations as Mask;
    if giver.bits & setting != setting {
        return Ok(Vec::new());
    }
    let guard = ranks::guard_in(&mut *conn, server).await?;
    let mut given = Vec::new();
    for id in crate::stored::parse::<Vec<i64>>(&kept).unwrap_or_default() {
        let Some(role) =
            sqlx::query("SELECT position, perms FROM roles WHERE id = $1 AND server = $2")
                .bind(id)
                .bind(server)
                .fetch_optional(&mut *conn)
                .await?
        else {
            continue;
        };
        let (position, perms): (i64, i64) = (role.try_get(0)?, role.try_get(1)?);
        let bits = perms as Mask;
        let rank = ranks::role_rank(position, id);
        if !hier::may_assign(&giver, &rank, guard, bits & MGMT, true, None, &HOSTED)
            || self_service(bits, false, giver.bits).is_some()
        {
            continue;
        }
        let added = sqlx::query("INSERT INTO user_roles(server, username, role_id) VALUES($1, $2, $3) ON CONFLICT DO NOTHING")
            .bind(server)
            .bind(username)
            .bind(id)
            .execute(&mut *conn)
            .await?
            .rows_affected();
        if added > 0 {
            super::members::role(conn, server, username, id, true, None).await?;
            given.push(id);
        }
    }
    Ok(given)
}
