//! The site-admin counts and the filters they link to use the same expression, before
//! pagination. The read-only views must never start a grace period on a person's behalf.

use crate::api::SettingsExt as _;
use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use rchat_identity::protections::{
    self, Account, Controls, GraceRow, Key, PasswordChange, Scope, Session, Temp, Via,
};
use serde::Serialize;
use sqlx::{Row, any::AnyRow};
use tokio::sync::Mutex;
use utoipa::ToSchema;

use crate::api::admin::{RepairAdmin, SiteAdmin};
use crate::api::two_factor::requirements::{self, ProtectionStatus, RequiredProtection};
use crate::api::{ApiError, ApiErrorBody, Settings, UserRef};
use crate::db::Db;
use crate::sso::config::SsoConfig;
use crate::state::AppState;

/// One built protection and the accounts it currently applies to.
#[derive(Clone, Serialize, ToSchema)]
pub struct ProtectionCounts {
    /// `new_password`, `totp` or `backup_phrase`.
    pub key: String,
    /// `temporary` (temporary passwords), `off`, `admins` or `everyone`.
    pub scope: String,
    /// Setup period in hours. A temporary password has its own expiry.
    pub grace_hours: i64,
    /// Accounts that meet the requirement.
    pub met: i64,
    /// Accounts with time left to set it up.
    pub grace: i64,
    /// Accounts limited to setup.
    pub overdue: i64,
}

/// Counts shown in site administration.
#[derive(Serialize, ToSchema)]
pub struct AdminProtections {
    /// Required protections, in setup order.
    pub keys: Vec<ProtectionCounts>,
    /// No site administrator can sign in and already meets all requirements.
    pub no_usable_admin: bool,
}

/// The cache is shared by all requests on one server, never by different sites.
#[derive(Default)]
pub(crate) struct CountCache(Mutex<Option<Cached>>);

struct Cached {
    at: i64,
    controls: Controls,
    keys: Vec<ProtectionCounts>,
}

impl CountCache {
    pub(crate) async fn invalidate(&self) {
        *self.0.lock().await = None;
    }

    async fn read(
        &self,
        db: &Db,
        sso: &SsoConfig,
        controls: Controls,
        t: i64,
    ) -> Result<Vec<ProtectionCounts>, ApiError> {
        let mut guard = self.0.lock().await;
        if let Some(hit) = guard.as_ref()
            && (0..60).contains(&t.saturating_sub(hit.at))
            && hit.controls == controls
        {
            return Ok(hit.keys.clone());
        }
        let mut keys = Vec::new();
        let (managed, bindings) = managed_sql(sso, 1);
        for rule in rules(&controls, t, &managed) {
            let mut counts = ProtectionCounts {
                key: rule.key.name().to_string(),
                scope: rule.scope.to_string(),
                grace_hours: rule.hours,
                met: 0,
                grace: 0,
                overdue: 0,
            };
            if rule.scope != "off" {
                let sql = format!(
                    "SELECT status, COUNT(*) FROM (SELECT {} AS status FROM users {}
                     WHERE users.password_hash <> '!purging' AND {}) eligible GROUP BY status",
                    rule.status, rule.join, rule.required,
                );
                let mut query = sqlx::query_as::<_, (String, i64)>(sqlx::AssertSqlSafe(sql));
                if rule.key == Key::Totp {
                    for value in &bindings {
                        query = query.bind(*value);
                    }
                }
                for (status, count) in query.fetch_all(db).await? {
                    match status.as_str() {
                        "met" => counts.met = count,
                        "grace" => counts.grace = count,
                        "overdue" => counts.overdue = count,
                        _ => return Err(ApiError::internal("unknown protection state")),
                    }
                }
            }
            keys.push(counts);
        }
        *guard = Some(Cached {
            at: t,
            controls,
            keys: keys.clone(),
        });
        Ok(keys)
    }
}

/// Read protection counts
///
/// The number of required accounts meeting, setting up or overdue for each protection.
/// Counts may be up to a minute old. The usable-admin check always runs on the primary.
/// Strict rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/admin/protections", tag = "Admin", operation_id = "admin_protections", responses((status = 200, description = "Protection counts", body = AdminProtections), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 404, description = "Not a site administrator", body = ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn counts(
    State(state): State<AppState>,
    admin: RepairAdmin,
) -> Result<Json<AdminProtections>, ApiError> {
    SiteAdmin::of(admin.user)?;
    let settings = Settings::cached(&state.db).await;
    let rules = requirements::controls(&settings);
    let no_usable_admin = {
        let mut conn = state.db.acquire().await?;
        let admins =
            requirements::admin_facts(&mut conn, settings.password_login, &state.sso.config)
                .await?;
        !admins
            .iter()
            .any(|f| protections::usable_admin(&rules, f, &[]))
    };
    let keys = state
        .protection_counts
        .read(&state.db, &state.sso.config, rules, state.clock.unix())
        .await?;
    Ok(Json(AdminProtections {
        keys,
        no_usable_admin,
    }))
}

struct Rule {
    key: Key,
    hours: i64,
    scope: &'static str,
    join: &'static str,
    required: &'static str,
    status: String,
}

const TEMP: &str = "LEFT JOIN temp_passwords tp ON tp.username = users.username";
const TOTP: &str = "LEFT JOIN protection_grace ga ON ga.uid = users.uid AND ga.key = 'totp'";
const PHRASE: &str =
    "LEFT JOIN protection_grace gp ON gp.uid = users.uid AND gp.key = 'backup_phrase'";

/// Both the issuer and configured provider id must still match the link. Build
/// only placeholders here; all configuration values are bound parameters.
fn managed_sql(sso: &SsoConfig, first: usize) -> (String, Vec<&str>) {
    let mut values = Vec::new();
    let mut providers = Vec::new();
    for p in &sso.providers {
        if p.two_factor == rchat_identity::signin::SsoMode::Provider {
            let n = first + values.len();
            providers.push(format!("(l.provider=${n} AND l.issuer=${})", n + 1));
            values.extend([p.id.as_str(), p.issuer.as_str()]);
        }
    }
    if providers.is_empty() {
        return ("1=0".into(), values);
    }
    (
        format!(
            "users.password_hash='!sso' AND EXISTS (SELECT 1 FROM sso_links l WHERE l.username=users.username AND ({}))",
            providers.join(" OR ")
        ),
        values,
    )
}

fn rules(c: &Controls, t: i64, managed: &str) -> [Rule; 3] {
    let factor = |key, enabled, configured, hours: i64, join, row, met: &str| {
        let (scope, required) = match (enabled, configured) {
            (false, _) | (_, Scope::Off) => ("off", "1 = 0"),
            (true, Scope::Admins) => ("admins", "users.is_site_admin <> 0"),
            (true, Scope::Everyone) => ("everyone", "1 = 1"),
        };
        // A missing row starts its grace on first use. The admin list is not a use.
        let since = t.saturating_sub(hours.saturating_mul(3600));
        let status = format!(
            "CASE WHEN {met} THEN 'met'
             WHEN {row}.grace_until IS NOT NULL THEN CASE WHEN {row}.grace_until <= {t} THEN 'overdue' ELSE 'grace' END
             WHEN COALESCE({row}.required_since, {t}) <= {since} THEN 'overdue' ELSE 'grace' END"
        );
        Rule {
            key,
            hours,
            scope,
            join,
            required,
            status,
        }
    };
    [
        Rule {
            key: Key::NewPassword,
            hours: 0,
            scope: "temporary",
            join: TEMP,
            required: "tp.username IS NOT NULL",
            status: match c.password_change {
                PasswordChange::Required => "'overdue'".to_string(),
                PasswordChange::Encouraged => {
                    format!("CASE WHEN tp.expires_at <= {t} THEN 'overdue' ELSE 'grace' END")
                }
            },
        },
        factor(
            Key::Totp,
            c.two_factor,
            c.protection_totp,
            c.protection_totp_grace_hours,
            TOTP,
            "ga",
            &format!("users.totp_at IS NOT NULL OR ({managed})"),
        ),
        factor(
            Key::BackupPhrase,
            c.backup_phrase,
            c.protection_backup_phrase,
            c.protection_backup_phrase_grace_hours,
            PHRASE,
            "gp",
            "users.recovery_pub IS NOT NULL",
        ),
    ]
}

/// Only fixed SQL fragments and integer times enter the query. Both parts of the
/// user-supplied filter must match the names of a built requirement and a state.
pub(crate) fn list_sql<'a>(
    c: &Controls,
    sso: &'a SsoConfig,
    t: i64,
    filter: Option<&str>,
) -> Result<(String, Vec<&'a str>), ApiError> {
    // The page query binds its search string, cursor and limit in slots 1 through 3.
    let (managed, bindings) = managed_sql(sso, 4);
    let mut sql = format!(
        "SELECT users.username, users.display_name, users.avatar_kind, users.avatar_color,
            users.avatar_image, users.reply_preference, users.uid, users.is_site_admin, users.totp_at,
            CAST(CASE WHEN users.recovery_pub IS NULL THEN 0 ELSE 1 END AS BIGINT) AS has_phrase,
            CAST(CASE WHEN {managed} THEN 1 ELSE 0 END AS BIGINT) AS managed_factor,
            tp.issued_at, tp.expires_at, ga.required_since AS totp_since, ga.grace_until AS totp_until,
            gp.required_since AS phrase_since, gp.grace_until AS phrase_until,
            users.profile_id, (SELECT p.name FROM profiles p WHERE p.id=users.profile_id OR
                (users.profile_id IS NULL AND p.is_default=1)) AS profile_name
         FROM users {TEMP} {TOTP} {PHRASE}
         WHERE (lower(users.username) LIKE $1 ESCAPE '\\' OR lower(users.display_name) LIKE $1 ESCAPE '\\')
         AND users.password_hash <> '!purging'"
    );
    if let Some(value) = filter.filter(|s| !s.is_empty()) {
        let bad = || {
            ApiError::invalid(
                "Expected a required protection and state, such as totp:grace",
                "protection",
            )
        };
        let (key, state) = value.split_once(':').ok_or_else(bad)?;
        let rule = rules(c, t, &managed)
            .into_iter()
            .find(|r| r.key.name() == key)
            .ok_or_else(bad)?;
        let status = match state {
            "met" => "'met'",
            "grace" => "'grace'",
            "overdue" => "'overdue'",
            _ => return Err(bad()),
        };
        sql.push_str(&format!(
            " AND {} AND ({}) = {status}",
            rule.required, rule.status
        ));
    }
    Ok((sql, bindings))
}

/// An account in the site administrator's list.
#[derive(Serialize, ToSchema)]
pub struct AdminListedAccount {
    /// Stable account number for selecting access rules.
    #[serde(default)]
    pub uid: i64,
    /// Null for Default.
    pub profile_id: Option<i64>,
    /// The internal name, available to site administrators only.
    pub profile_name: Option<String>,
    /// Public account details.
    #[serde(flatten)]
    pub user: UserRef,
    /// How the second factor is met.
    #[serde(default)]
    pub two_factor: String,
    /// Whether the account has a backup phrase.
    #[serde(default)]
    pub phrase: bool,
    /// Whether the account has a temporary password.
    #[serde(default)]
    pub temporary: bool,
    /// Required protections and their state.
    #[serde(default)]
    pub protections: Vec<RequiredProtection>,
}

pub(crate) fn factor_name(on: bool, managed: bool) -> String {
    match (on, managed) {
        (true, _) => "on",
        (false, true) => "provider",
        _ => "off",
    }
    .to_string()
}

pub(crate) fn listed(
    row: &AnyRow,
    user: UserRef,
    c: &Controls,
    t: i64,
) -> Result<AdminListedAccount, ApiError> {
    let managed = row.try_get::<i64, _>("managed_factor")? != 0;
    let account = Account {
        uid: row.try_get("uid")?,
        is_site_admin: row.try_get::<i64, _>("is_site_admin")? != 0,
        totp_on: row.try_get::<Option<i64>, _>("totp_at")?.is_some(),
        phrase_set: row.try_get::<i64, _>("has_phrase")? != 0,
        temp: match row.try_get::<Option<i64>, _>("issued_at")? {
            Some(_) => Some(Temp {
                expires_at: row.try_get("expires_at")?,
            }),
            None => None,
        },
        passwordless: managed,
        sso: managed.then_some(rchat_identity::signin::SsoMode::Provider),
    };
    let mut grace = BTreeMap::new();
    for (key, since, until) in [
        (Key::Totp, "totp_since", "totp_until"),
        (Key::BackupPhrase, "phrase_since", "phrase_until"),
    ] {
        if let Some(required_since) = row.try_get::<Option<i64>, _>(since)? {
            grace.insert(
                key,
                GraceRow {
                    required_since,
                    grace_until: row.try_get(until)?,
                },
            );
        }
    }
    let session = Session {
        via: if managed { Via::Sso } else { Via::Password },
        amr: Vec::new(),
    };
    let evaluation = protections::evaluate(c, &account, &session, t, &grace, &[]);
    Ok(AdminListedAccount {
        uid: account.uid,
        profile_id: row.try_get("profile_id")?,
        profile_name: row.try_get("profile_name")?,
        user,
        two_factor: factor_name(account.totp_on, managed),
        phrase: account.phrase_set,
        temporary: account.temp.is_some(),
        protections: ProtectionStatus::of(&evaluation).required,
    })
}
