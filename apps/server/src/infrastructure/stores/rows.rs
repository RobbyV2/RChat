//! A server can narrow the site table. Validate against the current site at
//! save time. At read time keep old, valid server rows even when a later site
//! rule supersedes them. The placement model gives a new site force priority.

use rchat_placement::{Class, Row, Scope, Site, Store, check_rows, parse_rows};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sqlx::{AnyConnection, Row as _};
use utoipa::ToSchema;

use super::{CONTROL, problem};
use crate::api::ApiError;
use crate::api::access::grants::ServerEdit;

/// The server's complete set of storage overrides. Omitted classes inherit the site rule.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct ServerStorage {
    /// Format version. Send 1.
    pub(super) v: u8,
    /// At most one rule per file type. An empty list restores the site defaults.
    pub(super) rows: Vec<ServerStorageRule>,
}

/// One hosted file type and the destinations its managers permit.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct ServerStorageRule {
    /// File type. A server can set attachment, voice_message, member_picture,
    /// server_picture, banner, emoji, sticker and history_archive.
    #[schema(value_type = String)]
    class: Class,
    /// A subset of the site's choices from instance, ipfs, arweave, own and peers.
    /// Allowing a destination does not make an unavailable service ready.
    #[schema(value_type = Vec<String>)]
    allowed: Vec<Store>,
    /// First choice when the uploader has no usable preference.
    #[schema(value_type = String)]
    default: Store,
    /// Require this destination unless the site forces another one.
    #[schema(value_type = Option<String>)]
    forced: Option<Store>,
    /// Allow eligible public pictures to be clear only if the site also permits it.
    #[serde(default)]
    clear_when_public: bool,
}

impl ServerStorageRule {
    pub(super) fn new(class: Class, row: &Row) -> Self {
        Self {
            class,
            allowed: row.allowed.iter().copied().collect(),
            default: row.default,
            forced: row.forced,
            clear_when_public: row.clear_when_public,
        }
    }
}

impl ServerStorage {
    pub(super) fn from_rows(rows: &[(Class, Row)]) -> Self {
        Self {
            v: 1,
            rows: rows
                .iter()
                .map(|(class, row)| ServerStorageRule::new(*class, row))
                .collect(),
        }
    }

    fn checked(&self, site: &Site) -> Result<Vec<(Class, Row)>, ApiError> {
        let raw = serde_json::to_vec(self).map_err(ApiError::internal)?;
        parse_rows(&raw, Scope::Server(&site.rows))
            .map_err(|error| ApiError::invalid(problem(error), "rows"))
    }
}

// Store the same snake_case names that the shared crate puts on the wire.
fn name(value: impl Serialize) -> Result<String, ApiError> {
    match serde_json::to_value(value).map_err(ApiError::internal)? {
        Value::String(s) => Ok(s),
        _ => Err(ApiError::internal("Invalid storage rule name")),
    }
}

fn from_name<T: DeserializeOwned>(s: String) -> Result<T, ApiError> {
    serde_json::from_value(Value::String(s)).map_err(ApiError::internal)
}

pub(super) async fn read(
    conn: &mut AnyConnection,
    server: &str,
) -> Result<Vec<(Class, Row)>, ApiError> {
    let records = sqlx::query(
        "SELECT class, allowed, dflt, forced, clear FROM server_placement WHERE server = $1 ORDER BY class",
    )
    .bind(server)
    .fetch_all(&mut *conn)
    .await?;
    let mut rows = Vec::with_capacity(records.len());
    for record in records {
        rows.push((
            from_name(record.try_get(0)?)?,
            Row {
                allowed: serde_json::from_str(&record.try_get::<String, _>(1)?)
                    .map_err(ApiError::internal)?,
                default: from_name(record.try_get(2)?)?,
                forced: record
                    .try_get::<Option<String>, _>(3)?
                    .map(from_name)
                    .transpose()?,
                clear_when_public: record.try_get::<i64, _>(4)? != 0,
                tiers: None,
                also_pin_remote: false,
            },
        ));
    }
    check_rows(&rows, None, false)
        .map_err(|(_, reason)| ApiError::unavailable_by(reason, CONTROL))?;
    Ok(rows)
}

/// Replace all rows under a rechecked Manage server grant. A bad edit leaves
/// the previous table and audit log untouched.
pub(super) async fn replace(
    edit: &mut ServerEdit<'_>,
    request: ServerStorage,
) -> Result<ServerStorage, ApiError> {
    let server = edit.server().to_owned();
    let site = super::site(edit.conn(), 0).await?;
    let rows = request.checked(&site)?;
    let before = ServerStorage::from_rows(&read(edit.conn(), &server).await?);
    sqlx::query("DELETE FROM server_placement WHERE server = $1")
        .bind(&server)
        .execute(edit.conn())
        .await?;
    for (class, row) in rows {
        sqlx::query(
            "INSERT INTO server_placement(server, class, allowed, dflt, forced, clear)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&server)
        .bind(name(class)?)
        .bind(serde_json::to_string(&row.allowed).map_err(ApiError::internal)?)
        .bind(name(row.default)?)
        .bind(row.forced.map(name).transpose()?)
        .bind(i64::from(row.clear_when_public))
        .execute(edit.conn())
        .await?;
    }
    let after = ServerStorage::from_rows(&read(edit.conn(), &server).await?);
    let details = crate::api::audit::Details::new().change(
        CONTROL,
        serde_json::to_value(before).map_err(ApiError::internal)?,
        serde_json::to_value(&after).map_err(ApiError::internal)?,
    );
    if details.has_changes() {
        edit.record(crate::api::audit::Action::ServerUpdate, details)
            .await?;
    }
    Ok(after)
}

/// Count each server once, even if several of its choices are superseded.
pub(super) async fn overrides(conn: &mut AnyConnection, site: &Site) -> Result<i64, ApiError> {
    let forced = site
        .rows
        .iter()
        .filter_map(|(class, row)| row.forced.map(|store| (class, store)))
        .collect::<Vec<_>>();
    if forced.is_empty() {
        return Ok(0);
    }
    let clauses = (0..forced.len())
        .map(|i| {
            format!(
                "(class = ${} AND COALESCE(forced, dflt) <> ${})",
                2 * i + 1,
                2 * i + 2
            )
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    let sql = format!("SELECT COUNT(DISTINCT server) FROM server_placement WHERE {clauses}");
    let mut query = sqlx::query_scalar(sqlx::AssertSqlSafe(sql));
    for (class, store) in forced {
        query = query.bind(name(class)?).bind(name(store)?);
    }
    Ok(query.fetch_one(&mut *conn).await?)
}
