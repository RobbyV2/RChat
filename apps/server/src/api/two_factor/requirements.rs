//! Required protections: what the site requires of an account (authenticator codes, a saved
//! backup phrase, a password of its own), the grace an account has from the first time a key is
//! required for it, and whether it is past that grace. The rules are the shared ones of
//! `rchat_identity::protections`; this module reads their inputs and keeps the grace rows.

use crate::api::SettingsExt as _;
use std::collections::{BTreeMap, HashMap};
use std::sync::Mutex;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use rchat_identity::protections::{
    self, Account, AdminFacts, Controls, Evaluation, GraceRow, Key, PasswordChange, Scope,
    Session as SignedIn, State as KeyState, Via,
};
use serde::Serialize;
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use crate::api::policy::{ProtectionScope, TempChange};
use crate::api::reauth::SetupSession;
use crate::api::{ApiError, ApiErrorBody, Settings};
use crate::db::User;
use crate::sso::config::SsoConfig;
use crate::state::AppState;
use crate::ws::WsEvent;

fn scope(s: ProtectionScope) -> Scope {
    match s {
        ProtectionScope::Off => Scope::Off,
        ProtectionScope::Admins => Scope::Admins,
        ProtectionScope::Everyone => Scope::Everyone,
    }
}

/// The site's controls of required protections.
pub(crate) fn controls(settings: &Settings) -> Controls {
    Controls {
        two_factor: settings.two_factor,
        backup_phrase: settings.backup_phrase,
        protection_totp: scope(settings.protection_totp),
        protection_totp_grace_hours: settings.protection_totp_grace_hours,
        protection_backup_phrase: scope(settings.protection_backup_phrase),
        protection_backup_phrase_grace_hours: settings.protection_backup_phrase_grace_hours,
        password_change: match settings.password_change {
            TempChange::Required => PasswordChange::Required,
            TempChange::Encouraged => PasswordChange::Encouraged,
        },
    }
}

/// The controls as the stored rows `rows` give them, each missing one at its default.
pub(crate) fn controls_of_rows(rows: &HashMap<String, String>) -> Controls {
    use rchat_settings::items as st;
    let read = |key: &str| rows.get(key).map(String::as_str);
    let switch = |key: &str, default: bool| match read(key) {
        Some("1" | "on") => true,
        Some("0" | "off") => false,
        Some(_) | None => default,
    };
    let number = |key: &str| read(key).and_then(|v| v.parse::<i64>().ok()).unwrap_or(72);
    let scoped = |key: &str| {
        scope(
            read(key)
                .and_then(ProtectionScope::from_text)
                .unwrap_or_default(),
        )
    };
    Controls {
        two_factor: switch(st::FEATURE_TWO_FACTOR.key(), true),
        backup_phrase: switch(st::FEATURE_BACKUP_PHRASE.key(), true),
        protection_totp: scoped(ProtectionScope::TOTP),
        protection_totp_grace_hours: number(ProtectionScope::TOTP_GRACE),
        protection_backup_phrase: scoped(ProtectionScope::PHRASE),
        protection_backup_phrase_grace_hours: number(ProtectionScope::PHRASE_GRACE),
        password_change: match read(TempChange::KEY) {
            Some("encouraged") => PasswordChange::Encouraged,
            Some(_) | None => PasswordChange::Required,
        },
    }
}

/// The facts of `user` the rules read.
pub(crate) fn account_of(user: &User) -> Account {
    Account {
        uid: user.uid,
        is_site_admin: user.staff().is_some(),
        totp_on: user.totp_at.is_some(),
        phrase_set: user.recovery_pub.is_some(),
        temp: user.temp.map(|t| protections::Temp {
            expires_at: t.expires_at,
        }),
        passwordless: user.password_hash == crate::db::NO_PASSWORD_HASH,
        sso: None,
    }
}

pub(crate) async fn grace_rows(
    conn: &mut AnyConnection,
    uid: i64,
) -> sqlx::Result<BTreeMap<Key, GraceRow>> {
    let rows =
        sqlx::query("SELECT key, required_since, grace_until FROM protection_grace WHERE uid = $1")
            .bind(uid)
            .fetch_all(&mut *conn)
            .await?;
    let mut out = BTreeMap::new();
    for row in rows {
        let Some(key) = Key::parse(&row.try_get::<String, _>(0)?) else {
            continue;
        };
        out.insert(
            key,
            GraceRow {
                required_since: row.try_get(1)?,
                grace_until: row.try_get(2)?,
            },
        );
    }
    Ok(out)
}

/// Where `user` stands with the site's required protections at `t`, keeping the grace rows:
/// a key required for the first time starts its grace now, a key met or no longer required
/// drops its row.
pub(crate) async fn evaluate(
    conn: &mut AnyConnection,
    settings: &Settings,
    user: &User,
    t: i64,
) -> sqlx::Result<Evaluation> {
    let settings = &crate::api::access_profiles::protections(conn, settings, user).await?;
    let rows = grace_rows(conn, user.uid).await?;
    let mut evaluation = assess(settings, user, t, &rows);
    let mut raced = false;
    for key in &evaluation.insert {
        let inserted = sqlx::query("INSERT INTO protection_grace(uid, key, required_since) VALUES($1, $2, $3) ON CONFLICT(uid, key) DO NOTHING")
            .bind(user.uid)
            .bind(key.name())
            .bind(t)
            .execute(&mut *conn)
            .await?;
        raced |= inserted.rows_affected() == 0;
    }
    if raced {
        // A simultaneous first request may have started the grace earlier.
        evaluation = assess(settings, user, t, &grace_rows(conn, user.uid).await?);
    }
    // A proof on one session cannot restart grace for another. Enabling an
    // authenticator does not retroactively add a code to older provider logins.
    if evaluation.remove.contains(&Key::Totp) && requires(settings, Key::Totp, user) {
        let another_needs_code = if user.totp_at.is_none() {
            true
        } else {
            sqlx::query(
                "SELECT 1 FROM tokens WHERE username=$1 AND sso_provider IS NOT NULL
                AND COALESCE(sign_in_method,'sso')='sso' AND sso_two_factor IS NULL
                AND (',' || amr || ',') NOT LIKE '%,otp,%' LIMIT 1",
            )
            .bind(&user.username)
            .fetch_optional(&mut *conn)
            .await?
            .is_some()
        };
        if another_needs_code {
            evaluation.remove.retain(|key| *key != Key::Totp);
        }
    }
    for key in &evaluation.remove {
        sqlx::query("DELETE FROM protection_grace WHERE uid = $1 AND key = $2")
            .bind(user.uid)
            .bind(key.name())
            .execute(&mut *conn)
            .await?;
    }
    Ok(evaluation)
}

/// Account-level checks are independent of any one session. Only a passwordless
/// account whose linked provider always requires MFA can meet the rule this way.
pub(crate) async fn assess_account(
    conn: &mut AnyConnection,
    sso: &SsoConfig,
    settings: &Settings,
    user: &User,
    t: i64,
) -> Result<(Evaluation, bool), ApiError> {
    let settings = &crate::api::access_profiles::protections(conn, settings, user).await?;
    let grace = grace_rows(conn, user.uid).await?;
    let managed = user.totp_at.is_none()
        && user.password_hash == crate::db::NO_PASSWORD_HASH
        && crate::sso::accounts::managed_factor(conn, sso, &user.username)
            .await?
            .is_some();
    let mut account = account_of(user);
    account.totp_on |= managed;
    let session = SignedIn {
        via: Via::Password,
        amr: Vec::new(),
    };
    Ok((
        protections::evaluate(&controls(settings), &account, &session, t, &grace, &[]),
        managed,
    ))
}

pub(crate) fn assess(
    settings: &Settings,
    user: &User,
    t: i64,
    rows: &BTreeMap<Key, GraceRow>,
) -> Evaluation {
    let mut account = account_of(user);
    let signed_in = match user.sso_two_factor {
        Some(mode) => {
            account.sso = Some(mode);
            SignedIn {
                via: Via::Sso,
                amr: vec!["mfa".into()],
            }
        }
        None if user.sso_local_otp.is_some() => SignedIn {
            via: Via::Sso,
            amr: if user.sso_local_otp == Some(true) {
                vec!["otp".into()]
            } else {
                Vec::new()
            },
        },
        None => SignedIn {
            via: Via::Password,
            amr: Vec::new(),
        },
    };
    protections::evaluate(&controls(settings), &account, &signed_in, t, rows, &[])
}

/// Only unmet requirements need a grace lookup. A live session and its current
/// account facts are always read from the primary before consulting this cache.
#[derive(Default)]
pub(crate) struct SessionCache(Mutex<Entries>);

#[derive(Default)]
struct Entries {
    generation: u64,
    accounts: HashMap<String, Vec<Cached>>,
}

struct Cached {
    stored: String,
    sso_local_otp: Option<bool>,
    account: Account,
    controls: Controls,
    since: i64,
    until: i64,
    result: Evaluation,
}

impl SessionCache {
    pub(crate) fn clear(&self) {
        let mut cache = self.0.lock().unwrap();
        cache.generation = cache.generation.wrapping_add(1);
        cache.accounts.clear();
    }

    pub(crate) fn observe(&self, event: &WsEvent) {
        let name = match event {
            WsEvent::PolicyChanged {
                scope: rchat_wire::event::PolicyScope::Account,
                username: Some(username),
                ..
            }
            | WsEvent::SiteAdminChanged {
                username: Some(username),
                ..
            } => username,
            WsEvent::PolicyChanged { .. } => return self.clear(),
            WsEvent::SettingsChanged { .. } => return self.clear(),
            WsEvent::UserUpdated { user, .. } => &user.username,
            WsEvent::ProtectionsChanged { username, .. }
            | WsEvent::TwoFactorChanged { username, .. }
            | WsEvent::TokensRevoked { username } => username,
            _ => return,
        };
        let mut cache = self.0.lock().unwrap();
        cache.generation = cache.generation.wrapping_add(1);
        cache.accounts.remove(name);
    }

    async fn lookup(
        &self,
        state: &AppState,
        user: &User,
        stored: &str,
    ) -> sqlx::Result<Evaluation> {
        let db = &state.db;
        let site = Settings::cached(db).await;
        let settings =
            crate::api::access_profiles::protections(&mut *db.acquire().await?, &site, user)
                .await?;
        let t = state.clock.unix();
        let initial = assess(&settings, user, t, &BTreeMap::new());
        if initial.insert.is_empty() {
            return Ok(initial);
        }
        let mut account = account_of(user);
        account.sso = user.sso_two_factor;
        let controls = controls(&settings);
        let generation = {
            let cache = self.0.lock().unwrap();
            if let Some(hit) = cache.accounts.get(&user.username).and_then(|sessions| {
                sessions.iter().find(|entry| {
                    entry.stored == stored
                        && entry.sso_local_otp == user.sso_local_otp
                        && entry.account == account
                        && entry.controls == controls
                        && (entry.since..entry.until).contains(&t)
                })
            }) {
                return Ok(hit.result.clone());
            }
            cache.generation
        };
        let result = load_grace(db, &settings, user, t).await?;
        let until = result
            .states
            .iter()
            .filter_map(|item| match item.state {
                KeyState::Grace { deadline } => deadline,
                KeyState::Met | KeyState::Overdue => None,
            })
            .fold(t.saturating_add(30), i64::min);
        let mut cache = self.0.lock().unwrap();
        // Never put a stale read back after an invalidation during the database call.
        if generation == cache.generation {
            if cache.accounts.len() >= 4096 && !cache.accounts.contains_key(&user.username) {
                cache
                    .accounts
                    .retain(|_, sessions| sessions.iter().any(|s| t < s.until));
            }
            if cache.accounts.len() < 4096 || cache.accounts.contains_key(&user.username) {
                let sessions = cache.accounts.entry(user.username.clone()).or_default();
                sessions.retain(|s| s.stored != stored && t < s.until);
                if sessions.len() == 16 {
                    sessions.swap_remove(0);
                }
                sessions.push(Cached {
                    stored: stored.to_owned(),
                    sso_local_otp: user.sso_local_otp,
                    account,
                    controls,
                    since: t,
                    until,
                    result: result.clone(),
                });
            }
        }
        Ok(result)
    }
}

pub(crate) async fn check_session(
    state: &AppState,
    user: &User,
    stored: &str,
) -> Result<(), ApiError> {
    let evaluation = state
        .hub
        .protections()
        .lookup(state, user, stored)
        .await
        .map_err(crate::api::auth_unavailable)?;
    refusal(&evaluation).map_or(Ok(()), Err)
}

pub(crate) async fn access(db: &crate::db::Db, user: &User, t: i64) -> sqlx::Result<Evaluation> {
    let site = Settings::cached(db).await;
    let settings =
        crate::api::access_profiles::protections(&mut *db.acquire().await?, &site, user).await?;
    let initial = assess(&settings, user, t, &BTreeMap::new());
    if initial.insert.is_empty() {
        return Ok(initial);
    }
    load_grace(db, &settings, user, t).await
}

async fn load_grace(
    db: &crate::db::Db,
    settings: &Settings,
    user: &User,
    t: i64,
) -> sqlx::Result<Evaluation> {
    let mut tx = db.begin().await?;
    let evaluation = evaluate(&mut tx, settings, user, t).await?;
    tx.commit().await?;
    Ok(evaluation)
}

/// All overdue protections, in setup order. A later deadline never hides an earlier one.
pub(crate) fn refusal(evaluation: &Evaluation) -> Option<ApiError> {
    let why = evaluation.reason?;
    let overdue: Vec<_> = evaluation
        .states
        .iter()
        .filter(|step| step.state == KeyState::Overdue)
        .map(|step| step.key)
        .collect();
    let control = match overdue.first()? {
        Key::NewPassword => crate::api::policy::TempChange::KEY,
        Key::Totp => ProtectionScope::TOTP,
        Key::BackupPhrase => ProtectionScope::PHRASE,
        Key::PasswordRules | Key::Passkey => overdue[0].name(),
    };
    Some(ApiError::setup(
        protections::restriction_text(why),
        control,
        overdue.iter().map(|key| key.name().to_string()).collect(),
    ))
}

pub(crate) async fn check(db: &crate::db::Db, user: &User, t: i64) -> Result<(), ApiError> {
    let evaluated = access(db, user, t)
        .await
        .map_err(crate::api::auth_unavailable)?;
    match refusal(&evaluated) {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Whether `key` is required of `user` by the site now.
pub(crate) fn requires(settings: &Settings, key: Key, user: &User) -> bool {
    protections::required(&controls(settings), &account_of(user), &[]).contains(&key)
}

/// One key the site requires of the account, and where the account stands with it.
#[derive(Serialize, Debug, PartialEq, Eq, ToSchema)]
pub struct RequiredProtection {
    /// `new_password`, `totp` or `backup_phrase`.
    pub key: String,
    /// What it is, in words.
    pub label: String,
    /// How to set it up. The account holder can do this themselves.
    pub how: String,
    /// `met`, `grace` (set it up by `deadline`) or `overdue` (only setting up works now).
    pub state: String,
    /// When the grace ends (unix seconds); null when met, overdue or without an end.
    pub deadline: Option<i64>,
}

/// What the site requires of the account.
#[derive(Serialize, Debug, PartialEq, Eq, ToSchema)]
pub struct ProtectionStatus {
    /// Each required key, in the order to set them up.
    pub required: Vec<RequiredProtection>,
    /// Whether the account can only finish setting up now.
    pub restricted: bool,
    /// The key to set up next; null when every one is met.
    pub next: Option<String>,
}

/// An unmet key, for `GET /api/v1/me`.
#[derive(Serialize, Debug, PartialEq, Eq, ToSchema)]
pub struct UnmetProtection {
    /// `new_password`, `totp` or `backup_phrase`.
    pub key: String,
    /// When the grace ends (unix seconds); null when overdue or without an end.
    pub deadline: Option<i64>,
}

/// The account's unmet required protections, for `GET /api/v1/me`.
#[derive(Serialize, Debug, Default, PartialEq, Eq, ToSchema)]
pub struct ProtectionSummary {
    /// The keys not met yet, in the order to set them up.
    pub unmet: Vec<UnmetProtection>,
    /// Whether the account can only finish setting up now.
    pub restricted: bool,
}

fn state_of(state: KeyState) -> (&'static str, Option<i64>) {
    match state {
        KeyState::Met => ("met", None),
        KeyState::Grace { deadline } => ("grace", deadline),
        KeyState::Overdue => ("overdue", None),
    }
}

impl ProtectionStatus {
    pub(crate) fn of(evaluation: &Evaluation) -> ProtectionStatus {
        ProtectionStatus {
            required: evaluation
                .states
                .iter()
                .map(|s| {
                    let (state, deadline) = state_of(s.state);
                    RequiredProtection {
                        key: s.key.name().to_string(),
                        label: protections::requirement(s.key).label.to_string(),
                        how: "self".to_string(),
                        state: state.to_string(),
                        deadline,
                    }
                })
                .collect(),
            restricted: evaluation.restricted,
            next: evaluation.next.map(|k| k.name().to_string()),
        }
    }
}

impl ProtectionSummary {
    pub(crate) fn of(evaluation: &Evaluation) -> ProtectionSummary {
        ProtectionSummary {
            unmet: evaluation
                .states
                .iter()
                .filter(|s| s.state != KeyState::Met)
                .map(|s| UnmetProtection {
                    key: s.key.name().to_string(),
                    deadline: state_of(s.state).1,
                })
                .collect(),
            restricted: evaluation.restricted,
        }
    }
}

/// The account's required protections now, keeping its grace rows.
pub(crate) async fn summary(
    db: &crate::db::Db,
    user: &User,
    t: i64,
) -> Result<ProtectionSummary, ApiError> {
    let settings = Settings::cached(db).await;
    let mut tx = db.begin().await?;
    let evaluation = evaluate(&mut tx, &settings, user, t).await?;
    tx.commit().await?;
    Ok(ProtectionSummary::of(&evaluation))
}

/// Read the new state and reconcile grace in the same transaction as the change. Only
/// broadcast the event after commit, so returning a one-time code never needs another read.
pub(crate) async fn changed(
    conn: &mut AnyConnection,
    settings: &Settings,
    username: &str,
    t: i64,
) -> Result<WsEvent, ApiError> {
    let mut user = crate::db::get_user(&mut *conn, username)
        .await?
        .ok_or_else(crate::api::unauthorized)?;
    user.temp = crate::db::temp_password(&mut *conn, username).await?;
    let evaluation = evaluate(conn, settings, &user, t).await?;
    crate::automations::members::rights_of_account(conn, username).await?;
    Ok(WsEvent::ProtectionsChanged {
        username: username.to_string(),
        restricted: evaluation.restricted,
        next: evaluation.next.map(|k| k.name().to_string()),
    })
}

/// The refusal of turning off a protection the site requires of the account.
pub(crate) fn required_here(key: Key) -> ApiError {
    use rchat_settings::items as st;
    match key {
        Key::BackupPhrase => ApiError::off_account(
            StatusCode::FORBIDDEN,
            "A backup phrase is required here",
            &st::PROTECTION_BACKUP_PHRASE,
        ),
        Key::Totp | Key::NewPassword | Key::Passkey | Key::PasswordRules => ApiError::off_account(
            StatusCode::FORBIDDEN,
            "Two-factor is required here",
            &st::PROTECTION_TOTP,
        ),
    }
}

/// The facts of every site admin, for the rule that a change never leaves no usable one.
pub(crate) async fn admin_facts(
    conn: &mut AnyConnection,
    password_login: bool,
    sso: &SsoConfig,
) -> Result<Vec<AdminFacts>, ApiError> {
    let rows = sqlx::query(
        "SELECT u.*, t.issued_at AS temp_issued_at, t.expires_at AS temp_expires_at,
            p.key AS pending_deletion
         FROM users u
         LEFT JOIN temp_passwords t ON t.username = u.username
         LEFT JOIN pending_purges p ON p.kind='user' AND p.self_requested=1 AND p.key=u.username
         WHERE u.is_site_admin <> 0 AND u.password_hash <> '!purging'",
    )
    .fetch_all(&mut *conn)
    .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    // A link to a provider removed from this instance cannot keep it manageable.
    let mut linked = HashMap::new();
    let links: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT l.username,l.provider,l.issuer FROM sso_links l JOIN users u ON u.username=l.username
         WHERE u.is_site_admin<>0 AND u.password_hash<>'!purging'",
    )
    .fetch_all(&mut *conn)
    .await?;
    for (username, provider, issuer) in links {
        if let Some(policy) = sso.policy(&provider, &issuer) {
            *linked.entry(username).or_insert(false) |=
                policy.two_factor == rchat_identity::signin::SsoMode::Provider;
        }
    }
    let mut settings = crate::api::site_admins::settings_on(conn).await?;
    settings.password_login = password_login;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let user = User::from_row(&row)?;
        let mut account = account_of(&user);
        let provider = linked.get(&user.username);
        if account.passwordless && provider == Some(&true) {
            account.sso = Some(rchat_identity::signin::SsoMode::Provider);
        }
        let effective =
            crate::api::access_profiles::admin_policy(conn, &user.username, &account, &settings)
                .await?;
        let password =
            crate::sso::accounts::has_password(&user) && effective.password_login().is_ok();
        out.push(AdminFacts {
            can_sign_in: user.suspended_at.is_none()
                && user.temp.is_none()
                && row
                    .try_get::<Option<String>, _>("pending_deletion")?
                    .is_none()
                && (password || provider.is_some())
                && effective
                    .required_protections()
                    .iter()
                    .all(|key| protections::met_by_account(*key, &account)),
            account,
        });
    }
    Ok(out)
}

/// Refuses a change of the site's controls from `before` to `after` that turns a requirement on
/// while its feature is off, or that would leave no usable site admin where there was one. The
/// caller holds the site-admins lock in its transaction.
pub(crate) async fn check_change(
    conn: &mut AnyConnection,
    before: &Controls,
    after: &Controls,
    password_login: bool,
    sso: &SsoConfig,
) -> Result<(), ApiError> {
    let touched = before != after;
    let admins = match touched {
        true => admin_facts(conn, password_login, sso).await?,
        false => Vec::new(),
    };
    let previous = touched.then_some((before, admins.as_slice()));
    if let Some(refusal) = protections::check_controls(after, previous) {
        return Err(ApiError::invalid(refusal.text, refusal.field));
    }
    // End grace for accounts leaving a requirement even if they never signed in while
    // it was off. A later requirement starts its own clock.
    for (key, old, new) in [
        (Key::Totp, before.protection_totp, after.protection_totp),
        (
            Key::BackupPhrase,
            before.protection_backup_phrase,
            after.protection_backup_phrase,
        ),
    ] {
        let query = match (old, new) {
            (Scope::Everyone, Scope::Admins) => {
                "DELETE FROM protection_grace WHERE key = $1 AND uid IN (SELECT uid FROM users WHERE is_site_admin = 0)"
            }
            (Scope::Everyone | Scope::Admins, Scope::Off) => {
                "DELETE FROM protection_grace WHERE key = $1"
            }
            _ => continue,
        };
        sqlx::query(query)
            .bind(key.name())
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Refuse controls that require a disabled feature before committing the startup transaction.
pub(crate) async fn check_start(conn: &mut AnyConnection) -> anyhow::Result<()> {
    let mut rows = HashMap::new();
    for row in sqlx::query(sqlx::AssertSqlSafe(crate::api::controls::ROWS_SQL.as_str()))
        .fetch_all(&mut *conn)
        .await?
    {
        rows.insert(row.try_get::<String, _>(0)?, row.try_get::<String, _>(1)?);
    }
    let controls = controls_of_rows(&rows);
    if let Some(refusal) = protections::check_controls(&controls, None) {
        let env = |key: &str| {
            crate::api::controls::Control::find(key)
                .map(|c| c.env)
                .unwrap_or("")
        };
        anyhow::bail!("{}: {}", env(refusal.field), refusal.text);
    }
    Ok(())
}

/// Check usability after loading the configured identity providers. Stale links
/// to providers from previous configurations cannot establish managed MFA.
pub(crate) async fn warn_if_no_admin(state: &AppState) -> anyhow::Result<()> {
    let settings = Settings::cached(&state.db).await;
    let controls = controls(&settings);
    let mut conn = state.db.acquire().await?;
    let admins = admin_facts(&mut conn, settings.password_login, &state.sso.config)
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.error()))?;
    if !admins.is_empty()
        && !admins
            .iter()
            .any(|f| protections::usable_admin(&controls, f, &[]))
    {
        tracing::warn!(
            "no site admin can sign in and meet the required protections; run \"rchat-server user clear-protections <name>\" for one"
        );
    }
    Ok(())
}

/// Holds the site-admins lock until the transaction ends (on Postgres; SQLite has one writer).
pub(crate) async fn hold_site_admins(conn: &mut AnyConnection) -> Result<(), ApiError> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind("site-admins")
            .execute(&mut *conn)
            .await?;
    }
    Ok(())
}

/// Get your required protections
///
/// What the site requires of the account: each key with its state (`met`, `grace` with its
/// deadline, or `overdue`), whether the account can only finish setting up now, and the key to
/// set up next. A key required for the first time starts its grace now. Requires a bearer token.
/// General rate-limit bucket.
#[utoipa::path(get, path = "/api/v1/me/protections", tag = "Account", responses((status = 200, description = "The account's required protections", body = ProtectionStatus), (status = 401, description = "Missing or unknown bearer token", body = ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = ApiErrorBody), (status = 503, description = "The token could not be checked (the database is unavailable). The session is not ended; retry later", body = ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn status(
    State(state): State<AppState>,
    SetupSession(session): SetupSession,
) -> Result<Json<ProtectionStatus>, ApiError> {
    let t = state.clock.unix();
    let settings = Settings::cached(&state.db).await;
    let mut tx = state.db.begin().await?;
    let evaluation = evaluate(&mut tx, &settings, &session.user, t).await?;
    tx.commit().await?;
    Ok(Json(ProtectionStatus::of(&evaluation)))
}

#[cfg(test)]
#[path = "requirements_tests.rs"]
mod tests;
