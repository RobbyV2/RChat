//! Role writes, each on a role whose version was locked in its server.

use sqlx::Row;

use crate::api::access::keys::ServerKey;
use crate::db::Db;

/// A role of one server, locked at the permissions and mention setting the change was decided
/// on. Only `lock_version` makes one.
pub(crate) struct LockedRole {
    server: String,
    id: i64,
}

impl LockedRole {
    pub(crate) fn server(&self) -> &str {
        &self.server
    }

    pub(crate) fn id(&self) -> i64 {
        self.id
    }
}

/// A text column of a role.
#[derive(Clone, Copy)]
pub(crate) enum Text {
    Name,
    Color,
}

/// An on or off column of a role.
#[derive(Clone, Copy)]
pub(crate) enum Flag {
    Mentionable,
    RequiresTotp,
    Hoist,
    ColorNames,
}

/// Locks role `id` of `server` while it still has the `authorized` permissions (and, when
/// given, the `mentionable` setting): the role with its name, color and mention setting, or
/// `None` when it changed or is not in the server.
pub(crate) async fn lock_version(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    id: i64,
    authorized: i64,
    mentionable: Option<bool>,
) -> sqlx::Result<Option<(LockedRole, String, String, bool)>> {
    let row = sqlx::query("UPDATE roles SET perms = perms WHERE server = $1 AND id = $2 AND perms = $3 AND ($4 = -1 OR mentionable = $4) RETURNING name, color, mentionable")
        .bind(server).bind(id).bind(authorized).bind(mentionable.map_or(-1,i64::from))
        .fetch_optional(conn).await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let role = LockedRole {
        server: server.name().to_string(),
        id,
    };
    Ok(Some((
        role,
        row.try_get(0)?,
        row.try_get(1)?,
        row.try_get::<i64, _>(2)? != 0,
    )))
}

pub(crate) async fn set_timer(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    timer: crate::api::disappearing::Timer,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE roles SET disappear_seconds = $1 WHERE id = $2")
        .bind(timer.seconds())
        .bind(role.id)
        .execute(conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_perms(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    bits: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE roles SET perms = $1 WHERE id = $2")
        .bind(bits)
        .bind(role.id)
        .execute(&mut *conn)
        .await?;
    crate::automations::members::rights_of_holders(conn, &role.server, role.id).await?;
    Ok(())
}

pub(crate) async fn set_text(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    column: Text,
    value: &str,
) -> sqlx::Result<()> {
    let sql = match column {
        Text::Name => "UPDATE roles SET name = $1 WHERE id = $2",
        Text::Color => "UPDATE roles SET color = $1 WHERE id = $2",
    };
    sqlx::query(sql)
        .bind(value)
        .bind(role.id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_icon(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    icon: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE roles SET icon = $1 WHERE id = $2")
        .bind(icon)
        .bind(role.id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) async fn set_flag(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    column: Flag,
    on: bool,
) -> sqlx::Result<()> {
    let sql = match column {
        Flag::RequiresTotp => "UPDATE roles SET requires_totp = $1 WHERE id = $2",
        Flag::Mentionable => "UPDATE roles SET mentionable = $1 WHERE id = $2",
        Flag::Hoist => "UPDATE roles SET hoist = $1 WHERE id = $2",
        Flag::ColorNames => "UPDATE roles SET color_names = $1 WHERE id = $2",
    };
    sqlx::query(sql)
        .bind(i64::from(on))
        .bind(role.id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Gives the role to `username`, `by` someone else when named. The number of rows added (0 when
/// they held it).
pub(crate) async fn assign(
    conn: &mut sqlx::AnyConnection,
    role: &LockedRole,
    username: &str,
    by: Option<&str>,
) -> sqlx::Result<u64> {
    let added = sqlx::query(
        "INSERT INTO user_roles(server, username, role_id) VALUES($1, $2, $3) ON CONFLICT(server, username, role_id) DO NOTHING",
    )
    .bind(&role.server)
    .bind(username)
    .bind(role.id)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    if added > 0 {
        crate::automations::members::role(conn, &role.server, username, role.id, true, by).await?;
    }
    Ok(added)
}

/// The id and name of the first role `username` holds in the server.
pub(crate) async fn first_of(
    db: &Db,
    server: ServerKey<'_>,
    username: &str,
) -> sqlx::Result<Option<(i64, String)>> {
    let row = sqlx::query("SELECT r.id, r.name FROM user_roles ur JOIN roles r ON r.id = ur.role_id WHERE ur.server = $1 AND ur.username = $2 ORDER BY r.id LIMIT 1")
        .bind(server)
        .bind(username)
        .fetch_optional(db)
        .await?;
    Ok(match &row {
        Some(r) => Some((r.try_get(0)?, r.try_get(1)?)),
        None => None,
    })
}

/// The roles `username` holds in `server`, highest first: the columns `columns` of each.
pub(crate) async fn held_by(
    db: &Db,
    server: &str,
    username: &str,
    columns: &str,
) -> sqlx::Result<Vec<sqlx::any::AnyRow>> {
    let sql = format!(
        "SELECT {} FROM user_roles ur JOIN roles r ON r.id = ur.role_id WHERE ur.server = $1 AND ur.username = $2 ORDER BY r.position DESC, r.id",
        columns
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(username)
        .fetch_all(db)
        .await
}
