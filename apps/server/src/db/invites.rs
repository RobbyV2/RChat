//! The extra passwords and invite links of one server and the guest grants they gave. Each
//! statement stays within the server whose key it takes, or acts on a password that a keyed
//! read found there.

use std::collections::HashMap;

use sqlx::Row;
use sqlx::any::AnyRow;

use crate::api::access::keys::ServerKey;
use crate::api::access::{GuestPass, Lookup, ServerAccess};
use crate::api::placeholders;
use crate::db::{Db, NO_EXTRA_HASH, NO_PERMANENT_HASH};

/// The columns of a listed extra password.
pub(crate) const COLUMNS: &str = "id, label, created_by, created_at, expires_at, max_uses, uses, revoked_at, CASE WHEN standing = 1 OR code IS NOT NULL THEN 'standing' WHEN code_lookup IS NOT NULL THEN 'link' ELSE 'password' END, channel_id, link_code, link_code_sealed, guests_only";

/// The columns the gate reads of an extra password.
pub(crate) const EXTRA_COLUMNS: &str = "id, expires_at, max_uses, uses, revoked_at, created_by, CASE WHEN code_lookup IS NOT NULL AND code IS NULL THEN 1 ELSE 0 END, guests_only";

const LIVE: &str = "kind = 'extra' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses)";

/// An extra password of the server whose key found or stored it. Only this module makes one.
pub(crate) struct Held(i64);

impl Held {
    pub(crate) fn id(&self) -> i64 {
        self.0
    }
}

/// The working invite links `maker` made in the server.
pub(crate) async fn own_live(
    db: &Db,
    server: ServerKey<'_>,
    maker: &str,
    t: i64,
) -> sqlx::Result<i64> {
    let sql = format!(
        "SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND created_by = $3 AND code_lookup IS NOT NULL AND {LIVE}"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(t)
        .bind(maker)
        .fetch_one(db)
        .await?
        .try_get(0)
}

/// The working extra passwords of the server.
pub(crate) async fn live_count(db: &Db, server: ServerKey<'_>, t: i64) -> sqlx::Result<i64> {
    let sql = format!("SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND {LIVE}");
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(t)
        .fetch_one(db)
        .await?
        .try_get(0)
}

/// The normal list is a bounded window. Managers can page through the full ended history
/// separately. In either case the cursor is exclusive and owner-only listings stay scoped.
pub(crate) struct Page<'a> {
    pub before: i64,
    pub maker: &'a str,
    pub limit: i64,
    pub window: i64,
    pub ended: bool,
    pub at: i64,
}

pub(crate) async fn page(
    db: &Db,
    server: ServerKey<'_>,
    page: Page<'_>,
) -> sqlx::Result<Vec<AnyRow>> {
    let filter = "server = $1 AND kind = 'extra' AND ($3 = '' OR (created_by = $3 AND code_lookup IS NOT NULL))";
    let rows = if page.ended {
        format!("SELECT {COLUMNS} FROM server_passwords WHERE {filter} AND id < $2 AND
            (revoked_at IS NOT NULL OR expires_at <= $4 OR uses >= max_uses) ORDER BY id DESC LIMIT $5")
    } else {
        format!(
            "SELECT {COLUMNS} FROM server_passwords WHERE server = $1 AND id < $2 AND id IN
            (SELECT id FROM server_passwords WHERE {filter}
              AND (revoked_at IS NULL OR revoked_at >= $4)
              AND (expires_at IS NULL OR expires_at >= $4)
              AND (used_up_at IS NULL OR used_up_at >= $4)
             ORDER BY CASE WHEN revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6)
                  AND (max_uses IS NULL OR uses < max_uses) THEN 0 ELSE 1 END, id DESC LIMIT $7)
            ORDER BY id DESC LIMIT $5"
        )
    };
    let mut query = sqlx::query(sqlx::AssertSqlSafe(rows))
        .bind(server)
        .bind(page.before)
        .bind(page.maker)
        .bind(if page.ended {
            page.at
        } else {
            page.at - super::SERVER_PASSWORD_KEEP
        })
        .bind(page.limit);
    if !page.ended {
        query = query.bind(page.at).bind(page.window);
    }
    query.fetch_all(db).await
}

/// The standing password id and the id, use count and retirement time of previous ones.
pub(crate) async fn permanent_id(db: &Db, server: ServerKey<'_>) -> sqlx::Result<Option<i64>> {
    sqlx::query_scalar("SELECT id FROM server_passwords WHERE server = $1 AND kind = 'permanent' AND revoked_at IS NULL")
        .bind(server).fetch_optional(db).await
}

pub(crate) async fn earlier(
    db: &Db,
    server: ServerKey<'_>,
    before: i64,
    limit: i64,
) -> sqlx::Result<Vec<(i64, i64, i64)>> {
    // A retired migration placeholder was never a separate password.
    sqlx::query_as("SELECT id, uses, revoked_at FROM server_passwords WHERE server = $1 AND kind = 'permanent' AND revoked_at IS NOT NULL AND lookup NOT LIKE 'removed:%' AND id < $2 ORDER BY id DESC LIMIT $3")
        .bind(server).bind(before).bind(limit).fetch_all(db).await
}

/// One server keeps its original lookup salt for history after a re-key. Only the
/// management paths need it. The gate still verifies against the current key.
pub(crate) async fn scope_on<'e>(
    ex: impl sqlx::Executor<'e, Database = sqlx::Any>,
    server: ServerKey<'_>,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT password_scope FROM servers WHERE name = $1")
        .bind(server)
        .fetch_one(ex)
        .await
}

/// Only the active, unlearned migration row needs a second lookup after a rename.
/// An old password replaced before anyone used it must not trigger more work on every join.
pub(crate) async fn unlearned_scope(
    db: &Db,
    server: ServerKey<'_>,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT s.password_scope FROM servers s JOIN server_passwords p ON p.server=s.name
        WHERE s.name=$1 AND s.password_scope IS NOT NULL AND s.password_scope <> s.name
          AND p.kind='permanent' AND p.revoked_at IS NULL AND p.lookup='legacy:' AND p.identity_lookup IS NULL")
        .bind(server).fetch_optional(db).await
}

/// The one password from before schema 159 may have been replaced before its first join.
/// Its old verifier is only needed until a manager next supplies that same text.
pub(crate) async fn unknown_legacy(
    db: &Db,
    server: ServerKey<'_>,
) -> sqlx::Result<Option<(i64, String)>> {
    sqlx::query_as("SELECT p.id, CASE WHEN p.revoked_at IS NULL THEN s.password_hash ELSE p.hash END
        FROM server_passwords p JOIN servers s ON s.name = p.server
        WHERE p.server = $1 AND p.kind = 'permanent' AND p.lookup LIKE 'legacy:%'
            AND p.identity_lookup IS NULL AND (p.revoked_at IS NOT NULL OR s.password_hash IS NOT NULL)")
        .bind(server).fetch_optional(db).await
}

pub(crate) struct Prior {
    pub id: i64,
    pub permanent: bool,
    pub live: bool,
    pub spent: bool,
    pub uses: i64,
}

pub(crate) async fn previous(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    lookup: &str,
    original: Option<&str>,
    legacy: Option<i64>,
    at: i64,
) -> sqlx::Result<Option<Prior>> {
    let row = sqlx::query("SELECT id, kind, uses, max_uses, revoked_at, expires_at, used_up_at
        FROM server_passwords WHERE server = $1 AND (lookup = $2 OR lookup = $3 OR identity_lookup = $3 OR id = $4)
        ORDER BY CASE WHEN id = $4 THEN 1 ELSE 0 END LIMIT 1")
        .bind(server).bind(lookup).bind(original.unwrap_or(lookup)).bind(legacy)
        .fetch_optional(conn).await?;
    row.map(|r| {
        let uses = r.try_get(2)?;
        let spent = r
            .try_get::<Option<i64>, _>(3)?
            .is_some_and(|max| uses >= max)
            || r.try_get::<Option<i64>, _>(6)?.is_some();
        Ok(Prior {
            id: r.try_get(0)?,
            permanent: r.try_get::<String, _>(1)? == "permanent",
            live: !spent
                && r.try_get::<Option<i64>, _>(4)?.is_none()
                && r.try_get::<Option<i64>, _>(5)?
                    .is_none_or(|expires| expires > at),
            spent,
            uses,
        })
    })
    .transpose()
}

/// A revived password cannot re-open grants it issued before its expiry or revocation.
pub(crate) async fn prepare_revival(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    id: i64,
    lookup: &str,
    original: Option<&str>,
) -> sqlx::Result<()> {
    end_grants(conn, &Held(id)).await?;
    sqlx::query(
        "UPDATE server_passwords SET lookup = $3, identity_lookup = $4, hash = $5
        WHERE server = $1 AND id = $2",
    )
    .bind(server)
    .bind(id)
    .bind(lookup)
    .bind(original)
    .bind(NO_EXTRA_HASH)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn end_permanent(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE server_passwords SET revoked_at = $2,
        hash = CASE WHEN lookup = 'legacy:' AND identity_lookup IS NULL
            THEN COALESCE((SELECT password_hash FROM servers WHERE name = $1), hash) ELSE hash END,
        lookup = CASE WHEN lookup = 'legacy:' THEN 'legacy:' || CAST(id AS TEXT) ELSE lookup END
        WHERE server = $1 AND kind = 'permanent' AND revoked_at IS NULL",
    )
    .bind(server)
    .bind(at)
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn set_permanent(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    lookup: &str,
    original: Option<&str>,
    creator: Option<&str>,
    at: i64,
) -> sqlx::Result<i64> {
    sqlx::query_scalar("INSERT INTO server_passwords(server, kind, hash, lookup, identity_lookup, created_by, created_at)
        VALUES($1, 'permanent', $2, $3, $4, $5, $6)
        ON CONFLICT(server, lookup) DO UPDATE SET kind = 'permanent', hash = excluded.hash,
            identity_lookup = excluded.identity_lookup, label = NULL, expires_at = NULL, max_uses = NULL,
            revoked_at = NULL, used_up_at = NULL, code = NULL, code_lookup = NULL, standing = 0,
            link_code = '', link_code_sealed = NULL, channel_id = NULL, guests_only = 0
        RETURNING id")
        .bind(server).bind(NO_EXTRA_HASH).bind(lookup).bind(original).bind(creator).bind(at)
        .fetch_one(conn).await
}

/// Binding to the hash that was verified prevents a settings edit between the gate and
/// the membership lock from attributing the join to a different password.
pub(crate) async fn join_permanent(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    verified: &str,
    lookup: &str,
    original: Option<&str>,
) -> sqlx::Result<Option<i64>> {
    let Some(current) = sqlx::query("SELECT s.creator, s.created_at, p.id, p.lookup, p.identity_lookup
        FROM servers s LEFT JOIN server_passwords p ON p.server=s.name AND p.kind='permanent' AND p.revoked_at IS NULL
        WHERE s.name=$1 AND s.password_hash=$2")
        .bind(server).bind(verified).fetch_optional(&mut *conn).await? else {
            return Ok(None);
        };
    let active: Option<i64> = current.try_get(2)?;
    let key: Option<String> = current.try_get(3)?;
    let unlearned =
        key.as_deref() == Some("legacy:") && current.try_get::<Option<String>, _>(4)?.is_none();
    if active.is_none() || unlearned {
        // A pre-upgrade server could already use an expired extra as its permanent
        // password. The older numbered row wins over the still-unlearned placeholder.
        let at = super::now();
        let prior = previous(conn, server, lookup, original, None, at).await?;
        if let Some(prior) = &prior {
            if let Some(id) = active {
                sqlx::query("UPDATE server_passwords SET revoked_at=$1, lookup='removed:' || CAST(id AS TEXT)
                    WHERE id=$2 AND server=$3 AND lookup='legacy:'")
                    .bind(at).bind(id).bind(server).execute(&mut *conn).await?;
            }
            prepare_revival(conn, server, prior.id, lookup, original).await?;
        }
        if active.is_none() || prior.is_some() {
            let creator: Option<String> = current.try_get(0)?;
            set_permanent(
                conn,
                server,
                lookup,
                original,
                creator.as_deref(),
                current.try_get(1)?,
            )
            .await?;
        }
    }
    sqlx::query_scalar("UPDATE server_passwords SET uses = uses + 1, lookup = $3,
          identity_lookup = COALESCE(identity_lookup, $4)
        WHERE server = $1 AND kind = 'permanent' AND revoked_at IS NULL AND lookup IN ('legacy:', $3)
          AND EXISTS (SELECT 1 FROM servers WHERE name = $1 AND password_hash = $2)
        RETURNING id")
        .bind(server).bind(verified).bind(lookup).bind(original).fetch_optional(conn).await
}

/// A new temporary password or invite link, and the caps it is stored within.
pub(crate) struct NewExtra<'a> {
    pub(crate) label: Option<&'a str>,
    pub(crate) lookup: &'a str,
    pub(crate) created_by: Option<&'a str>,
    pub(crate) at: i64,
    pub(crate) expires_at: Option<i64>,
    pub(crate) max_uses: Option<i64>,
    /// The live extra passwords the server may hold for this maker.
    pub(crate) room: i64,
    pub(crate) original: Option<&'a str>,
    pub(crate) found_by: Option<&'a str>,
    /// Made with Create invites alone: the maker's own cap and a closed server refuse it.
    pub(crate) own_only: bool,
    pub(crate) own_max: i64,
    pub(crate) channel_id: Option<i64>,
    pub(crate) guests_only: bool,
}

/// Stores the password within its caps: its row, or `None` when a cap is reached.
pub(crate) async fn add(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    new: &NewExtra<'_>,
) -> sqlx::Result<Option<(Held, AnyRow)>> {
    let sql = format!(
        "INSERT INTO server_passwords(server, label, hash, lookup, created_by, created_at, expires_at, max_uses, identity_lookup, code_lookup, channel_id, guests_only)
        SELECT $1, $2, $3, $4, $5, $6, $7, $8, $10, $11, $14, $15
        WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND kind = 'extra' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $9
          AND (CAST($12 AS BIGINT) = 0 OR ((SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND created_by = $5 AND code_lookup IS NOT NULL AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $13 AND NOT EXISTS(SELECT 1 FROM servers WHERE name = $1 AND join_mode = 'closed')))
        ON CONFLICT(server, lookup) DO UPDATE SET kind = 'extra', label = excluded.label, created_by = excluded.created_by,
            expires_at = excluded.expires_at, max_uses = excluded.max_uses, code_lookup = excluded.code_lookup,
            channel_id = excluded.channel_id, guests_only = excluded.guests_only, standing = 0, code = NULL,
            link_code = '', link_code_sealed = NULL, revoked_at = NULL, used_up_at = NULL
        RETURNING {COLUMNS}"
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(new.label)
        .bind(NO_EXTRA_HASH)
        .bind(new.lookup)
        .bind(new.created_by)
        .bind(new.at)
        .bind(new.expires_at)
        .bind(new.max_uses)
        .bind(new.room)
        .bind(new.original)
        .bind(new.found_by)
        .bind(i64::from(new.own_only))
        .bind(new.own_max)
        .bind(new.channel_id)
        .bind(i64::from(new.guests_only))
        .fetch_optional(&mut *conn)
        .await?;
    row.map(|r| Ok((Held(r.try_get(0)?), r))).transpose()
}

/// Whether the server is closed to new members.
pub(crate) async fn is_closed(db: &Db, server: ServerKey<'_>) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM servers WHERE name = $1 AND join_mode = 'closed'")
            .bind(server)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
}

/// Keeps a link's code with its row: `sealed` when a key seals secrets, else `plain`.
pub(crate) async fn keep_code(
    conn: &mut sqlx::AnyConnection,
    link: &Held,
    plain: &str,
    sealed: Option<Vec<u8>>,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET link_code = $1, link_code_sealed = $2 WHERE id = $3")
        .bind(plain)
        .bind(sealed)
        .bind(link.0)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The row of the extra password that opened the server for `access`, if one did.
pub(crate) async fn opened_with(
    conn: &mut sqlx::AnyConnection,
    access: &ServerAccess,
) -> sqlx::Result<Option<AnyRow>> {
    let Some(id) = access.password_id() else {
        return Ok(None);
    };
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {COLUMNS} FROM server_passwords WHERE id = $1"
    )))
    .bind(id)
    .fetch_optional(&mut *conn)
    .await
}

/// The channel a member's link lands in and who made it, when a member's link opened the
/// server for `access`.
pub(crate) async fn landing(
    db: &Db,
    access: &ServerAccess,
) -> sqlx::Result<Option<(Option<i64>, Option<String>)>> {
    let Some(id) = access.password_id() else {
        return Ok(None);
    };
    sqlx::query("SELECT channel_id, created_by FROM server_passwords WHERE id = $1 AND code_lookup IS NOT NULL AND code IS NULL")
        .bind(id)
        .fetch_optional(db)
        .await?
        .map(|r| -> sqlx::Result<(Option<i64>, Option<String>)> {
            Ok((r.try_get(0)?, r.try_get(1)?))
        })
        .transpose()
}

/// The code and label of the server's own invite link.
pub(crate) async fn standing(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<Option<(i64, String, Option<String>)>> {
    sqlx::query_as("SELECT id,code,label FROM server_passwords WHERE server=$1 AND code IS NOT NULL AND revoked_at IS NULL ORDER BY id DESC LIMIT 1")
        .bind(server).fetch_optional(conn).await
}

/// Whether a stored password holds the code's lookup key, or the server holds its password
/// lookup key.
pub(crate) async fn collides(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    found_by: &str,
    lookup: &str,
    original: Option<&str>,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM server_passwords WHERE code_lookup=$1 OR (server=$2 AND (lookup=$3 OR lookup=$4 OR identity_lookup=$4))",
    )
    .bind(found_by)
    .bind(server)
    .bind(lookup)
    .bind(original.unwrap_or(lookup))
    .fetch_optional(&mut *conn)
    .await?
    .is_some())
}

/// A new invite link of the server itself, and the caps it is stored within.
pub(crate) struct NewStanding<'a> {
    pub(crate) lookup: &'a str,
    pub(crate) created_by: Option<&'a str>,
    pub(crate) at: i64,
    pub(crate) code: &'a str,
    pub(crate) found_by: &'a str,
    pub(crate) live_max: i64,
    pub(crate) original: Option<&'a str>,
    pub(crate) label: Option<&'a str>,
}

/// Stores the server's invite link within its caps: its id, or `None` when a cap is reached or
/// a key collides.
pub(crate) async fn add_standing(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    new: &NewStanding<'_>,
) -> sqlx::Result<Option<i64>> {
    sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, code, code_lookup, label, standing, identity_lookup)
        SELECT $1, $2, $3, $4, $5, $6, $7, $10, 1, $9
        WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND kind = 'extra' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $5) AND (max_uses IS NULL OR uses < max_uses)) < $8
        ON CONFLICT(server, lookup) DO UPDATE SET kind = 'extra', label = excluded.label, created_by = excluded.created_by,
            expires_at = NULL, max_uses = NULL, code_lookup = excluded.code_lookup, code = excluded.code,
            channel_id = NULL, guests_only = 0, standing = 1, link_code = '', link_code_sealed = NULL,
            revoked_at = NULL, used_up_at = NULL RETURNING id")
        .bind(server)
        .bind(NO_EXTRA_HASH)
        .bind(new.lookup)
        .bind(new.created_by)
        .bind(new.at)
        .bind(new.code)
        .bind(new.found_by)
        .bind(new.live_max)
        .bind(new.original)
        .bind(new.label)
        .fetch_optional(&mut *conn)
        .await?
        .map(|r| r.try_get(0))
        .transpose()
}

/// The server's own invite links that still work.
pub(crate) async fn standing_links(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<Vec<Held>> {
    sqlx::query("SELECT id FROM server_passwords WHERE server = $1 AND code IS NOT NULL AND revoked_at IS NULL")
        .bind(server)
        .fetch_all(&mut *conn)
        .await?
        .iter()
        .map(|r| r.try_get(0).map(Held))
        .collect()
}

/// Revokes a working invite link of the server itself.
pub(crate) async fn end(conn: &mut sqlx::AnyConnection, link: &Held, t: i64) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET revoked_at = $1, code = NULL, link_code = '', link_code_sealed = NULL WHERE id = $2")
        .bind(t)
        .bind(link.0)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Ends the guest grants the password gave.
pub(crate) async fn end_grants(
    conn: &mut sqlx::AnyConnection,
    password: &Held,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM guest_grants WHERE password_id = $1")
        .bind(password.0)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Opens a closed server to invites, as making a way in does. Whether it was closed.
pub(crate) async fn open_closed(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "UPDATE servers SET join_mode = 'invite' WHERE name = $1 AND join_mode = 'closed' AND password_hash = $2",
    )
    .bind(server)
    .bind(NO_PERMANENT_HASH)
    .execute(&mut *conn)
    .await?
    .rows_affected()
        > 0)
}

/// Who made the extra password `id` of the server: `None` when the server has no such one.
pub(crate) async fn maker(
    db: &Db,
    server: ServerKey<'_>,
    id: i64,
) -> sqlx::Result<Option<Option<String>>> {
    sqlx::query(
        "SELECT created_by FROM server_passwords WHERE id = $1 AND server = $2 AND kind = 'extra'",
    )
    .bind(id)
    .bind(server)
    .fetch_optional(db)
    .await?
    .map(|r| r.try_get::<Option<String>, _>(0))
    .transpose()
}

/// The extra password `id` of the server and its label.
pub(crate) async fn find(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    id: i64,
    maker: Option<&str>,
) -> sqlx::Result<Option<(Held, Option<String>)>> {
    sqlx::query(
        "SELECT label FROM server_passwords WHERE id = $1 AND server = $2 AND kind = 'extra' AND COALESCE(created_by,'') = $3",
    )
    .bind(id)
    .bind(server)
    .bind(maker.unwrap_or(""))
    .fetch_optional(&mut *conn)
    .await?
    .map(|r| Ok((Held(id), r.try_get(0)?)))
    .transpose()
}

/// Revokes the password unless it already is. The number of rows changed.
pub(crate) async fn revoke(
    conn: &mut sqlx::AnyConnection,
    password: &Held,
    t: i64,
) -> sqlx::Result<u64> {
    Ok(sqlx::query(
        "UPDATE server_passwords SET revoked_at = $1, code = NULL, link_code = '', link_code_sealed = NULL WHERE id = $2 AND revoked_at IS NULL",
    )
    .bind(t)
    .bind(password.0)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// The usernames whose invite links let in `names`. It outlives the link row.
pub(crate) async fn invited_by(
    db: &Db,
    server: ServerKey<'_>,
    names: &[String],
) -> sqlx::Result<HashMap<String, String>> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT username, invited_by FROM members WHERE server = $1 AND invited_by IS NOT NULL AND username IN ({})",
        placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for name in names {
        query = query.bind(name);
    }
    let mut out = HashMap::new();
    for r in &query.fetch_all(db).await? {
        out.insert(r.try_get(0)?, r.try_get(1)?);
    }
    Ok(out)
}

/// The member list outlives the normal password listing window and the audit retention
/// period. Preserve the original type when a password is reissued in a different role.
pub(crate) async fn joined_via(
    db: &Db,
    server: ServerKey<'_>,
    names: &[String],
) -> sqlx::Result<HashMap<String, crate::api::JoinedVia>> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT m.username, COALESCE(m.joined_via, 0), p.label,
            CASE WHEN m.joined_kind = 'instance' THEN 'instance'
                 WHEN p.id IS NULL OR p.lookup LIKE 'removed:%' THEN 'removed'
                 WHEN m.joined_kind = 'permanent' THEN 'permanent'
                 ELSE 'extra' END
         FROM members m LEFT JOIN server_passwords p ON p.id = m.joined_via AND p.server = m.server
         WHERE m.server = $1 AND (m.joined_via IS NOT NULL OR m.joined_kind = 'instance') AND m.username IN ({})",
        placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for name in names {
        query = query.bind(name);
    }
    let mut out = HashMap::new();
    for r in &query.fetch_all(db).await? {
        let kind: String = r.try_get(3)?;
        let label = if kind == "extra" { r.try_get(2)? } else { None };
        out.insert(
            r.try_get(0)?,
            crate::api::JoinedVia {
                id: r.try_get(1)?,
                kind,
                label,
            },
        );
    }
    Ok(out)
}

/// Stops the passwords that do not carry into a new join mode, and ends the guest grants they
/// gave. `keep_custom` keeps a custom server link, with the label `custom`.
pub(crate) async fn revoke_for_mode(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    keep_custom: bool,
    custom: &str,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET revoked_at=$1, code=NULL, link_code='', link_code_sealed=NULL WHERE server=$2 AND kind='extra' AND revoked_at IS NULL AND ($3=0 OR code IS NULL OR COALESCE(label,'') <> $4)")
        .bind(at).bind(server).bind(i64::from(keep_custom)).bind(custom).execute(&mut *conn).await?;
    clear_revoked_grants(conn, server).await
}

/// Ends the guest grants that revoked passwords of the server gave.
pub(crate) async fn clear_revoked_grants(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM guest_grants WHERE server=$1 AND password_id IN (SELECT id FROM server_passwords WHERE server=$1 AND revoked_at IS NOT NULL)")
        .bind(server).execute(conn).await?;
    Ok(())
}

/// The foreign key already moved the rows. Keep the original scope for matching retired
/// texts and defer the permanent password's new salted lookup until a successful join.
pub(crate) async fn rekey(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    old: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE servers SET password_scope = COALESCE(password_scope, $2) WHERE name = $1")
        .bind(server)
        .bind(old)
        .execute(&mut *conn)
        .await?;
    sqlx::query("UPDATE server_passwords SET identity_lookup = COALESCE(identity_lookup, NULLIF(lookup, 'legacy:')), lookup = 'legacy:'
        WHERE server = $1 AND kind = 'permanent' AND revoked_at IS NULL")
        .bind(server).execute(conn).await?;
    Ok(())
}

/// Ends every guest grant of the server.
pub(crate) async fn end_all_grants(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<()> {
    sqlx::query("DELETE FROM guest_grants WHERE server = $1")
        .bind(server)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// The caps a new guest grant is made within.
pub(crate) struct GrantCaps<'a> {
    pub(crate) per_password: i64,
    pub(crate) network: &'a str,
    pub(crate) per_network: i64,
}

/// Stores the guest grant `key` for the server the pass opened, after dropping the stale
/// grants of the same way in (unused since `cutoff`). `false` when a cap is reached.
pub(crate) async fn add_grant(
    conn: &mut sqlx::AnyConnection,
    pass: &GuestPass<'_>,
    key: &str,
    caps: &GrantCaps<'_>,
    t: i64,
    cutoff: i64,
) -> sqlx::Result<bool> {
    let access = pass.access();
    let password_id = access.password_id().unwrap_or(0);
    sqlx::query("DELETE FROM guest_grants WHERE server = $1 AND COALESCE(password_id, 0) = $2 AND last_used_at < $3 AND (last_used_at > 0 OR created_at < $3)")
        .bind(access.key())
        .bind(password_id)
        .bind(cutoff)
        .execute(&mut *conn)
        .await?;
    Ok(sqlx::query("INSERT INTO guest_grants(\"grant\", server, created_at, last_used_at, password_id, network) SELECT $1, $2, $3, $3, $4, $7 WHERE (SELECT COUNT(*) FROM guest_grants WHERE server = $2 AND COALESCE(password_id, 0) = $5) < $6 AND (SELECT COUNT(*) FROM guest_grants WHERE server = $2 AND network = $7 AND COALESCE(password_id, 0) = $5) < $8")
        .bind(key)
        .bind(access.key())
        .bind(t)
        .bind(access.password_id())
        .bind(password_id)
        .bind(caps.per_password)
        .bind(caps.network)
        .bind(caps.per_network)
        .execute(&mut *conn)
        .await?
        .rows_affected()
        > 0)
}

/// Whether the server has an extra password that lets someone new in at `at`.
pub(crate) async fn has_live_extra<'e, E>(
    ex: E,
    server: ServerKey<'_>,
    at: i64,
) -> sqlx::Result<bool>
where
    E: sqlx::Executor<'e, Database = sqlx::Any>,
{
    Ok(sqlx::query(
        "SELECT 1 FROM server_passwords WHERE server = $1 AND kind = 'extra' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses) LIMIT 1",
    )
    .bind(server)
    .bind(at)
    .fetch_optional(ex)
    .await?
    .is_some())
}

/// Whether the server holds a guest-only link with the code lookup key `found_by`.
pub(crate) async fn guest_link_known(
    db: &Db,
    server: ServerKey<'_>,
    found_by: &str,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM server_passwords WHERE server=$1 AND code_lookup=$2 AND guests_only=1",
    )
    .bind(server)
    .bind(found_by)
    .fetch_optional(db)
    .await?
    .is_some())
}

/// The server and the gate's columns of the link with the code lookup key `found_by`, on any
/// server.
pub(crate) async fn by_code(db: &Db, _: &Lookup, found_by: &str) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT server, {EXTRA_COLUMNS} FROM server_passwords WHERE code_lookup = $1 AND kind = 'extra'"
    )))
    .bind(found_by)
    .fetch_optional(db)
    .await
}

/// The gate's columns of the server's password with the lookup key `lookup`.
pub(crate) async fn by_lookup(
    db: &Db,
    server: ServerKey<'_>,
    lookup: &str,
) -> sqlx::Result<Option<AnyRow>> {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {EXTRA_COLUMNS} FROM server_passwords WHERE server = $1 AND lookup = $2 AND kind = 'extra'"
    )))
    .bind(server)
    .bind(lookup)
    .fetch_optional(db)
    .await
}

/// Consumes one use of the extra password that opened the server for `access`, while it still
/// lets someone in at `at`. The number of rows changed (0 when no password opened it).
pub(crate) async fn spend(
    conn: &mut sqlx::AnyConnection,
    access: &ServerAccess,
    at: i64,
) -> sqlx::Result<u64> {
    let Some(id) = access.password_id() else {
        return Ok(0);
    };
    Ok(sqlx::query(
        "UPDATE server_passwords SET uses = uses + 1,
            used_up_at = CASE WHEN uses + 1 >= max_uses THEN $2 ELSE used_up_at END,
            code = CASE WHEN uses + 1 >= max_uses THEN NULL ELSE code END,
            link_code = CASE WHEN uses + 1 >= max_uses THEN '' ELSE link_code END,
            link_code_sealed = CASE WHEN uses + 1 >= max_uses THEN NULL ELSE link_code_sealed END
            WHERE id = $1 AND kind = 'extra' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses)",
    )
    .bind(id)
    .bind(at)
    .execute(&mut *conn)
    .await?
    .rows_affected())
}

/// When the guest grant with the stored key `grant` on the server ends because the extra
/// password it came through expires (`None`: no such expiry).
pub(crate) async fn grant_deadline(
    db: &Db,
    server: ServerKey<'_>,
    grant: &str,
) -> sqlx::Result<Option<i64>> {
    Ok(sqlx::query(
        "SELECT p.expires_at FROM guest_grants g JOIN server_passwords p ON p.id = g.password_id WHERE g.\"grant\" = $1 AND g.server = $2",
    )
    .bind(grant)
    .bind(server)
    .fetch_optional(db)
    .await?
    .map(|r| r.try_get::<Option<i64>, _>(0))
    .transpose()?
    .flatten())
}

/// The servers with an extra password that expired in `(since, until]`.
pub(crate) async fn expired_between(
    db: &Db,
    _: &Lookup,
    since: i64,
    until: i64,
) -> sqlx::Result<Vec<String>> {
    sqlx::query(
        "SELECT DISTINCT server FROM server_passwords WHERE revoked_at IS NULL AND expires_at > $1 AND expires_at <= $2",
    )
    .bind(since)
    .bind(until)
    .fetch_all(db)
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect()
}
