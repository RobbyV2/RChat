use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::api::policy::{SERVER_CREATORS, without_creator};
use crate::api::{ApiError, Authed, Paged, cursor_int, decode_cursor, encode_cursor};
use crate::db::{Db, now};
use crate::state::AppState;

const PAGE: i64 = 50;

/// Notes an instance-level action by `actor` (a username) on `target` in the instance audit
/// log, which only the hidden admin panel lists. Actions on an account are named `user.*` with
/// the username as `target`; other targets (a provider, a server, a report) use other prefixes.
pub async fn record(
    db: &Db,
    actor: &str,
    action: &str,
    target: Option<&str>,
    detail: Value,
) -> Result<(), ApiError> {
    let mut conn = db.acquire().await?;
    record_in(&mut conn, actor, action, target, detail, now()).await
}

/// `record` inside a transaction or on a held connection, at `t`.
pub(crate) async fn record_in(
    conn: &mut sqlx::AnyConnection,
    actor: &str,
    action: &str,
    target: Option<&str>,
    detail: Value,
    t: i64,
) -> Result<(), ApiError> {
    Ok(insert(conn, By::Account(actor), action, target, detail, t).await?)
}

/// Notes a change the server config made at a start. Such an entry has no actor, like one
/// whose actor's account was deleted since; `by: "config"` in its detail tells the two apart,
/// and only this function writes that mark.
pub(crate) async fn record_config(
    conn: &mut sqlx::AnyConnection,
    action: &str,
    target: Option<&str>,
    detail: Value,
    t: i64,
) -> sqlx::Result<()> {
    insert(conn, By::Config, action, target, detail, t).await
}

/// Notes an action the server's command line made. Such an entry has no actor; `by: "cli"`
/// in its detail says who it was, and only this function writes that mark.
pub(crate) async fn record_cli(
    conn: &mut sqlx::AnyConnection,
    action: &str,
    target: Option<&str>,
    detail: Value,
    t: i64,
) -> sqlx::Result<()> {
    insert(conn, By::Cli, action, target, detail, t).await
}

/// Notes a change the server made on its own, such as the compliance member joining a group.
/// Such an entry has no actor; `by: "system"` in its detail says so, and only this function
/// writes that mark.
pub(crate) async fn record_system(
    conn: &mut sqlx::AnyConnection,
    action: &str,
    target: Option<&str>,
    detail: Value,
    t: i64,
) -> sqlx::Result<()> {
    insert(conn, By::System, action, target, detail, t).await
}

/// The detail key that marks an entry no account made.
const BY: &str = "by";

/// Who made an entry: an account, the server config at a start, or the command line.
enum By<'a> {
    Account(&'a str),
    Config,
    Cli,
    System,
}

async fn insert(
    conn: &mut sqlx::AnyConnection,
    by: By<'_>,
    action: &str,
    target: Option<&str>,
    detail: Value,
    t: i64,
) -> sqlx::Result<()> {
    let mut fields = match detail {
        Value::Object(fields) => fields,
        _ => serde_json::Map::new(),
    };
    let actor = match by {
        By::Account(actor) => {
            fields.remove(BY);
            Some(actor)
        }
        By::Config => {
            fields.insert(BY.to_string(), Value::from("config"));
            None
        }
        By::Cli => {
            fields.insert(BY.to_string(), Value::from("cli"));
            None
        }
        By::System => {
            fields.insert(BY.to_string(), Value::from("system"));
            None
        }
    };
    crate::api::grants::record::via(conn, actor, &mut fields).await?;
    let detail = Value::Object(fields);
    crate::db::instance::audit_add(
        conn,
        &crate::db::instance::AuditRow {
            at: t,
            actor,
            action,
            target,
            detail: &detail.to_string(),
        },
    )
    .await
}

/// Drops a deleted account's name from the log (as actor, as the target of `user.*` actions,
/// of `server.add_member` and of `staff.p2p_data`, as the owner a server was made for, and
/// from recorded lists of server creators) and the display name it was created with, so a new
/// account with the same username never inherits its history.
pub(crate) async fn forget_user(
    conn: &mut sqlx::AnyConnection,
    username: &str,
) -> sqlx::Result<()> {
    let named = crate::db::instance::audit_naming(
        conn,
        SERVER_CREATORS,
        super::policy::APPLICATION_REGISTRANTS,
    )
    .await?;
    for row in &named {
        let (id, action, detail): (i64, String, String) =
            (row.try_get(0)?, row.try_get(1)?, row.try_get(2)?);
        let Some(mut fields) =
            crate::stored::Fields::parse(&detail).map(crate::stored::Fields::into_map)
        else {
            continue;
        };
        let mut changed = false;
        match action.as_str() {
            "profile.join" | "profile.leave" => {
                if let Some(Value::Array(accounts)) = fields.get_mut("accounts") {
                    let before = accounts.len();
                    accounts.retain(|account| account.as_str() != Some(username));
                    changed = accounts.len() != before;
                }
            }
            "server.create" => {
                if fields.get("owner").and_then(Value::as_str) == Some(username) {
                    fields.insert("owner".to_string(), Value::Null);
                    changed = true;
                }
            }
            _ => {
                for side in ["from", "to"] {
                    let kept = fields
                        .get(side)
                        .and_then(Value::as_str)
                        .and_then(|list| without_creator(list, username));
                    if let Some(kept) = kept {
                        fields.insert(side.to_string(), Value::from(kept));
                        changed = true;
                    }
                }
            }
        }
        if changed {
            crate::db::instance::audit_set_detail(conn, id, &Value::Object(fields).to_string())
                .await?;
        }
    }
    crate::db::instance::audit_forget(conn, username).await
}

/// One entry of the instance audit log.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = InstanceAuditEntry)]
pub struct Entry {
    /// The entry id; newer entries have higher ids.
    pub id: i64,
    /// Unix seconds.
    pub at: i64,
    /// Who did it; null for the server configuration, the command line, or an account deleted
    /// since.
    pub actor: Option<String>,
    /// What was done, for example `user.create` or `branding.change`.
    pub action: String,
    /// What it was done to: a username, a server, a setting.
    pub target: Option<String>,
    /// More about the action; its fields depend on the action.
    pub detail: Value,
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct AuditQuery {
    /// The `X-Next-Cursor` of the page before.
    cursor: Option<String>,
}

/// List the instance audit log
///
/// What site administrators, the server configuration and the command line did on the instance,
/// newest first, 50 a page. Page with `cursor` from the `X-Next-Cursor` response header.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/audit", tag = "Admin", operation_id = "admin_audit", params(AuditQuery), responses((status = 200, description = "A page of entries", body = Vec<Entry>, headers(("x-next-cursor" = String, description = "Cursor for the next page; absent on the last page"))), (status = 400, description = "An invalid cursor", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
    Query(query): Query<AuditQuery>,
) -> Result<Paged<Entry>, ApiError> {
    let admin = crate::api::admin::SiteAdmin::of(user)?;
    let AuditQuery { cursor } = query;
    let before = match cursor.as_deref().filter(|c| !c.trim().is_empty()) {
        Some(raw) => cursor_int(&decode_cursor(raw, 1)?.remove(0))?,
        None => i64::MAX,
    };
    let rows = state
        .replica(async |db| {
            Ok(crate::db::instance::audit_page(db, &admin, before, PAGE + 1).await?)
        })
        .await?;
    let more = rows.len() as i64 > PAGE;
    let mut entries = Vec::with_capacity(rows.len());
    for r in rows.iter().take(PAGE as usize) {
        let detail: String = r.try_get(5)?;
        entries.push(Entry {
            id: r.try_get(0)?,
            at: r.try_get(1)?,
            actor: r.try_get(2)?,
            action: r.try_get(3)?,
            target: r.try_get(4)?,
            detail: crate::stored::parse(&detail).unwrap_or(Value::Null),
        });
    }
    let next = match (more, entries.last()) {
        (true, Some(e)) => Some(encode_cursor(&[&e.id.to_string()])),
        _ => None,
    };
    if admin.user().principal.grant().is_some() {
        crate::api::grants::record::mask_admins(&state.db, &admin.user().username, &mut entries)
            .await?;
    }
    Ok(Paged(entries, next))
}
