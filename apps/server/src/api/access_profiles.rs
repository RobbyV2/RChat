//! Policies belong to a stable account id. The site, the profile and individual
//! exceptions are combined by the same resolver for the account view and writes.
use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use rchat_access_policy::catalog::{self, Class};
use rchat_access_policy::decide::List;
use rchat_access_policy::resolve::{Exceptions, Servers, Warning};
use rchat_access_policy::{Effective, Limit, Profile, Rows, Site, Switch};
use rchat_identity::protections::Account;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};
use utoipa::{IntoParams, ToSchema};

use super::access::{joining::Joined, not_found};
use super::admin::SiteAdmin;
use super::reauth::{AuthedSession, ReAuthBody, SetupSession};
use super::two_factor::requirements;
use super::{ApiError, ApiErrorBody, Authed, OkResp, ProfanityTarget, Settings, SettingsExt, ok};
use crate::db::{self, Db};
use crate::infrastructure::domains::caps;
use crate::limits::Limits;
use crate::state::AppState;

mod bulk;
pub(crate) mod content;
mod editor;
pub(crate) mod events;
mod jobs;
pub(crate) mod p2p;
pub(crate) mod social;
pub(crate) use bulk::*;
pub(crate) use editor::*;
pub(crate) use jobs::run_due;

fn account(uid: i64, is_site_admin: bool) -> Account {
    Account {
        uid,
        is_site_admin,
        totp_on: false,
        phrase_set: false,
        temp: None,
        passwordless: false,
        sso: None,
    }
}

fn site(settings: &Settings, limits: Option<&Limits>) -> Site {
    let mut settings: Rows =
        serde_json::from_value(json!(settings)).expect("settings are an object");
    // These services have no corresponding instance toggle. Inherit their
    // existing availability. Local plugin permissions still apply separately.
    for key in [
        "letters",
        "letters_files",
        "plugins",
        "plugin_repos",
        "plugin_full_access",
        "plugin_signals",
        "plugin_sync",
    ] {
        settings.entry(key.to_owned()).or_insert(Value::Bool(true));
    }
    settings
        .entry("letters_remote".to_owned())
        .or_insert(json!("open"));
    let mut limits: Rows = limits
        .map(|l| {
            l.rows()
                .into_iter()
                .filter_map(|(setting, n)| n.map(|n| (setting.env.to_owned(), Value::from(n))))
                .collect()
        })
        .unwrap_or_default();
    // The current write limit must not invalidate a previously accepted list.
    // Read all existing rows up to the absolute registry maximum.
    limits.insert("PROFILE_SERVERS_MAX".into(), json!(5000));
    Site {
        settings,
        limits,
        ..Site::default()
    }
}

#[derive(Default)]
struct Layers {
    defaults: Rows,
    profile: Rows,
    exceptions: Rows,
    restricted: Option<Rows>,
    missing: bool,
}

impl Layers {
    fn resolve(&self, mut site: Site, who: &Account) -> Effective {
        site.defaults.clone_from(&self.defaults);
        let profile = if self.missing {
            Profile::Missing
        } else if self.profile.is_empty() {
            Profile::Default
        } else {
            Profile::Named(&self.profile)
        };
        site.resolve(
            who,
            profile,
            Some(Exceptions {
                uid: who.uid,
                values: self.restricted.as_ref().unwrap_or(&self.exceptions),
            }),
        )
    }

    fn read(&mut self, row: sqlx::any::AnyRow) -> sqlx::Result<()> {
        let kind: String = row.try_get(0)?;
        let key: String = row.try_get(1)?;
        let value: String = row.try_get(2)?;
        let rows = match kind.as_str() {
            "default" => &mut self.defaults,
            "profile" => &mut self.profile,
            "exception" => &mut self.exceptions,
            "missing" => {
                self.missing = true;
                return Ok(());
            }
            _ => return Err(sqlx::Error::Protocol("Unknown account policy layer".into())),
        };
        if key == "list" || key == "auto" {
            let key = if key == "list" {
                "servers_listed"
            } else {
                "servers_auto_join"
            };
            if let Value::Array(items) = rows.entry(key.into()).or_insert_with(|| json!([])) {
                items.push(value.into());
            }
        } else {
            // Malformed stored JSON is deliberately distinct from an absent option.
            rows.insert(key, serde_json::from_str(&value).unwrap_or(Value::Null));
        }
        Ok(())
    }
}

async fn layers(
    conn: &mut AnyConnection,
    name: &str,
    profile: Option<i64>,
) -> sqlx::Result<Layers> {
    read_layers(conn, name, profile, true).await
}

async fn read_layers(
    conn: &mut AnyConnection,
    name: &str,
    profile: Option<i64>,
    include_servers: bool,
) -> sqlx::Result<Layers> {
    let mut out = Layers::default();
    // An empty username resolves a prospective profile before account creation.
    let rows = sqlx::query(
        "WITH who AS (SELECT profile_id,uid FROM users WHERE username=$1
                      UNION ALL SELECT CAST($2 AS BIGINT), CAST(NULL AS BIGINT) WHERE $1=''),
              selected AS (SELECT p.id,CASE WHEN p.is_default=1 THEN 'default' ELSE 'profile' END AS src
                           FROM profiles p WHERE p.is_default=1 OR p.id=(SELECT profile_id FROM who))
         SELECT s.src,v.key,v.value FROM selected s JOIN profile_values v ON v.profile_id=s.id
         UNION ALL SELECT s.src,'list',l.server FROM selected s JOIN profile_servers l ON l.profile_id=s.id WHERE $3=1 AND l.listed=1
         UNION ALL SELECT s.src,'auto',l.server FROM selected s JOIN profile_servers l ON l.profile_id=s.id WHERE $3=1 AND l.auto_join=1
         UNION ALL SELECT 'exception',v.key,v.value FROM who w JOIN user_policy v ON v.uid=w.uid
         UNION ALL SELECT 'missing','','' FROM who w WHERE w.profile_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM selected s WHERE s.id=w.profile_id)"
    )
    .bind(name)
    .bind(profile)
    .bind(i64::from(include_servers))
    .fetch_all(&mut *conn)
    .await?;
    for row in rows {
        out.read(row)?;
    }
    out.restricted =
        caps::restrict(conn, name, &out.defaults, &out.profile, &out.exceptions).await?;
    Ok(out)
}

pub(crate) async fn policy_in(
    conn: &mut AnyConnection,
    name: &str,
    settings: &Settings,
    limits: Option<&Limits>,
) -> sqlx::Result<Effective> {
    let layers = layers(conn, name, None).await?;
    Ok(layers.resolve(site(settings, limits), &account(0, false)))
}

pub(crate) async fn policy_for(db: &Db, name: &str) -> sqlx::Result<Effective> {
    let settings = Settings::cached(db).await;
    policy_in(&mut *db.acquire().await?, name, &settings, None).await
}

pub(crate) async fn prepare_registration(
    conn: &mut AnyConnection,
    profile_id: Option<i64>,
    defaults: &[String],
    extra: &[String],
) -> Result<(Option<String>, Vec<String>), ApiError> {
    prepare_account(conn, profile_id, defaults, extra, true).await
}

pub(crate) async fn prepare_managed(
    conn: &mut AnyConnection,
    profile_id: Option<i64>,
    defaults: &[String],
) -> Result<(Option<String>, Vec<String>), ApiError> {
    prepare_account(conn, profile_id, defaults, &[], false).await
}

async fn prepare_account(
    conn: &mut AnyConnection,
    profile_id: Option<i64>,
    defaults: &[String],
    extra: &[String],
    password_required: bool,
) -> Result<(Option<String>, Vec<String>), ApiError> {
    let labels =
        sqlx::query("SELECT label FROM profiles WHERE id=$1 OR ($1 IS NULL AND is_default=1)")
            .bind(profile_id)
            .fetch_optional(&mut *conn)
            .await?
            .ok_or_else(not_found)?;
    let password =
        sqlx::query_scalar::<_, String>("SELECT value FROM settings WHERE key='password_login'")
            .fetch_optional(&mut *conn)
            .await?;
    let mut site = Site::default();
    site.settings.insert(
        "password_login".to_owned(),
        json!(password.is_none_or(|v| v == "1" || v == "on")),
    );
    site.settings
        .insert("default_servers".to_owned(), json!(defaults));
    site.limits
        .insert("PROFILE_SERVERS_MAX".into(), json!(5000));
    let layers = layers(conn, "", profile_id).await?;
    let effective = layers.resolve(site, &account(0, false));
    if password_required && effective.password_login().is_err() {
        return Err(ApiError::invalid(
            "Accounts with this profile can't sign in with a password.",
            "profile_id",
        ));
    }
    let mut seen = BTreeSet::new();
    let mut assigned: Vec<_> = defaults
        .iter()
        .filter(|s| effective.auto_join().contains(*s))
        .chain(effective.auto_join())
        .chain(extra.iter())
        .filter(|s| effective.listed(s) && seen.insert(*s))
        .cloned()
        .collect();
    if let Some(raw) = layers.profile.get("servers_per_account") {
        let cap = raw.as_u64().unwrap_or(1);
        if cap > 0 {
            assigned.truncate(cap as usize);
        }
    }
    caps::limit_initial_joins(conn, &mut assigned).await?;
    Ok((labels.try_get(0)?, assigned))
}

/// Additional requirements on an administrator. The caller checks instance
/// floors separately, including a proposed change before it commits.
pub(crate) async fn admin_policy(
    conn: &mut AnyConnection,
    name: &str,
    account: &Account,
    settings: &Settings,
) -> sqlx::Result<Effective> {
    let layers = layers(conn, name, None).await?;
    let mut site = site(settings, None);
    site.settings.insert("protection_totp".into(), json!("off"));
    site.settings
        .insert("protection_backup_phrase".into(), json!("off"));
    Ok(layers.resolve(site, account))
}

/// A server the account can see in one of its policy lists.
#[derive(Serialize, ToSchema)]
pub struct AccessServer {
    /// Server key used in API paths and as the cursor for the next page.
    key: String,
    /// Display name to show alongside the key.
    name: String,
}

/// One page of a policy list, limited to servers visible to the account.
#[derive(Serialize, ToSchema)]
pub struct AccessServers {
    /// Number of visible servers in the whole list, including earlier pages.
    count: usize,
    /// Up to 50 visible servers ordered by key.
    items: Vec<AccessServer>,
    /// If true, request the same list again with the last item's key as the cursor.
    more: bool,
}

/// The signed-in account's effective rules after applying instance settings,
/// profile choices and individual exceptions. Private profile identifiers stay hidden.
#[derive(Serialize, ToSchema)]
pub struct AccountPolicy {
    /// Optional public label for the account's access rules.
    label: Option<String>,
    /// Optional explanation or instructions from the instance administrator.
    message: Option<String>,
    /// Effective switches, choices and limits by key. `required_protections` lists
    /// the account protections that the user must set up.
    #[schema(value_type = BTreeMap<String, Value>)]
    values: Rows,
    /// Keys for disabled features, restricted choices and required protections.
    restricted: Vec<String>,
    /// Protection keys that cannot be required while their features are disabled.
    unenforceable: Vec<String>,
    /// Combined profile and account revision. Changes to instance settings or
    /// server visibility may change the result without changing this number.
    rev: i64,
    /// First page of the visible allowlist. Empty when server scope is `any`.
    listed: AccessServers,
    /// First page of visible servers the policy assigns automatically.
    auto_join: AccessServers,
}

async fn visible_servers(
    state: &AppState,
    name: &str,
    effective: &Effective,
    list: List,
    after: Option<&str>,
) -> Result<AccessServers, ApiError> {
    let keys = match list {
        List::Listed => effective.listed_keys(),
        List::AutoJoin => Some(effective.auto_join()),
    };
    let Some(keys) = keys.filter(|k| !k.is_empty()) else {
        return Ok(AccessServers {
            items: vec![],
            count: 0,
            more: false,
        });
    };
    let reading = super::access::Reading::now(&state.db).await;
    let listed = Joined::listed_sql(&Settings::cached(&state.db).await);
    let sql = format!(
        "SELECT s.name,s.display_name FROM servers s WHERE s.name IN ({}) AND COALESCE(s.password_hash,'') <> '!purging'
         AND (EXISTS(SELECT 1 FROM members m WHERE m.username=$1 AND m.server=s.name AND {listed})
             OR ($2=1 AND ({}))) ORDER BY s.name",
        super::placeholders(3, keys.len()),
        reading.readable_sql()
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(name)
        .bind(i64::from(effective.listed_keys().is_none()));
    for key in keys {
        q = q.bind(key);
    }
    let rows = q.fetch_all(&state.db).await?;
    let count = rows.len();
    let mut items = Vec::new();
    for row in rows {
        let key: String = row.try_get(0)?;
        if after.is_none_or(|k| key.as_str() > k) {
            items.push(AccessServer {
                key,
                name: row.try_get(1)?,
            });
        }
    }
    let more = items.len() > 50;
    items.truncate(50);
    Ok(AccessServers { count, items, more })
}

#[derive(Deserialize, IntoParams)]
pub struct PolicyPage {
    /// Select `listed` for the allowlist or `auto_join` for automatic memberships.
    list: String,
    /// Last server key from the previous page of this list. Omit for the first page.
    cursor: Option<String>,
}

/// List servers named by your access policy that you can currently see.
///
/// Continue either list from `GET /api/v1/me/policy`. Each page contains up to 50
/// entries after the cursor. Both the count and the items exclude hidden servers.
#[utoipa::path(get,path="/api/v1/me/policy/servers",tag="Account",params(PolicyPage),responses((status=200,description="Visible servers",body=AccessServers),(status=400,description="Invalid list",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn account_policy_servers(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Query(page): Query<PolicyPage>,
) -> Result<Json<AccessServers>, ApiError> {
    let list = match page.list.as_str() {
        "listed" => List::Listed,
        "auto_join" => List::AutoJoin,
        _ => return Err(ApiError::invalid("Choose listed or auto_join", "list")),
    };
    let effective = account_policy_of(&state, &session.user).await?;
    Ok(Json(
        visible_servers(
            &state,
            &session.user.username,
            &effective,
            list,
            page.cursor.as_deref(),
        )
        .await?,
    ))
}

pub(crate) async fn account_policy_of(
    state: &AppState,
    user: &db::User,
) -> Result<Effective, ApiError> {
    let mut site = site(&Settings::cached(&state.db).await, Some(&state.limits));
    site.settings.insert(
        "default_servers".into(),
        json!(
            super::policy::Policy::cached(&state.db)
                .await
                .default_servers
        ),
    );
    let mut conn = state.db.acquire().await?;
    Ok(layers(&mut conn, &user.username, None)
        .await?
        .resolve(site, &requirements::account_of(user)))
}

/// Get the effective controls, limits, and visible server lists of your account.
///
/// Use these values to explain which actions are available to the signed-in user.
/// Each server list starts with up to 50 entries. Use `GET /api/v1/me/policy/servers`
/// to continue a list whose `more` field is true.
#[utoipa::path(get,path="/api/v1/me/policy",tag="Account",responses((status=200,description="Effective policy",body=AccountPolicy),(status=404,description="Account not available",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn account_policy(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
) -> Result<Json<AccountPolicy>, ApiError> {
    let user = session.user;
    let effective = account_policy_of(&state, &user).await?;
    let row=sqlx::query("SELECT p.label,p.message,p.rev+u.policy_rev FROM users u JOIN profiles p ON p.id=u.profile_id OR (u.profile_id IS NULL AND p.is_default=1) WHERE u.username=$1 AND u.uid=$2").bind(&user.username).bind(user.uid).fetch_optional(&state.db).await?.ok_or_else(not_found)?;
    let mut values = effective.values();
    let restricted = restricted_keys(&values);
    values.insert(
        "required_protections".into(),
        json!(
            effective
                .required_protections()
                .iter()
                .map(|k| k.name())
                .collect::<Vec<_>>()
        ),
    );
    let unenforceable = effective
        .warnings()
        .iter()
        .filter_map(|w| match w {
            Warning::Unenforceable(k) => Some(k.name().to_owned()),
            _ => None,
        })
        .collect();
    Ok(Json(AccountPolicy {
        label: row.try_get(0)?,
        message: row.try_get(1)?,
        rev: row.try_get(2)?,
        values,
        restricted,
        unenforceable,
        listed: visible_servers(&state, &user.username, &effective, List::Listed, None).await?,
        auto_join: visible_servers(&state, &user.username, &effective, List::AutoJoin, None)
            .await?,
    }))
}

fn restricted_keys(values: &Rows) -> Vec<String> {
    let mut keys: Vec<_> = Switch::ALL
        .iter()
        .map(|s| s.spec())
        .filter(|s| values.get(s.key).and_then(Value::as_bool) == Some(s.deny))
        .map(|s| s.key.to_owned())
        .collect();
    keys.extend(
        catalog::WORDS
            .iter()
            .filter(|w| values.get(w.key).and_then(Value::as_str) != w.choices.first().copied())
            .map(|w| w.key.to_owned()),
    );
    keys.extend(
        catalog::FLOORS
            .iter()
            .filter(|&&k| values.get(k) == Some(&Value::Bool(true)))
            .map(|k| (*k).to_owned()),
    );
    keys.sort();
    keys
}

/// Resolve a single switch on the caller's locked connection. An invalid value
/// is a denial. Account controls use the instance as their default, while cap
/// controls can never turn a disabled service back on.
pub(crate) async fn enabled_in(
    conn: &mut AnyConnection,
    name: &str,
    flag: Switch,
    site_enabled: bool,
) -> sqlx::Result<bool> {
    let spec = flag.spec();
    if spec.class == Class::Cap && !site_enabled {
        return Ok(false);
    }
    let raw=sqlx::query_scalar::<_,Option<String>>(
        "SELECT CASE WHEN u.profile_id IS NOT NULL AND p.id IS NULL THEN 'null'
            ELSE COALESCE(e.value,v.value,CASE WHEN $3=1 THEN d.value END) END
         FROM users u LEFT JOIN profiles p ON p.id=u.profile_id
         LEFT JOIN user_policy e ON e.uid=u.uid AND e.key=$2
         LEFT JOIN profile_values v ON v.profile_id=u.profile_id AND v.key=$2
         LEFT JOIN profile_values d ON d.profile_id=(SELECT id FROM profiles WHERE is_default=1) AND d.key=$2
         WHERE u.username=$1")
        .bind(name).bind(spec.key).bind(i64::from(spec.class!=Class::Account)).fetch_optional(&mut *conn).await?.flatten();
    let allowed = raw.map_or(site_enabled, |v| {
        serde_json::from_str(&v).unwrap_or(spec.deny)
    });
    caps::switch(conn, name, flag, allowed).await
}

pub(crate) async fn enabled(db: &Db, name: &str, flag: Switch, site: bool) -> sqlx::Result<bool> {
    enabled_in(&mut *db.acquire().await?, name, flag, site).await
}

/// Keep the ordinary disabled-site response. Only explain a profile refusal
/// when it is the caller's own account and the service is otherwise on.
pub(crate) async fn for_caller(
    db: &Db,
    name: &str,
    flag: Switch,
    site: bool,
    control: &'static rchat_settings::Switch,
) -> Result<bool, ApiError> {
    let allowed = enabled(db, name, flag, site).await?;
    if site && !allowed {
        return Err(super::policy::left_out(control, not_found()));
    }
    Ok(allowed)
}

/// Derive setup requirements with the administrator floor evaluated for this
/// account. The same settings feed both the session cache and the grace writer.
pub(crate) async fn protections(
    conn: &mut AnyConnection,
    settings: &Settings,
    user: &db::User,
) -> sqlx::Result<Settings> {
    use crate::api::policy::{ProtectionScope, TempChange};
    use rchat_identity::protections::Key;
    let rows = layers(conn, &user.username, None).await?;
    if !rows.missing
        && rows.defaults.is_empty()
        && rows.profile.is_empty()
        && rows.exceptions.is_empty()
    {
        return Ok(*settings);
    }
    let effective = rows.resolve(site(settings, None), &requirements::account_of(user));
    let mut account = *settings;
    account.backup_phrase = effective.enabled(Switch::BackupPhrase);
    for key in effective.required_protections() {
        match key {
            Key::NewPassword => account.password_change = TempChange::Required,
            Key::Totp => account.protection_totp = ProtectionScope::Everyone,
            Key::BackupPhrase => account.protection_backup_phrase = ProtectionScope::Everyone,
            Key::Passkey | Key::PasswordRules => {}
        }
    }
    Ok(account)
}

pub(crate) async fn account_limit(
    conn: &mut AnyConnection,
    name: &str,
    limit: Limit,
    site: i64,
) -> sqlx::Result<i64> {
    let spec = limit.spec();
    let raw=sqlx::query_scalar::<_,Option<String>>(
        "SELECT CASE WHEN u.profile_id IS NOT NULL AND p.id IS NULL THEN 'null' ELSE COALESCE(e.value,v.value) END
         FROM users u LEFT JOIN profiles p ON p.id=u.profile_id LEFT JOIN user_policy e ON e.uid=u.uid AND e.key=$2
         LEFT JOIN profile_values v ON v.profile_id=u.profile_id AND v.key=$2 WHERE u.username=$1"
    ).bind(name).bind(spec.key).fetch_optional(&mut *conn).await?.flatten();
    let value = spec.for_account(raw.as_deref(), site as u32);
    Ok(i64::from(caps::limit(conn, name, limit, value).await?))
}

/// REST and sockets must agree on the first second a session is no longer
/// valid. A damaged profile value keeps the site's own session lifetime.
pub(crate) fn session_ends(row: &sqlx::any::AnyRow, limits: &Limits) -> sqlx::Result<Option<i64>> {
    let created: i64 = row.try_get("session_created_at")?;
    let used: Option<i64> = row.try_get("session_used_at")?;
    let mut end = limits.session_ends(created, used);
    for (id, key, from) in [
        (Limit::SessionAge, "profile_session_age", created),
        (
            Limit::SessionIdle,
            "profile_session_idle",
            used.unwrap_or(created).max(created),
        ),
    ] {
        let raw = row.try_get::<Option<String>, _>(key)?;
        let seconds = id.spec().for_account(raw.as_deref(), 0);
        if seconds > 0 {
            let deadline = from.saturating_add(i64::from(seconds)).saturating_add(1);
            end = Some(end.map_or(deadline, |t| t.min(deadline)));
        }
    }
    caps::deadline(row, end, created, used.unwrap_or(created))
}

pub(crate) async fn allows_dm(db: &Db, from: &str, to: &str) -> Result<(), ApiError> {
    use crate::api::blocks::NOT_ACCEPTING;
    if from == to {
        return Ok(());
    }
    let mut conn = db.acquire().await?;
    if !enabled_in(&mut conn, from, Switch::DmWrites, true).await? {
        return Err(ApiError::profile_off(
            "DMs are off for your account.",
            "dm_writes",
        ));
    }
    if !enabled_in(&mut conn, to, Switch::DmWrites, true).await? {
        return Err(ApiError::conflict(StatusCode::FORBIDDEN, NOT_ACCEPTING));
    }
    Ok(())
}

pub(crate) async fn direct_allowed(
    db: &Db,
    from: &str,
    to: &str,
) -> Result<(bool, bool), ApiError> {
    use rchat_access_policy::catalog::Direct;
    if from == to {
        return Ok((true, true));
    }
    let a = policy_for(db, from).await?.direct();
    let b = policy_for(db, to).await?.direct();
    let friends = matches!(a, Direct::Friends) || matches!(b, Direct::Friends);
    let friends = friends && super::friends::are_friends(db, from, to).await?;
    let shared = matches!(a, Direct::Servers) || matches!(b, Direct::Servers);
    let shared = if shared {
        let both = Joined::shared_sql(&Settings::cached(db).await);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT 1 FROM members a JOIN members b ON a.server=b.server
             WHERE a.username=$1 AND b.username=$2 AND {both} LIMIT 1"
        )))
        .bind(from)
        .bind(to)
        .fetch_optional(db)
        .await?
        .is_some()
    } else {
        false
    };
    let allows = |v| match v {
        Direct::Everyone => true,
        Direct::Friends => friends,
        Direct::Servers => shared,
        Direct::Nobody => false,
    };
    Ok((allows(a), allows(b)))
}

pub(crate) async fn letters_allowed<'a>(
    conn: &mut AnyConnection,
    name: &str,
    hosts: impl IntoIterator<Item = &'a str>,
    files: bool,
) -> sqlx::Result<bool> {
    let mut site = Site::default();
    site.settings.insert("letters".to_string(), json!(true));
    site.settings
        .insert("letters_remote".to_string(), json!("open"));
    site.settings
        .insert("letters_files".to_string(), json!(true));
    let policy = read_layers(conn, name, None, false)
        .await?
        .resolve(site, &account(0, false));
    if !policy.enabled(Switch::Letters) || (files && !policy.enabled(Switch::LetterFiles)) {
        return Ok(false);
    }
    match policy.remote() {
        catalog::Remote::Open => Ok(true),
        catalog::Remote::Off => Ok(hosts.into_iter().next().is_none()),
        catalog::Remote::Listed => {
            crate::fed::hosts_listed(conn, &hosts.into_iter().collect()).await
        }
    }
}

#[cfg(test)]
mod tests;
