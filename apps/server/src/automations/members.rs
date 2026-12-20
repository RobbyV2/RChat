//! The member and role producers: joins, admissions, leaves and role changes, each queued on the
//! change's transaction, and the owner checks that pause or resume the automations of a member
//! whose rights changed.

use rchat_automation::eval::Id;
use rchat_automation::onboarding::Gate;
use sqlx::{AnyConnection, Row};

use super::exec::queue_owner_checks;
use super::produce::{Event, join, later, nonce};

/// A member joined: `member_joined` (and `join_rate`), and `member_admitted` when they are in at
/// once.
pub async fn joined(
    conn: &mut AnyConnection,
    server: &str,
    member: &str,
    via: &str,
    gate: Gate,
) -> sqlx::Result<()> {
    later(conn, server, &join(member, via)).await?;
    if gate == Gate::In {
        admitted(conn, server, member).await?;
    }
    queue_owner_checks(conn, server, member).await?;
    Ok(())
}

/// A member was let in: the roles role memory kept for them come back first.
pub async fn admitted(conn: &mut AnyConnection, server: &str, member: &str) -> sqlx::Result<()> {
    let at = crate::db::db_now(&mut *conn).await?;
    super::memory::restore(&mut *conn, server, member, at).await?;
    let ev = Event::new("member_admitted", format!("{member}:{}", nonce())).about(member);
    later(conn, server, &ev).await?;
    queue_owner_checks(conn, server, member).await?;
    Ok(())
}

/// How a membership ended: the member left, or someone kicked or banned them.
#[derive(Clone, Copy, Debug)]
pub enum Left<'a> {
    Leave,
    Kick(&'a str),
    Ban(&'a str),
    /// Their single sign-on groups no longer hold the server.
    Managed,
}

/// A membership ended.
pub async fn left(
    conn: &mut AnyConnection,
    server: &str,
    member: &str,
    how: Left<'_>,
) -> sqlx::Result<()> {
    let ev = Event::new("member_left", format!("{member}:{}", nonce()))
        .about(member)
        .with(|e| match how {
            Left::Leave | Left::Managed => {}
            Left::Kick(by) => {
                e.kicked = true;
                e.by = Some(by.to_string());
            }
            Left::Ban(by) => {
                e.banned = true;
                e.by = Some(by.to_string());
            }
        });
    later(conn, server, &ev).await?;
    queue_owner_checks(conn, server, member).await?;
    Ok(())
}

/// A role given to or taken from a member. `by` is who changed it, when not the member or the
/// server's own rules.
pub async fn role(
    conn: &mut AnyConnection,
    server: &str,
    member: &str,
    role: i64,
    added: bool,
    by: Option<&str>,
) -> sqlx::Result<()> {
    let kind = match added {
        true => "role_added",
        false => "role_removed",
    };
    let ev = Event::new(kind, format!("{member}:{role}:{}", nonce()))
        .about(member)
        .with(|e| {
            e.role = Some(Id::Num(role));
            e.by = by.map(str::to_string);
        });
    later(conn, server, &ev).await?;
    queue_owner_checks(conn, server, member).await?;
    Ok(())
}

/// The members of a role the change of its bits or its deletion reaches, read at most this many
/// at a time.
const HOLDERS_BATCH: i64 = 500;

/// Role `role` of `server` is about to be deleted: a `role_removed` for each member who holds it,
/// and owner checks for those who own automations. Call before the role's row goes.
pub async fn role_deleted(conn: &mut AnyConnection, server: &str, role: i64) -> sqlx::Result<()> {
    rights_of_holders(conn, server, role).await?;
    let mut after = String::new();
    loop {
        let names: Vec<String> = sqlx::query("SELECT username FROM user_roles WHERE server = $1 AND role_id = $2 AND username > $3 ORDER BY username LIMIT $4")
            .bind(server)
            .bind(role)
            .bind(&after)
            .bind(HOLDERS_BATCH)
            .fetch_all(&mut *conn)
            .await?
            .iter()
            .map(|r| r.try_get(0))
            .collect::<sqlx::Result<_>>()?;
        let Some(last) = names.last() else {
            return Ok(());
        };
        after = last.clone();
        for name in &names {
            let ev = Event::new("role_removed", format!("{name}:{role}:{}", nonce()))
                .about(name.as_str())
                .with(|e| e.role = Some(Id::Num(role)));
            if !later(conn, server, &ev).await? {
                return Ok(());
            }
        }
    }
}

/// The bits of role `role` changed: owner checks for the members who hold it and own
/// automations.
pub async fn rights_of_holders(
    conn: &mut AnyConnection,
    server: &str,
    role: i64,
) -> sqlx::Result<u64> {
    let now = crate::db::db_now(&mut *conn).await?;
    Ok(sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, due_at, created_at) SELECT a.server, a.owner, a.id, 'owner_check', $3, $3 FROM automations a JOIN user_roles u ON u.server = a.server AND u.username = a.owner WHERE a.server = $1 AND u.role_id = $2")
        .bind(server)
        .bind(role)
        .bind(now)
        .execute(&mut *conn)
        .await?
        .rows_affected())
}

/// The server-wide @everyone bits changed. Every automation owner in the server may have a
/// different effective standing now, so queue one owner check for each automation. The caller
/// keeps this on the same write transaction as the permission change.
pub async fn rights_of_everyone(conn: &mut AnyConnection, server: &str) -> sqlx::Result<u64> {
    let now = crate::db::db_now(&mut *conn).await?;
    Ok(sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, due_at, created_at) SELECT server, owner, id, 'owner_check', $2, $2 FROM automations WHERE server = $1")
        .bind(server)
        .bind(now)
        .execute(conn)
        .await?
        .rows_affected())
}

/// An account's identity protections changed. Its automations can live in many servers, so queue
/// checks across all of them on the caller's transaction.
pub async fn rights_of_account(conn: &mut AnyConnection, username: &str) -> sqlx::Result<u64> {
    let now = crate::db::db_now(&mut *conn).await?;
    Ok(sqlx::query("INSERT INTO automation_jobs(server, username, automation_id, kind, due_at, created_at) SELECT server, owner, id, 'owner_check', $2, $2 FROM automations WHERE owner = $1")
        .bind(username)
        .bind(now)
        .execute(conn)
        .await?
        .rows_affected())
}

/// A member's admin flag, direct bits or gate changed: owner checks for their automations.
pub async fn rights(conn: &mut AnyConnection, server: &str, member: &str) -> sqlx::Result<()> {
    queue_owner_checks(conn, server, member).await?;
    Ok(())
}
