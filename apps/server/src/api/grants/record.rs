//! Attribute successful application requests to the grant that authorized them.
//! Request bodies, query parameters and credentials never enter activity history.
use crate::{
    api::{
        oauth::{
            principal,
            scope_map::{self, Use},
        },
        trust::gate::Resolved,
    },
    db,
    state::AppState,
};
use axum::{
    extract::{MatchedPath, Request},
    http::Method,
    response::Response,
};
use rchat_identity::scopes::{ActivityKeep, activity_keep};
use serde_json::{Map, Value};
use sqlx::AnyConnection;
use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    future::Future,
};

#[cfg(test)]
mod tests;

tokio::task_local! {
    static CURRENT:Context;
}

struct Context {
    app: String,
    owner: String,
    grant: i64,
    defaults: &'static [&'static str],
    posted: Cell<Option<i64>>,
    checked: RefCell<BTreeSet<&'static str>>,
}

/// The handler may refine a route's permission after looking up a message or
/// a conversation. Keep the actual checks, even on endpoints with mixed uses.
pub(crate) fn checked(grant: i64, permissions: &[&'static str]) {
    let _ = CURRENT.try_with(|ctx| {
        if ctx.grant == grant {
            ctx.checked.borrow_mut().extend(permissions.iter().copied());
        }
    });
}

/// A send route names the destination in its URL. Only the handler knows
/// which message was actually created, including the id of a thread reply.
pub(crate) fn posted(id: i64) {
    let _ = CURRENT.try_with(|ctx| ctx.posted.set(Some(id)));
}

pub(crate) async fn via(
    conn: &mut AnyConnection,
    actor: Option<&str>,
    fields: &mut Map<String, Value>,
) -> sqlx::Result<()> {
    let Some(app) = CURRENT
        .try_with(|ctx| {
            actor
                .filter(|a| *a == ctx.owner || *a == crate::automations::produce::STAFF)
                .map(|_| ctx.app.clone())
        })
        .ok()
        .flatten()
    else {
        return Ok(());
    };
    let name: Option<String> = sqlx::query_scalar("SELECT name FROM applications WHERE id=$1")
        .bind(&app)
        .fetch_optional(conn)
        .await?;
    fields.insert("via".into(), Value::String(app));
    if let Some(name) = name {
        fields.insert("via_name".into(), Value::String(name));
    }
    Ok(())
}

pub(crate) struct Activity {
    ctx: Context,
    action: &'static str,
    read: bool,
    place: Option<String>,
    target: Option<String>,
}

fn location(path: &str) -> (Option<String>, Option<String>) {
    let path = path
        .strip_prefix("/api/v1/")
        .unwrap_or_else(|| path.trim_start_matches('/'));
    let mut parts = path.split('/');
    let Some(kind @ ("servers" | "channels" | "dms" | "threads" | "messages" | "users" | "polls")) =
        parts.next()
    else {
        return (None, None);
    };
    let Some(at) = parts.next().filter(|at| {
        at.len() <= 64
            && !at.is_empty()
            && at
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    }) else {
        return (None, None);
    };
    let place =
        matches!(kind, "servers" | "channels" | "dms" | "threads").then(|| format!("{kind}/{at}"));
    let target = parts
        .rfind(|p| p.parse::<i64>().is_ok())
        .map(str::to_owned)
        .or_else(|| place.is_none().then(|| at.to_owned()));
    (place, target)
}

impl Activity {
    pub(crate) fn of(req: &Request) -> Option<Self> {
        let caller = req.extensions().get::<Resolved>()?.0.as_ref()?;
        let grant = caller.user.principal.grant()?;
        let app = grant.application.clone()?;
        let matched = req.extensions().get::<MatchedPath>()?;
        let action = principal::operation(req.method(), matched.as_str())?;
        let rules = scope_map::rules(action)?;
        let row = rules
            .iter()
            .find(|r| r.usage == Use::Default && r.allowed(&grant.scopes))
            .or_else(|| rules.iter().find(|r| r.allowed(&grant.scopes)))?;
        let (place, target) = location(req.uri().path());
        Some(Self {
            ctx: Context {
                app,
                owner: caller.user.username.clone(),
                grant: grant.id,
                defaults: row.permissions,
                posted: Cell::default(),
                checked: RefCell::default(),
            },
            action,
            read: matches!(*req.method(), Method::GET | Method::HEAD),
            place,
            target,
        })
    }

    pub(crate) async fn run(
        self,
        state: AppState,
        request: impl Future<Output = Response>,
    ) -> Response {
        let Self {
            ctx,
            action,
            read,
            place,
            target,
        } = self;
        let mut scoped = std::pin::pin!(CURRENT.scope(ctx, request));
        let response = scoped.as_mut().await;
        if response.status().is_success()
            && let Some(ctx) = scoped.as_mut().take_value()
        {
            let target = ctx.posted.get().map(|id| id.to_string()).or(target);
            let activity = Self {
                ctx,
                action,
                read,
                place,
                target,
            };
            if let Err(error) = activity.save(&state).await {
                tracing::warn!(%error,"could not save application activity");
            }
        }
        response
    }

    async fn save(self, state: &AppState) -> sqlx::Result<()> {
        let mut tx = db::begin_write(&state.db).await?;
        let now = state.clock.unix();
        let id = self.ctx.grant;
        if self.read {
            let mut used = self.ctx.checked.into_inner();
            if used.is_empty() {
                used.extend(self.ctx.defaults.iter().copied());
            }
            for scope in used {
                sqlx::query(
                    "INSERT INTO grant_reads(grant_id,day,scope,count) VALUES($1,$2,$3,1)
                    ON CONFLICT(grant_id,day,scope) DO UPDATE SET count=grant_reads.count+1",
                )
                .bind(id)
                .bind(now.div_euclid(86400))
                .bind(scope)
                .execute(&mut *tx)
                .await?;
            }
        } else {
            // Serialize the count and the insertion across copies. An app with
            // many grants cannot race the per-application ceiling.
            let total: Option<i64> = sqlx::query_scalar(
                "UPDATE applications SET activity_rows=activity_rows
                WHERE id=$1 AND deleted_at IS NULL RETURNING activity_rows",
            )
            .bind(&self.ctx.app)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(total) = total else { return Ok(()) };
            let details: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM grant_activity WHERE grant_id=$1")
                    .bind(id)
                    .fetch_one(&mut *tx)
                    .await?;
            match activity_keep(details.max(0) as u64, total.max(0) as u64) {
                ActivityKeep::CountsOnly => {
                    fold(&mut tx, id, now, self.action, self.place.as_deref()).await?;
                    return tx.commit().await;
                }
                ActivityKeep::FoldOldest => {
                    let (at,action,place):(i64,String,Option<String>)=sqlx::query_as(
                        "DELETE FROM grant_activity WHERE id=(SELECT MIN(id) FROM grant_activity WHERE grant_id=$1) RETURNING at,action,place")
                        .bind(id).fetch_one(&mut *tx).await?;
                    fold(&mut tx, id, at, &action, place.as_deref()).await?;
                }
                ActivityKeep::Detail => {
                    sqlx::query(
                        "UPDATE applications SET activity_rows=activity_rows+1 WHERE id=$1",
                    )
                    .bind(&self.ctx.app)
                    .execute(&mut *tx)
                    .await?;
                }
            }
            sqlx::query("INSERT INTO grant_activity(grant_id,at,action,place,target) VALUES($1,$2,$3,$4,$5)")
                .bind(id).bind(now).bind(self.action).bind(self.place).bind(self.target).execute(&mut *tx).await?;
        }
        tx.commit().await
    }
}

async fn fold(
    conn: &mut AnyConnection,
    id: i64,
    at: i64,
    action: &str,
    place: Option<&str>,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO grant_activity_days(grant_id,day,action,place,count) VALUES($1,$2,$3,$4,1)
        ON CONFLICT(grant_id,day,action,place) DO UPDATE SET count=grant_activity_days.count+1",
    )
    .bind(id)
    .bind(at.div_euclid(86400))
    .bind(action)
    .bind(place.unwrap_or(""))
    .execute(conn)
    .await?;
    Ok(())
}

/// Replace account names even in nested change lists, without making a string
/// out of the surrounding JSON or accidentally changing its field names.
fn visit_text(value: &mut Value, visitor: &mut impl FnMut(&mut String)) {
    match value {
        Value::String(text) => visitor(text),
        Value::Array(items) => {
            for item in items {
                visit_text(item, visitor);
            }
        }
        Value::Object(items) => {
            for item in items.values_mut() {
                visit_text(item, visitor);
            }
        }
        _ => {}
    }
}

pub(crate) async fn mask_admins(
    db: &db::Db,
    own: &str,
    entries: &mut Vec<crate::api::instance_audit::Entry>,
) -> sqlx::Result<()> {
    let mask = AuditMask::load(&mut *db.acquire().await?).await?;
    entries.retain_mut(|entry| mask.apply(own, entry));
    Ok(())
}

pub(crate) struct AuditMask(BTreeSet<String>);

impl AuditMask {
    pub(crate) async fn load(conn: &mut AnyConnection) -> sqlx::Result<Self> {
        let accounts: Vec<String> =
            sqlx::query_scalar("SELECT username FROM users WHERE is_site_admin=1")
                .fetch_all(conn)
                .await?;
        Ok(Self(accounts.into_iter().collect()))
    }

    pub(crate) fn apply(&self, own: &str, entry: &mut crate::api::instance_audit::Entry) -> bool {
        use rchat_identity::scopes::{AuditRow, audit_for_token};
        let mut row = AuditRow {
            actor: entry.actor.clone(),
            action: entry.action.clone(),
            target: entry.target.clone(),
            detail: Default::default(),
        };
        visit_text(&mut entry.detail, &mut |s| {
            row.detail.insert(row.detail.len().to_string(), s.clone());
        });
        let Some(mut safe) = audit_for_token(&[row], own, &self.0).pop() else {
            return false;
        };
        entry.actor = safe.actor;
        entry.target = safe.target;
        let mut index = 0usize;
        visit_text(&mut entry.detail, &mut |s| {
            *s = safe.detail.remove(&index.to_string()).unwrap_or_default();
            index += 1;
        });
        true
    }
}

/// Expiration and account deletion both release the application's allowance.
pub(crate) async fn sweep(db: &db::Db, cutoff: i64) -> sqlx::Result<()> {
    loop {
        let mut tx = db::begin_write(db).await?;
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT e.id,g.app_id FROM grant_activity e JOIN grants g ON g.id=e.grant_id
          WHERE e.at<=$1 AND g.app_id IS NOT NULL ORDER BY e.at,e.id LIMIT 500",
        )
        .bind(cutoff)
        .fetch_all(&mut *tx)
        .await?;
        let count = rows.len();
        let mut applications = std::collections::BTreeMap::<String, Vec<i64>>::new();
        for (row, app) in rows {
            applications.entry(app).or_default().push(row);
        }
        for (app, ids) in applications {
            let statement = format!(
                "DELETE FROM grant_activity WHERE id IN ({})",
                crate::api::placeholders(1, ids.len())
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(statement));
            for id in ids {
                query = query.bind(id);
            }
            let removed = query.execute(&mut *tx).await?.rows_affected() as i64;
            sqlx::query("UPDATE applications SET activity_rows=CASE WHEN activity_rows>$1 THEN activity_rows-$1 ELSE 0 END WHERE id=$2")
                .bind(removed).bind(app).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        if count < 500 {
            return Ok(());
        }
        tokio::task::yield_now().await;
    }
}
