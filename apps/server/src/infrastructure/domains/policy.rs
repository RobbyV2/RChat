//! Request views are applied to caller-owned copies. Site cache entries,
//! administrative edits and broadcasts always keep the unmodified site value.

use sqlx::{AnyConnection, Row};
use std::sync::Arc;

use crate::api::{
    self, ApiError, PublicSettings, Settings, brand, features::Registration, policy::Policy,
};
use crate::db::{self, Db};
use crate::state::AppState;

use super::{CURRENT, Domain, current};

fn servers(raw: &str) -> Vec<String> {
    raw.split(',')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

impl Domain {
    fn settings(&self, mut site: Settings) -> Settings {
        let flag =
            |name: &str, default: bool| self.settings.get(name).map_or(default, |raw| raw == "1");
        if let Some(value) = self.settings.get("registration") {
            site.registration = Registration::parse(value).unwrap_or(Registration::Closed);
        }
        // These controls gate access elsewhere as well. No host name alone
        // may turn on password or guest access barred by the site.
        site.password_login &= flag("password_login", true);
        site.guests_enabled &= flag("guests_enabled", true);
        site.public_reading &= flag("public_reading", true);
        site.onboarding = flag("onboarding", site.onboarding);
        site.client_other_instances = flag("client_other_instances", site.client_other_instances);
        site
    }

    fn brand(&self, site: &mut brand::Stored) {
        let own = brand::Stored::of(&self.settings, self.assets.clone());
        macro_rules! overlay {
            ($($key:ident => $field:ident),+ $(,)?) => {
                $(if self.settings.contains_key(brand::$key) {
                    site.$field = own.$field;
                })+
            };
        }
        overlay!(INSTANCE_NAME => instance_name, APP_NAME => app_name, SHORT_NAME => short_name,
            ABOUT => about, LINKS => links, LOGIN_NOTE => login_note, SUGGESTIONS => suggestions);
        site.assets.extend(own.assets);
    }
}

pub(crate) fn settings(site: Settings) -> Settings {
    current().map_or(site, |domain| domain.settings(site))
}

pub(crate) fn password_allowed() -> bool {
    current().is_none_or(|domain| {
        domain
            .settings
            .get("password_login")
            .is_none_or(|v| v == "1")
    })
}

pub(crate) fn guests_allowed() -> bool {
    current().is_none_or(|d| d.settings.get("guests_enabled").is_none_or(|v| v == "1"))
}

pub(crate) fn public_reading_allowed() -> bool {
    current().is_none_or(|d| d.settings.get("public_reading").is_none_or(|v| v == "1"))
}

pub(crate) fn alias() -> bool {
    current().is_some_and(|domain| !domain.primary)
}

/// Only public views follow a supplied session. A token on a sign-up or
/// sign-in request must never select that request's registration policy.
async fn view(state: &AppState) -> Option<Arc<Domain>> {
    let fallback = current()?;
    let key = CURRENT
        .try_with(|request| request.view_session.clone())
        .ok()
        .flatten();
    let Some(key) = key else {
        return Some(fallback);
    };
    let id = api::session_domain(state, &key).await.ok().flatten();
    id.and_then(|id| {
        CURRENT
            .try_with(|request| request.catalog.by_id.get(&id).cloned())
            .ok()
            .flatten()
    })
    .or(Some(fallback))
}

pub(crate) async fn public_settings(state: &AppState, mut site: PublicSettings) -> PublicSettings {
    let Some(domain) = view(state).await else {
        return site;
    };
    site.settings = domain.settings(site.settings);
    super::caps::public(state, &mut site.settings).await;
    if !site.settings.guests_enabled || !site.settings.public_reading {
        site.guest_servers.clear();
    } else if let Some(raw) = domain.settings.get("default_servers") {
        // Keep private server names off the public wire, even for an admin.
        site.guest_servers = api::access::readable_by_name(&state.db, &servers(raw))
            .await
            .unwrap_or_default();
    }
    site
}

pub(crate) async fn brand_for(state: &AppState) -> brand::Stored {
    let mut brand = Policy::cached(&state.read()).await.brand.clone();
    if let Some(domain) = view(state).await {
        domain.brand(&mut brand);
    }
    brand
}

pub(crate) async fn asset(db: &Db, kind: brand::Asset) -> sqlx::Result<Option<(Vec<u8>, String)>> {
    if let Some(domain) = current()
        && domain.assets.contains_key(kind.as_str())
        && let Some(image) = sqlx::query_as(
            "SELECT bytes,etag FROM domain_brand_assets WHERE domain_id=$1 AND kind=$2",
        )
        .bind(domain.id)
        .bind(kind.as_str())
        .fetch_optional(db)
        .await?
    {
        return Ok(Some(image));
    }
    db::instance::brand(db, kind.as_str()).await
}

pub(crate) struct Signup {
    pub(crate) mode: Registration,
    pub(crate) profile: Option<i64>,
    pub(crate) defaults: Vec<String>,
    pub(crate) primary: bool,
}

/// Serialize issuance with retirement of this domain. A session created
/// concurrently must either precede retirement's sign-out or be refused.
async fn hold(conn: &mut AnyConnection, domain: &Domain) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT id FROM site_domains WHERE id=$1 FOR SHARE")
            .bind(domain.id)
            .execute(conn)
            .await?;
    }
    Ok(())
}

/// Read the authoritative mode, defaults and profile together under the
/// registration locks. A stale in-memory view can never authorize a spend.
pub(crate) async fn signup(conn: &mut AnyConnection) -> Result<Signup, ApiError> {
    signup_terms(conn, true).await
}

/// A provider uses the same locked domain, sign-up profile and defaults as
/// password registration. Its own sign-up gate evaluates the returned mode.
pub(crate) async fn provider_signup(conn: &mut AnyConnection) -> Result<Signup, ApiError> {
    signup_terms(conn, false).await
}

async fn signup_terms(conn: &mut AnyConnection, password: bool) -> Result<Signup, ApiError> {
    let domain = current();
    if let Some(domain) = &domain {
        hold(conn, domain).await?;
    }
    let row = sqlx::query(
        "SELECT d.is_primary,d.signup_profile_id,
            COALESCE((SELECT value FROM domain_settings WHERE domain_id=d.id AND key='registration'),
                     (SELECT value FROM settings WHERE key='registration'),'open') AS registration,
            COALESCE((SELECT value FROM domain_settings WHERE domain_id=d.id AND key='default_servers'),
                     (SELECT value FROM settings WHERE key='default_servers'),$2) AS defaults,
            (SELECT value FROM domain_settings WHERE domain_id=d.id AND key='password_login') AS password
         FROM (SELECT CAST($1 AS BIGINT) AS id) q LEFT JOIN site_domains d ON d.id=q.id
         WHERE q.id IS NULL OR (d.state='active' AND (d.cap_profile_id IS NULL OR EXISTS
            (SELECT 1 FROM profiles WHERE id=d.cap_profile_id AND archived_at IS NULL)))")
        .bind(domain.as_ref().map(|d| d.id)).bind(db::BUILTIN_SERVER)
        .fetch_optional(conn).await?.ok_or_else(api::access::not_found)?;
    if password
        && row
            .try_get::<Option<String>, _>("password")?
            .is_some_and(|v| v != "1")
    {
        return Err(api::access::not_found());
    }
    let mode = Registration::parse(&row.try_get::<String, _>("registration")?)
        .ok_or_else(api::access::not_found)?;
    super::caps::registering(domain.as_ref().map(|d| d.id));
    Ok(Signup {
        mode,
        profile: row.try_get("signup_profile_id")?,
        defaults: servers(&row.try_get::<String, _>("defaults")?),
        primary: domain.is_none() || row.try_get::<Option<i64>, _>("is_primary")? == Some(1),
    })
}

pub(crate) async fn before_factor(db: &Db, username: &str, password: bool) -> Result<(), ApiError> {
    if current().is_some() {
        check_signin(&mut *db.acquire().await?, username, password).await?;
    }
    Ok(())
}

/// Called after successful credential verification, before asking for a
/// second factor, and again inside the transaction that writes a session.
pub(crate) async fn check_signin(
    conn: &mut AnyConnection,
    username: &str,
    password: bool,
) -> Result<(), ApiError> {
    let Some(domain) = current() else {
        return Ok(());
    };
    hold(conn, &domain).await?;
    let row = sqlx::query(
        "SELECT d.signin_rule,d.signin_profiles,COALESCE(a.domain_id,(SELECT id FROM site_domains WHERE is_primary=1)) AS home,
            COALESCE(u.profile_id,(SELECT id FROM profiles WHERE is_default=1)) AS profile,
            (SELECT value FROM domain_settings WHERE domain_id=d.id AND key='password_login') AS password
         FROM site_domains d JOIN users u ON u.username=$2 LEFT JOIN domain_accounts a ON a.username=u.username
         WHERE d.id=$1 AND d.state='active' AND (d.cap_profile_id IS NULL OR EXISTS
             (SELECT 1 FROM profiles WHERE id=d.cap_profile_id AND archived_at IS NULL))")
        .bind(domain.id).bind(username).fetch_optional(conn).await?
        .ok_or_else(api::auth::invalid_credentials)?;
    let allowed = match row.try_get::<String, _>("signin_rule")?.as_str() {
        "any" => true,
        "made_here" => row.try_get::<Option<i64>, _>("home")? == Some(domain.id),
        "profiles" => {
            let profile = row.try_get::<Option<i64>, _>("profile")?;
            let allowed = row.try_get::<String, _>("signin_profiles")?;
            serde_json::from_str::<Vec<i64>>(&allowed)
                .is_ok_and(|ids| profile.is_some_and(|id| ids.contains(&id)))
        }
        _ => false,
    };
    if !allowed
        || password
            && row
                .try_get::<Option<String>, _>("password")?
                .is_some_and(|v| v != "1")
    {
        return Err(api::auth::invalid_credentials());
    }
    Ok(())
}

pub(crate) async fn record_home(conn: &mut AnyConnection, username: &str) -> sqlx::Result<()> {
    // Host commands have no request and use the primary. A site without
    // PUBLIC_URL gets its first home bindings when it gains a primary.
    sqlx::query(
        "INSERT INTO domain_accounts(username,domain_id) SELECT $1,id FROM site_domains
        WHERE id=COALESCE($2,(SELECT id FROM site_domains WHERE is_primary=1))",
    )
    .bind(username)
    .bind(current().map(|domain| domain.id))
    .execute(conn)
    .await?;
    Ok(())
}

pub(crate) async fn record_session(conn: &mut AnyConnection, token: &str) -> sqlx::Result<()> {
    if let Some(domain) = current() {
        sqlx::query("INSERT INTO domain_sessions(token,domain_id) VALUES($1,$2)")
            .bind(db::secret_key(token))
            .bind(domain.id)
            .execute(conn)
            .await?;
    }
    Ok(())
}
