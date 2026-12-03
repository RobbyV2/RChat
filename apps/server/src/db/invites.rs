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
pub(crate) const COLUMNS: &str = "id, label, created_by, created_at, expires_at, max_uses, uses, revoked_at, CASE WHEN code IS NOT NULL THEN 'standing' WHEN code_lookup IS NOT NULL THEN 'link' ELSE 'password' END, channel_id, link_code, link_code_sealed, guests_only";

/// The columns the gate reads of an extra password.
pub(crate) const EXTRA_COLUMNS: &str = "id, expires_at, max_uses, uses, revoked_at, created_by, CASE WHEN code_lookup IS NOT NULL AND code IS NULL THEN 1 ELSE 0 END, guests_only";

const LIVE: &str = "revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses)";

const STORED_CODES: &str = "SELECT id, code, link_code, link_code_sealed FROM server_passwords WHERE server=$1 AND revoked_at IS NULL AND (code IS NOT NULL OR link_code <> '' OR link_code_sealed IS NOT NULL)";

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

/// Up to `limit` extra passwords older than `before`, newest first: every one, or the links
/// `maker` made when named.
pub(crate) async fn page(
    db: &Db,
    server: ServerKey<'_>,
    before: i64,
    maker: &str,
    limit: i64,
) -> sqlx::Result<Vec<AnyRow>> {
    let sql = format!(
        "SELECT {COLUMNS} FROM server_passwords WHERE server = $1 AND id < $2 AND ($3 = '' OR (created_by = $3 AND code_lookup IS NOT NULL)) ORDER BY id DESC LIMIT $4"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(server)
        .bind(before)
        .bind(maker)
        .bind(limit)
        .fetch_all(db)
        .await
}

/// Whether the server ever held a password with this lookup key.
pub(crate) async fn lookup_taken(
    db: &Db,
    server: ServerKey<'_>,
    lookup: &str,
) -> sqlx::Result<bool> {
    Ok(
        sqlx::query("SELECT 1 FROM server_passwords WHERE server = $1 AND lookup = $2")
            .bind(server)
            .bind(lookup)
            .fetch_optional(db)
            .await?
            .is_some(),
    )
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
    pub(crate) stored_max: i64,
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
        "INSERT INTO server_passwords(server, label, hash, lookup, created_by, created_at, expires_at, max_uses, code_lookup, channel_id, guests_only) SELECT $1, $2, $3, $4, $5, $6, $7, $8, $11, $14, $15 WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $9 AND (SELECT COUNT(*) FROM server_passwords WHERE server = $1) < $10 AND ($12 = 0 OR ((SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND created_by = $5 AND code_lookup IS NOT NULL AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $6) AND (max_uses IS NULL OR uses < max_uses)) < $13 AND NOT EXISTS(SELECT 1 FROM servers WHERE name = $1 AND join_mode = 'closed'))) RETURNING {COLUMNS}"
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
        .bind(new.stored_max)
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
) -> sqlx::Result<Option<(String, Option<String>)>> {
    sqlx::query_as("SELECT code,label FROM server_passwords WHERE server=$1 AND code IS NOT NULL AND revoked_at IS NULL ORDER BY id DESC LIMIT 1")
        .bind(server).fetch_optional(conn).await
}

/// Whether a stored password holds the code's lookup key, or the server holds its password
/// lookup key.
pub(crate) async fn collides(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    found_by: &str,
    lookup: &str,
) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT 1 FROM server_passwords WHERE code_lookup=$1 OR (server=$2 AND lookup=$3)",
    )
    .bind(found_by)
    .bind(server)
    .bind(lookup)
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
    pub(crate) stored_max: i64,
    pub(crate) label: Option<&'a str>,
}

/// Stores the server's invite link within its caps: its id, or `None` when a cap is reached or
/// a key collides.
pub(crate) async fn add_standing(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    new: &NewStanding<'_>,
) -> sqlx::Result<Option<i64>> {
    sqlx::query("INSERT INTO server_passwords(server, hash, lookup, created_by, created_at, code, code_lookup, label) SELECT $1, $2, $3, $4, $5, $6, $7, $10 WHERE (SELECT COUNT(*) FROM server_passwords WHERE server = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $5) AND (max_uses IS NULL OR uses < max_uses)) < $8 AND (SELECT COUNT(*) FROM server_passwords WHERE server = $1) < $9 ON CONFLICT DO NOTHING RETURNING id")
        .bind(server)
        .bind(NO_EXTRA_HASH)
        .bind(new.lookup)
        .bind(new.created_by)
        .bind(new.at)
        .bind(new.code)
        .bind(new.found_by)
        .bind(new.live_max)
        .bind(new.stored_max)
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
    sqlx::query("UPDATE server_passwords SET revoked_at = $1 WHERE id = $2")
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
    sqlx::query("SELECT created_by FROM server_passwords WHERE id = $1 AND server = $2")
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
) -> sqlx::Result<Option<(Held, Option<String>)>> {
    sqlx::query("SELECT label FROM server_passwords WHERE id = $1 AND server = $2")
        .bind(id)
        .bind(server)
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
        "UPDATE server_passwords SET revoked_at = $1 WHERE id = $2 AND revoked_at IS NULL",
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

/// The id and label of the extra password each of `names` joined the server with, when it is
/// still listed.
pub(crate) async fn joined_via(
    db: &Db,
    server: ServerKey<'_>,
    names: &[String],
) -> sqlx::Result<HashMap<String, (i64, Option<String>)>> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = format!(
        "SELECT m.username, p.id, p.label FROM members m JOIN server_passwords p ON p.id = m.joined_via AND p.server = m.server WHERE m.server = $1 AND m.username IN ({})",
        placeholders(2, names.len())
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(server);
    for name in names {
        query = query.bind(name);
    }
    let mut out = HashMap::new();
    for r in &query.fetch_all(db).await? {
        out.insert(r.try_get(0)?, (r.try_get(1)?, r.try_get(2)?));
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
    sqlx::query("UPDATE server_passwords SET revoked_at=$1 WHERE server=$2 AND revoked_at IS NULL AND ($3=0 OR code IS NULL OR COALESCE(label,'') <> $4)")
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

/// The working passwords of the server that keep a code: id, the server link's code, a
/// member link's plain code and its sealed one.
pub(crate) async fn stored_codes(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(STORED_CODES)
        .bind(server)
        .fetch_all(&mut *conn)
        .await
}

/// Revokes the working passwords of the server that keep no code.
pub(crate) async fn revoke_codeless(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    at: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET revoked_at=$1 WHERE server=$2 AND revoked_at IS NULL AND code IS NULL AND link_code='' AND link_code_sealed IS NULL")
        .bind(at).bind(server).execute(&mut *conn).await?;
    Ok(())
}

/// Gives the password `id` of the server the lookup key `lookup`, retiring a revoked one that
/// holds it.
pub(crate) async fn set_lookup(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    id: i64,
    lookup: &str,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET lookup='retired:' || CAST(id AS TEXT) WHERE server=$1 AND lookup=$2 AND id<>$3 AND revoked_at IS NOT NULL")
        .bind(server).bind(lookup).bind(id).execute(&mut *conn).await?;
    sqlx::query("UPDATE server_passwords SET lookup=$1 WHERE server=$2 AND id=$3")
        .bind(lookup)
        .bind(server)
        .bind(id)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Frees both unique keys of the server's stopped links that hold the code lookup key
/// `found_by`, keeping their rows.
pub(crate) async fn release(
    conn: &mut sqlx::AnyConnection,
    server: ServerKey<'_>,
    found_by: &str,
    t: i64,
) -> sqlx::Result<()> {
    sqlx::query("UPDATE server_passwords SET code_lookup='released:' || CAST(id AS TEXT), lookup='released:' || CAST(id AS TEXT) WHERE server=$1 AND code_lookup=$2 AND (revoked_at IS NOT NULL OR expires_at <= $3 OR uses >= max_uses)")
        .bind(server).bind(found_by).bind(t).execute(&mut *conn).await?;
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
        "SELECT 1 FROM server_passwords WHERE server = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses) LIMIT 1",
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
        "SELECT server, {EXTRA_COLUMNS} FROM server_passwords WHERE code_lookup = $1"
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
        "SELECT {EXTRA_COLUMNS} FROM server_passwords WHERE server = $1 AND lookup = $2"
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
        "UPDATE server_passwords SET uses = uses + 1, used_up_at = CASE WHEN max_uses IS NOT NULL AND uses + 1 >= max_uses THEN $2 ELSE used_up_at END WHERE id = $1 AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at > $2) AND (max_uses IS NULL OR uses < max_uses)",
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
