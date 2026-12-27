//! A cap follows the validated session across hosts. HTTP requests and
//! upgraded sockets get independent scopes. The inbound Host, a username
//! supplied to a handler, and a lookup of another session confer no access.

mod rules;
#[cfg(test)]
mod tests;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeSet;

use axum::{
    extract::Request,
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::Response,
};
use rchat_access_policy::{Limit, Rows, Switch, catalog::Class};
use rchat_wire::Level;
use sqlx::{AnyConnection, Row, any::AnyRow};

use super::Address;
use crate::{
    api::{self, ApiError, Settings},
    db::{self, Db},
    state::AppState,
};
use rules::Rules;

enum Credential {
    Bearer(String),
    Media,
    Socket,
}

struct Owner {
    uid: i64,
    username: String,
    domain: i64,
    host: String,
}

struct Context {
    credential: Credential,
    owner: OnceCell<Owner>,
    denied: RefCell<BTreeSet<&'static str>>,
    signup: Cell<Option<i64>>,
}

impl Context {
    fn new(credential: Credential) -> Self {
        Self {
            credential,
            owner: OnceCell::new(),
            denied: RefCell::default(),
            signup: Cell::new(None),
        }
    }
}

tokio::task_local! {
    static ACTIVE: Context;
}

pub(super) async fn request(req: Request, next: Next) -> Response {
    let credential = api::bearer_token(req.headers()).map_or(Credential::Media, |raw| {
        Credential::Bearer(db::secret_key(raw))
    });
    ACTIVE.scope(Context::new(credential), next.run(req)).await
}

pub(super) async fn socket<F: Future>(f: F) -> F::Output {
    ACTIVE.scope(Context::new(Credential::Socket), f).await
}

fn invalid() -> sqlx::Error {
    sqlx::Error::Protocol("Invalid site address cap profile".into())
}

/// Included in live session lookups and in sensitive changes that recheck
/// that same row. No request-controlled identifiers enter these fragments.
pub(crate) const SESSION_COLUMNS: &str = "
    d.id AS session_domain,d.host AS domain_host,d.port AS domain_port,
    (SELECT value FROM profile_values WHERE profile_id=d.cap_profile_id AND key='session_max_age_secs') AS domain_session_age,
    (SELECT value FROM profile_values WHERE profile_id=d.cap_profile_id AND key='session_idle_secs') AS domain_session_idle";
pub(crate) const SESSION_JOINS: &str = "
    LEFT JOIN domain_sessions ds ON ds.token=t.token
    LEFT JOIN site_domains d ON d.id=COALESCE(ds.domain_id,(SELECT id FROM site_domains WHERE is_primary=1))
    LEFT JOIN profiles dc ON dc.id=d.cap_profile_id";
pub(crate) const SESSION_LIVE: &str = "
    (ds.domain_id IS NULL OR d.id IS NOT NULL) AND (d.id IS NULL OR d.state='active')
    AND (d.cap_profile_id IS NULL OR (dc.id IS NOT NULL AND dc.archived_at IS NULL))";

/// Called only after normal lifetime, suspension and session checks. A
/// media handle reaches the session query only after its MAC was checked.
pub(crate) fn bind(row: &AnyRow, key: &str, value: &str) -> sqlx::Result<()> {
    ACTIVE
        .try_with(|scope| {
            let selected = match &scope.credential {
                Credential::Bearer(stored) => key == "t.token" && value == stored,
                Credential::Media => key == "t.session_id",
                // Realtime uses the first frame's token. A fresh mesh or SFU
                // worker scope instead resolves its stored session handle.
                Credential::Socket => matches!(key, "t.token" | "t.session_id"),
            };
            if !selected || scope.owner.get().is_some() {
                return Ok(());
            }
            let Some(domain) = row.try_get::<Option<i64>, _>("session_domain")? else {
                return Ok(());
            };
            let addr = Address {
                host: row.try_get("domain_host")?,
                port: row
                    .try_get::<i64, _>("domain_port")?
                    .try_into()
                    .map_err(|_| invalid())?,
            };
            let host = addr.authority();
            if Address::parse(&host).as_ref() != Some(&addr) {
                return Err(invalid());
            }
            let _ = scope.owner.set(Owner {
                uid: row.try_get("uid")?,
                username: row.try_get("username")?,
                domain,
                host,
            });
            Ok(())
        })
        .unwrap_or(Ok(()))
}

fn identity<T>(f: impl FnOnce(&Owner) -> T) -> Option<T> {
    ACTIVE.try_with(|s| s.owner.get().map(f)).ok().flatten()
}

fn domain_of(name: &str) -> Option<i64> {
    identity(|o| (o.username == name).then_some(o.domain)).flatten()
}

pub(crate) fn bound() -> bool {
    identity(|_| ()).is_some()
}

/// Bind the media socket to the actual session's address, including on a
/// worker which received only the session handle. A configured site cannot
/// use a missing session binding as permission to fall back to the primary.
pub(crate) fn select_media_session(state: &AppState, user: &db::User) -> bool {
    identity(|owner| {
        owner.uid == user.uid
            && owner.username == user.username
            && super::socket_session(Some(owner.domain))
    })
    .unwrap_or_else(|| state.domains.snapshot().primary.is_none())
}

/// Registration is the only account operation that precedes issuance. It
/// may limit initial joins, but never establishes an authenticated caller.
pub(super) fn registering(id: Option<i64>) {
    let _ = ACTIVE.try_with(|s| s.signup.set(id));
}

pub(crate) async fn limit_initial_joins(
    conn: &mut AnyConnection,
    servers: &mut Vec<String>,
) -> sqlx::Result<()> {
    if let Some(id) = ACTIVE.try_with(|s| s.signup.get()).ok().flatten() {
        let n = load(conn, id).await?.limit(Limit::Memberships, 0);
        if n > 0 {
            servers.truncate(n as usize);
        }
    }
    Ok(())
}

pub(crate) async fn in_use(conn: &mut AnyConnection, id: i64) -> sqlx::Result<bool> {
    Ok(sqlx::query(
        "SELECT id FROM site_domains WHERE cap_profile_id=$1 AND state<>'disabled' LIMIT 1",
    )
    .bind(id)
    .fetch_optional(conn)
    .await?
    .is_some())
}

/// The file may release a profile while a site-managed address still refers
/// to it. Include an alias being promoted, since it keeps its restrictions.
pub(crate) async fn retained(
    conn: &mut AnyConnection,
    primary: Option<&str>,
) -> sqlx::Result<BTreeSet<i64>> {
    let promoted = primary.and_then(Address::parse);
    let rows = sqlx::query_scalar(
        "SELECT DISTINCT cap_profile_id FROM site_domains
         WHERE state<>'disabled' AND cap_profile_id IS NOT NULL
         AND (source<>'file' OR (host=$1 AND port=$2))",
    )
    .bind(promoted.as_ref().map(|a| a.host.as_str()))
    .bind(promoted.as_ref().map(|a| i64::from(a.port)))
    .fetch_all(conn)
    .await?;
    Ok(rows.into_iter().collect())
}

fn note(flag: Switch) {
    let _ = ACTIVE.try_with(|s| {
        if s.owner.get().is_some() {
            s.denied.borrow_mut().insert(flag.spec().key);
        }
    });
}

/// Only customize an existing off_account explanation for a switch this
/// authenticated owner's domain actually closed. Plain denials stay unchanged.
pub(crate) fn message(key: &str) -> Option<String> {
    ACTIVE
        .try_with(|s| {
            let owner = s.owner.get()?;
            s.denied
                .borrow_mut()
                .remove(key)
                .then(|| format!("Turned off for accounts on {}.", owner.host))
        })
        .ok()
        .flatten()
}

fn read(rows: Vec<AnyRow>) -> sqlx::Result<Rules> {
    if rows.is_empty() {
        return Err(invalid());
    }
    let mut rules = Rules::default();
    for row in rows {
        if let Some(key) = row.try_get::<Option<String>, _>(0)? {
            rules.read(&key, &row.try_get::<String, _>(1)?)?;
        }
    }
    Ok(rules)
}

async fn profile_rows(conn: &mut AnyConnection, id: i64) -> sqlx::Result<Vec<AnyRow>> {
    sqlx::query(
        "SELECT v.key,v.value FROM profiles p LEFT JOIN profile_values v ON v.profile_id=p.id
        WHERE p.id=$1 AND p.id>0 AND p.archived_at IS NULL",
    )
    .bind(id)
    .fetch_all(conn)
    .await
}

pub(super) async fn validate_profile(conn: &mut AnyConnection, id: i64) -> sqlx::Result<()> {
    read(profile_rows(conn, id).await?).map(|_| ())
}

/// Validate the supplied profile under the administrator's writer lock.
/// Keep database failures distinct from an invalid selection.
pub(super) async fn check_assignment(conn: &mut AnyConnection, id: i64) -> Result<(), ApiError> {
    let rows = profile_rows(conn, id).await?;
    read(rows)
        .map(|_| ())
        .map_err(|_| ApiError::invalid("Choose an active profile", "cap_profile"))
}

/// Read on the caller's connection, including inside conditional writes.
/// A later profile edit or domain reassignment must also affect old sockets.
async fn load(conn: &mut AnyConnection, id: i64) -> sqlx::Result<Rules> {
    let rows = sqlx::query(
        "SELECT v.key,v.value FROM site_domains d
        LEFT JOIN profiles p ON p.id=d.cap_profile_id LEFT JOIN profile_values v ON v.profile_id=p.id
        WHERE d.id=$1 AND d.state='active' AND
        (d.cap_profile_id IS NULL OR (p.id IS NOT NULL AND p.archived_at IS NULL))",
    )
    .bind(id)
    .fetch_all(conn)
    .await?;
    read(rows)
}

pub(crate) async fn restrict(
    conn: &mut AnyConnection,
    name: &str,
    defaults: &Rows,
    profile: &Rows,
    exceptions: &Rows,
) -> sqlx::Result<Option<Rows>> {
    let Some(id) = domain_of(name) else {
        return Ok(None);
    };
    Ok(load(conn, id).await?.combine(defaults, profile, exceptions))
}

pub(crate) async fn switch(
    conn: &mut AnyConnection,
    name: &str,
    flag: Switch,
    allowed: bool,
) -> sqlx::Result<bool> {
    if !allowed || flag.spec().class != Class::Cap {
        return Ok(allowed);
    }
    let Some(id) = domain_of(name) else {
        return Ok(allowed);
    };
    if load(conn, id).await?.closes(flag) {
        note(flag);
        return Ok(false);
    }
    Ok(allowed)
}

pub(crate) async fn limit(
    conn: &mut AnyConnection,
    name: &str,
    limit: Limit,
    value: u32,
) -> sqlx::Result<u32> {
    let Some(id) = domain_of(name) else {
        return Ok(value);
    };
    Ok(load(conn, id).await?.limit(limit, value))
}

/// Keep the stricter of site, account and domain session deadlines. Zero
/// retains the earlier deadline, as it means unlimited for both controls.
pub(crate) fn deadline(
    row: &AnyRow,
    mut end: Option<i64>,
    created: i64,
    used: i64,
) -> sqlx::Result<Option<i64>> {
    // Handoff's private query already refuses capped domains outright.
    if !row
        .columns()
        .iter()
        .any(|c| sqlx::Column::name(c) == "domain_session_age")
    {
        return Ok(end);
    }
    for (key, id, from) in [
        ("domain_session_age", Limit::SessionAge, created),
        ("domain_session_idle", Limit::SessionIdle, created.max(used)),
    ] {
        if let Some(raw) = row.try_get::<Option<String>, _>(key)? {
            let value = serde_json::from_str::<u32>(&raw).map_err(|_| invalid())?;
            if !id.spec().valid(value, true) {
                return Err(invalid());
            }
            if value > 0 {
                let expiry = from.saturating_add(i64::from(value)).saturating_add(1);
                end = Some(end.map_or(expiry, |prior| prior.min(expiry)));
            }
        }
    }
    Ok(end)
}

pub(super) async fn public(state: &AppState, settings: &mut Settings) {
    let Some(id) = identity(|o| o.domain) else {
        return;
    };
    let rules = async { load(&mut *state.db.acquire().await?, id).await }.await;
    match rules {
        Ok(rules) => rules.public(settings),
        Err(_) => Rules::deny().public(settings),
    }
}

pub(crate) async fn visibility(db: &Db, viewer: Option<&db::User>) -> sqlx::Result<Level> {
    let Some(id) = viewer.and_then(|u| domain_of(&u.username)) else {
        return Ok(Level::Everyone);
    };
    Ok(load(&mut *db.acquire().await?, id).await?.visibility())
}

pub(crate) async fn encryption(db: &Db, name: &str) -> Result<(), ApiError> {
    if domain_of(name).is_some()
        && !api::access_profiles::enabled(db, name, Switch::E2ee, true).await?
    {
        return Err(ApiError::off_account(
            StatusCode::NOT_FOUND,
            "Not found",
            &rchat_settings::items::E2EE,
        ));
    }
    Ok(())
}

/// Some E2EE handlers extract their site switch before their session. Only
/// resolve the presented session here; the ordinary auth extractor must
/// still validate the caller and all required protections.
pub(crate) async fn encryption_request(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if !bound()
        && let Some(token) = api::bearer_token(headers)
        && api::oauth::principal::kind(token).is_none()
        && ACTIVE.try_with(|_| ()).is_ok()
    {
        api::session_domain(state, &db::secret_key(token)).await?;
    }
    if let Some(name) = identity(|o| o.username.clone()) {
        encryption(&state.db, &name).await?;
    }
    Ok(())
}
