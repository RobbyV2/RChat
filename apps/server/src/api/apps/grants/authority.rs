//! Reconstruct a member from current state on the already locked connection.
//! An absent maker cannot supply an SSO session's additional factor.
use super::{
    Actor, AnyConnection, ApiError, App, MAX_DEPTH, MAX_DURATION, Row, held, not_found, records,
    rules, server_only, store,
};
use crate::api::access::{perms::Perm, plain_member_perms_in};
use std::sync::Arc;

pub(super) async fn live(
    conn: &mut AnyConnection,
    app: &App,
    uid: i64,
    now: i64,
) -> Result<Actor, ApiError> {
    server_only(app)?;
    let (name, owner) = store::member(conn, app, uid, now).await?;
    let bits = plain_member_perms_in(conn, &app.server, &name).await?;
    let mut actor = Actor {
        name,
        owner,
        manager: bits & Perm::ManageApps as i64 != 0,
        now,
        ..Default::default()
    };
    actor.bind(&app.definition);
    actor.grants = Arc::new(held(conn, app, &actor, uid).await?);
    Ok(actor)
}

pub(super) async fn caller(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
) -> Result<Actor, ApiError> {
    let mut current = live(conn, app, uid, actor.now).await?;
    // Do not reinterpret a manager's session as an ordinary member under
    // negated predicates when the durable second-factor proof is absent.
    if current.name != actor.name || (actor.manager && !current.manager) {
        return Err(not_found());
    }
    current.manager = actor.manager;
    current.owner &= actor.owner;
    current.bind(&app.definition);
    current.pepper.clone_from(&actor.pepper);
    Ok(current)
}

/// The verified issuer and the limits of one transfer on the checked record.
#[derive(Clone, Copy, Debug)]
pub(super) struct Authority {
    /// Stable account number of the issuer.
    pub uid: i64,
    /// Exact parent grant id, absent only for a verified manager.
    pub source: Option<i64>,
    /// Number of grants in the chain through the issuer.
    pub depth: i64,
    /// Latest allowed child expiry in Unix milliseconds.
    pub expires: Option<i64>,
}

impl Authority {
    pub(super) fn expiry(
        &self,
        now: i64,
        requested: Option<i64>,
        regrant: bool,
    ) -> Result<Option<i64>, ApiError> {
        if self.depth >= MAX_DEPTH || (regrant && self.depth + 1 == MAX_DEPTH) {
            return Err(ApiError::invalid(
                "The delegation limit has been reached.",
                "can_regrant",
            ));
        }
        if requested.is_some_and(|end| {
            end <= now
                || end > now.saturating_add(MAX_DURATION)
                || self.expires.is_some_and(|limit| end > limit)
        }) {
            return Err(ApiError::invalid(
                "Choose a future expiry within the issuer's authority and 365 days.",
                "expires",
            ));
        }
        Ok(requested.or(self.expires))
    }

    pub(super) async fn check_bar(
        &self,
        conn: &mut AnyConnection,
        app: &App,
        scope: &str,
        target: i64,
    ) -> Result<(), ApiError> {
        if sqlx::query(
            "SELECT 1 FROM app_grant_bars WHERE app=$1 AND scope=$2 AND uid=$3 AND depth<$4",
        )
        .bind(app.id)
        .bind(scope)
        .bind(target)
        .bind(self.depth)
        .fetch_optional(conn)
        .await?
        .is_some()
        {
            return Err(not_found());
        }
        Ok(())
    }
}

// Only an explicitly transferable grant for the exact record and privilege
// can confer this authority. Old grants have no authority row and cannot.
pub(super) async fn find(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    scope: &str,
    privilege: &str,
) -> Result<Option<Authority>, ApiError> {
    if !rules::privilege(&app.definition, privilege) {
        return Ok(None);
    }
    if actor.manager {
        return Ok(Some(Authority {
            uid,
            source: None,
            depth: 0,
            expires: None,
        }));
    }
    let Some(row) = sqlx::query(
        "SELECT g.id,a.depth,g.expires_at FROM app_grants g
         JOIN app_grant_authority a ON a.grant_id=g.id
         WHERE g.app=$1 AND g.scope=$2 AND g.uid=$3 AND g.privilege=$4
           AND (g.expires_at IS NULL OR g.expires_at>$5) AND a.can_regrant=1 AND a.depth<$6",
    )
    .bind(app.id)
    .bind(scope)
    .bind(uid)
    .bind(privilege)
    .bind(actor.now)
    .bind(MAX_DEPTH)
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(Authority {
        uid,
        source: Some(row.try_get("id")?),
        depth: row.try_get("depth")?,
        expires: row.try_get("expires_at")?,
    }))
}

pub(super) async fn issue(
    conn: &mut AnyConnection,
    app: &App,
    actor: &Actor,
    uid: i64,
    scope: &str,
    privilege: &str,
) -> Result<(String, Authority), ApiError> {
    let current = caller(conn, app, actor, uid).await?;
    let scope = records::read(conn, app, &current, scope).await?.id;
    if !rules::privilege(&app.definition, privilege) {
        return Err(ApiError::invalid("Unknown app privilege.", "priv"));
    }
    let authority = find(conn, app, &current, uid, &scope, privilege)
        .await?
        .ok_or_else(not_found)?;
    Ok((scope, authority))
}
