//! A remembered grant is usable only while the account, the application,
//! the scopes and the return host still match what the person approved.
use super::*;
use rchat_identity::scopes::{Ask, Grant};
use sqlx::{AnyConnection, Row};
use std::collections::BTreeSet;

const REMEMBER_SECS: i64 = 180 * 86400;

pub(in crate::api::oauth) struct Previous {
    id: i64,
    permissions: Grant,
}

fn set(value: Option<String>) -> Result<Option<BTreeSet<String>>, ApiError> {
    value
        .map(|s| serde_json::from_str(&s).map_err(ApiError::internal))
        .transpose()
}

pub(in crate::api::oauth) async fn previous(
    conn: &mut AnyConnection,
    uid: i64,
    client: &Client,
    now: i64,
) -> Result<Option<Previous>, ApiError> {
    let Some(row) = sqlx::query(
        "SELECT id,app_rev,scopes,servers,joins,hosts,COALESCE(last_used_at,updated_at) AS seen
        FROM grants WHERE uid=$1 AND app_id=$2 AND kind='application' AND revoked_at IS NULL",
    )
    .bind(uid)
    .bind(&client.id)
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };
    let permissions = Grant {
        application_rev: row.try_get("app_rev")?,
        scopes: row
            .try_get::<String, _>("scopes")?
            .split_ascii_whitespace()
            .map(str::to_owned)
            .collect(),
        servers: set(row.try_get("servers")?)?,
        joins: set(row.try_get("joins")?)?.unwrap_or_default(),
        hosts: set(row.try_get("hosts")?)?.unwrap_or_default(),
        revoked: row.try_get::<i64, _>("seen")? <= now - REMEMBER_SECS,
    };
    Ok(Some(Previous {
        id: row.try_get("id")?,
        permissions,
    }))
}

impl Previous {
    pub(in crate::api::oauth) fn covers(
        &self,
        request: &Authorization,
        client: &Client,
        servers: &[String],
        joins: &[String],
    ) -> bool {
        // No join names means "any server", not an empty subset. A grant
        // restricted to named servers cannot cover that request silently.
        if request.scopes.iter().any(|s| s == "servers.join")
            && joins.is_empty()
            && !self.permissions.joins.is_empty()
        {
            return false;
        }
        let ask = Ask {
            scopes: request.scopes.clone(),
            servers: servers.to_vec(),
            joins: joins.to_vec(),
            host: request.host(),
            application_rev: client.identity_rev,
            webhook: request.scopes.iter().any(|s| s == "webhook.incoming"),
            from_client: request
                .scopes
                .iter()
                .any(|s| scopes::scope_def(s).is_some_and(|d| d.from_client)),
        };
        scopes::covers(Some(&self.permissions), &ask)
    }
    pub(in crate::api::oauth) fn servers(&self) -> Vec<String> {
        self.permissions.servers.iter().flatten().cloned().collect()
    }
}

pub(in crate::api::oauth) struct Selection {
    pub scopes: Vec<String>,
    pub servers: Vec<String>,
    pub joins: Vec<String>,
}

pub(in crate::api::oauth) async fn store(
    conn: &mut AnyConnection,
    uid: i64,
    host: Option<String>,
    client: &Client,
    selection: &Selection,
    prior: Option<Previous>,
    now: i64,
) -> Result<i64, ApiError> {
    let mut hosts: BTreeSet<_> = host.into_iter().collect();
    let scopes = selection.scopes.join(" ");
    let servers = serde_json::to_string(&selection.servers).map_err(ApiError::internal)?;
    let joins = serde_json::to_string(&selection.joins).map_err(ApiError::internal)?;
    let id = if let Some(old) = prior {
        if !old.permissions.revoked && old.permissions.application_rev == client.identity_rev {
            hosts.extend(old.permissions.hosts);
        }
        // A token cannot acquire new places when another consent changes
        // the set of selected servers or joins on its shared grant.
        let selected = Some(selection.servers.iter().cloned().collect::<BTreeSet<_>>());
        let joined = selection.joins.iter().cloned().collect::<BTreeSet<_>>();
        if old.permissions.servers != selected
            || old.permissions.joins != joined
            || old.permissions.revoked
        {
            sqlx::query(
                "UPDATE grant_tokens SET revoked_at=$1 WHERE grant_id=$2 AND revoked_at IS NULL",
            )
            .bind(now)
            .bind(old.id)
            .execute(&mut *conn)
            .await?;
        }
        // A new decision supersedes any pending approval for this grant.
        // A replacement application leaf requires its own signed selection.
        crate::e2ee::application::disable(conn, None, Some(old.id), now).await?;
        crate::api::grants::narrow_tokens(conn, old.id, &scopes).await?;
        sqlx::query("UPDATE grants SET scopes=$1,servers=$2,joins=$3,hosts=$4,app_rev=$5,updated_at=$6,last_used_at=$6 WHERE id=$7")
            .bind(scopes).bind(servers).bind(joins).bind(serde_json::to_string(&hosts).map_err(ApiError::internal)?)
            .bind(client.identity_rev).bind(now).bind(old.id).execute(conn).await?;
        old.id
    } else {
        let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM grants WHERE uid=$1 AND kind='application' AND revoked_at IS NULL")
            .bind(uid).fetch_one(&mut *conn).await?;
        if count >= 100 {
            return Err(ApiError::conflict(
                StatusCode::CONFLICT,
                "Remove an application before connecting another",
            ));
        }
        sqlx::query_scalar("INSERT INTO grants(uid,app_id,kind,scopes,servers,joins,hosts,app_rev,created_at,updated_at,last_used_at)
            VALUES($1,$2,'application',$3,$4,$5,$6,$7,$8,$8,$8) RETURNING id")
            .bind(uid).bind(&client.id).bind(scopes).bind(servers).bind(joins)
            .bind(serde_json::to_string(&hosts).map_err(ApiError::internal)?)
            .bind(client.identity_rev).bind(now).fetch_one(conn).await?
    };
    Ok(id)
}
