use super::flow::{self, AppCode, Confirmation};
use crate::api::ApiError;
use crate::api::SettingsExt as _;
#[cfg(test)]
use crate::db::now;
use crate::state::AppState;
use crate::ws::WsEvent;

use crate::api::{Settings, UserRef, auth, features::Registration, names};
use crate::db::{AvatarKind, Db, NO_PASSWORD_HASH, User, secret_key};
use crate::infrastructure::domains;
use axum::http::StatusCode;
use rchat_identity::signin::{Proof, Sso, SsoMode, sso_trusted};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The persisted lookup key for an opaque, case-sensitive OIDC subject or session ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct OidcKey(String);

impl OidcKey {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for OidcKey {
    type Error = &'static str;

    fn try_from(encoded: String) -> Result<Self, Self::Error> {
        if encoded.len() == 64
            && encoded
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(encoded))
        } else {
            Err("Invalid OIDC lookup key")
        }
    }
}

/// Hash the exact claim bytes once, including opaque IDs that already look like a digest.
pub fn oidc_key(raw: &str) -> OidcKey {
    OidcKey(hex::encode(Sha256::digest(raw.as_bytes())))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Identity {
    pub provider: String,
    pub issuer: String,
    pub subject: OidcKey,
    pub username_claim: Option<String>,
    pub display: Option<String>,
    pub groups: Vec<String>,
    #[serde(default)]
    pub groups_missing: bool,
    pub sid: Option<OidcKey>,
}

#[allow(clippy::large_enum_variant)] // The exchange returns the profile of the committed session.
pub enum SignIn {
    Session {
        user: User,
        created: bool,
        confirmation: Option<Confirmation>,
        token: String,
    },
    NeedsUsername {
        suggestion: Option<String>,
        reason: NameIssue,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NameIssue {
    Taken,
    Invalid,
}

pub fn clean_username(raw: &str) -> Option<String> {
    let local: String = raw
        .trim()
        .split('@')
        .next()?
        .chars()
        .filter(|c| !c.is_control())
        .collect();
    let name: String = local.trim().chars().take(crate::api::NAME_MAX).collect();
    (!name.is_empty()).then_some(name)
}

pub async fn display_from_claim(db: &Db, raw: &str) -> Result<Option<String>, ApiError> {
    if raw.contains('@') {
        return Ok(None);
    }
    let clipped: String = raw.trim().chars().take(auth::DISPLAY_NAME_MAX).collect();
    match auth::shaped_display_name(db, &clipped).await {
        Ok(name) => Ok(Some(name)),
        Err(e) if e.status() == StatusCode::BAD_REQUEST => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn user_name_key(raw: &str) -> String {
    hex::encode(Sha256::digest(raw.trim().to_lowercase().as_bytes()))
}
pub fn has_password(user: &User) -> bool {
    !user.password_hash.starts_with('!')
}
pub async fn may_set_password(state: &AppState, user: &User) -> Result<bool, ApiError> {
    Ok(crate::api::access_profiles::enabled(
        &state.db,
        &user.username,
        rchat_access_policy::Switch::PasswordLogin,
        Settings::cached(&state.db).await.password_login,
    )
    .await?)
}
fn suspended() -> ApiError {
    ApiError::locked_by("This account is suspended", "suspension", None)
}

/// A managed account relies on its provider only while its password is disabled and
/// that exact issuer is configured to enforce MFA on every sign-in.
pub(crate) async fn managed_factor(
    conn: &mut sqlx::AnyConnection,
    config: &super::config::SsoConfig,
    username: &str,
) -> Result<Option<String>, ApiError> {
    if !config
        .providers
        .iter()
        .any(|p| p.two_factor == SsoMode::Provider)
        && !config
            .forward
            .as_ref()
            .is_some_and(|p| p.two_factor == SsoMode::Provider)
    {
        return Ok(None);
    }
    let links: Vec<(String,String)> = sqlx::query_as(
        "SELECT l.provider, l.issuer FROM sso_links l JOIN users u ON u.username=l.username WHERE l.username=$1 AND u.password_hash=$2 ORDER BY l.provider",
    ).bind(username).bind(NO_PASSWORD_HASH).fetch_all(conn).await?;
    Ok(links.into_iter().find_map(|(id, issuer)| {
        config
            .policy(&id, &issuer)
            .filter(|p| p.two_factor == SsoMode::Provider)
            .map(|p| p.name.to_owned())
    }))
}

#[cfg(test)]
pub async fn sign_in(
    state: &AppState,
    id: &Identity,
    picked: Option<&str>,
) -> Result<SignIn, ApiError> {
    login(state, id, picked, None, None).await
}

/// Called after consuming a one-use exchange code and checking its verifier.
pub(crate) async fn exchange(
    state: &AppState,
    app: &AppCode,
    picked: Option<&str>,
    confirm_as: Option<&str>,
) -> Result<SignIn, ApiError> {
    login(state, &app.identity, picked, Some(app), confirm_as).await
}

async fn login(
    state: &AppState,
    id: &Identity,
    picked: Option<&str>,
    app: Option<&AppCode>,
    confirm_as: Option<&str>,
) -> Result<SignIn, ApiError> {
    for _ in 0..2 {
        if let Some(result) = sign_in_once(state, id, picked, app, confirm_as).await? {
            return Ok(result);
        }
    }
    Err(ApiError::conflict(
        StatusCode::FORBIDDEN,
        "Sign-in changed. Try again",
    ))
}

async fn linked_username(
    conn: &mut sqlx::AnyConnection,
    id: &Identity,
) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("SELECT username FROM sso_links WHERE issuer=$1 AND subject=$2")
        .bind(&id.issuer)
        .bind(id.subject.as_str())
        .fetch_optional(conn)
        .await
}

/// JIT and SCIM take the same creation locks and read the current defaults on
/// the writer. A renamed server's old key must not survive in a cached list.
pub(crate) async fn lock_managed_creation(
    conn: &mut sqlx::AnyConnection,
) -> sqlx::Result<Vec<String>> {
    let stored =
        crate::db::instance::setting(&mut *conn, crate::api::policy::DEFAULT_SERVERS).await?;
    let defaults: Vec<_> = stored
        .as_deref()
        .unwrap_or(crate::db::BUILTIN_SERVER)
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect();
    auth::lock_account_creation(conn, &defaults).await?;
    Ok(defaults)
}

pub(crate) async fn first_is_admin(
    conn: &mut sqlx::AnyConnection,
    state: &AppState,
    settings: &Settings,
) -> Result<bool, ApiError> {
    let (_, exclusive) =
        crate::api::site_admins::policy(conn, state.limits.site_admins_min).await?;
    Ok(settings.registration == Registration::Open
        && !exclusive
        && !crate::infrastructure::domains::alias())
}

// None means a link changed concurrently. Drop all tentative account writes and
// resolve the issuer/subject pair again in a new transaction.
async fn sign_in_once(
    state: &AppState,
    id: &Identity,
    picked: Option<&str>,
    app: Option<&AppCode>,
    confirm_as: Option<&str>,
) -> Result<Option<SignIn>, ApiError> {
    let config = &state.sso.config;
    let provider = config
        .policy(&id.provider, &id.issuer)
        .ok_or_else(|| ApiError::conflict(StatusCode::FORBIDDEN, "Unknown sign-in provider"))?;
    let display = match (&id.display, provider.sync_profile) {
        (Some(raw), true) => display_from_claim(&state.db, raw).await?,
        _ => None,
    };
    let sealer = crate::crypt::secrets::Sealer::of(&state.db).await?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    super::groups::lock_assignments(&mut tx).await?;
    if let Some(app) = app {
        domains::providers::lock_selection(&mut tx).await?;
        app.check_domain(state, &mut tx).await?;
    }
    let mut linked = linked_username(&mut tx, id).await?;
    if let Some(username) = confirm_as
        && linked.as_deref() != Some(username)
    {
        return Err(ApiError::conflict(
            StatusCode::FORBIDDEN,
            "Account does not match linked sign-in",
        ));
    }
    let directory_login =
        config.scim.as_ref().and_then(|s| s.provider.as_ref()) == Some(&id.provider);
    let mut defaults = Vec::new();
    let mut domain_signup = None;
    if linked.is_none() {
        // A concurrent first login may have committed while this transaction
        // waited for registration's server and username locks.
        if domains::alias() && provider.forward.is_none() {
            let signup = domains::provider_signup(&mut tx).await?;
            auth::lock_account_creation(&mut tx, &signup.defaults).await?;
            defaults = signup.defaults;
            domain_signup = Some((signup.mode, signup.profile));
        } else {
            defaults = lock_managed_creation(&mut tx).await?;
        }
        linked = linked_username(&mut tx, id).await?;
    } else if display.is_some() || directory_login {
        // Group writes enumerate cached claimants under this same lock.
        crate::db::lock_new_usernames(&mut tx).await?;
    }
    let t = state.clock.unix();
    let already_linked = linked.is_some();
    let mut username = linked;
    if username.is_none() && directory_login {
        let found: Vec<String> = sqlx::query_scalar(
            "SELECT s.username FROM scim_users s JOIN users u ON u.username = s.username
             WHERE s.external_key = $1 AND s.deleted_at IS NULL
             AND NOT EXISTS(SELECT 1 FROM sso_links l WHERE l.username = s.username AND l.issuer = $2)
             LIMIT 2",
        )
        .bind(id.subject.as_str())
        .bind(&id.issuer)
        .fetch_all(&mut *tx)
        .await?;
        username = match <[String; 1]>::try_from(found) {
            Ok([only]) => Some(only),
            Err(_) => None,
        };
    }
    let mut joined = None;
    let username = match username {
        Some(key) => key,
        None => {
            // Re-read after acquiring the registration locks. Closing sign-up or
            // switching to codes must also affect a login already in progress.
            let settings = crate::api::site_admins::settings_on(&mut tx).await?;
            let mode = domain_signup.map_or(settings.registration, |(mode, _)| mode);
            if !provider.auto_create || !mode.provider_signup() {
                return Err(ApiError::off_site(
                    StatusCode::FORBIDDEN,
                    "New accounts are closed",
                    &rchat_settings::items::AUTH_REGISTRATION,
                ));
            }
            if let Some(proxy) = provider.forward
                && proxy.first.as_ref() != Some(&id.subject)
                && crate::db::accounts::any_account(&mut tx).await? == 0
            {
                return Err(crate::api::access::not_found());
            }
            let suggestion = picked
                .map(str::to_owned)
                .or_else(|| id.username_claim.as_deref().and_then(clean_username));
            let Some(name) = suggestion.as_deref() else {
                return Ok(Some(SignIn::NeedsUsername {
                    suggestion: None,
                    reason: NameIssue::Invalid,
                }));
            };
            let key = match auth::check_new_username(&mut tx, &settings, name).await {
                Ok(key) => key,
                Err(e) if picked.is_none() && e.status() == StatusCode::BAD_REQUEST => {
                    let reason = match e.error() {
                        "Username is taken"
                        | "Username is banned"
                        | "Content blocked by profanity filter" => NameIssue::Taken,
                        _ => NameIssue::Invalid,
                    };
                    return Ok(Some(SignIn::NeedsUsername { suggestion, reason }));
                }
                Err(e) => return Err(e),
            };
            let shown = match display.as_deref() {
                Some(shown) if names::refusal(&mut tx, &key, shown).await?.is_none() => shown,
                _ => name,
            };
            let first_is_admin = first_is_admin(&mut tx, state, &settings).await?;
            joined = Some(
                auth::add_account(
                    &mut tx,
                    &state.limits,
                    &[],
                    auth::NewAccount {
                        username: &key,
                        display_name: shown,
                        password_hash: NO_PASSWORD_HASH,
                        password_kind: "text",
                        avatar_kind: AvatarKind::Identicon,
                        avatar_color: None,
                        first_is_admin,
                    },
                    t,
                )
                .await?,
            );
            if let Some((_, Some(profile))) = domain_signup {
                domains::providers::assign_signup(&mut tx, &key, profile).await?;
            }
            key
        }
    };
    // Keep suspension and purge ordered with the link/profile write.
    let row = sqlx::query("UPDATE users SET suspended_at = suspended_at WHERE username=$1 AND suspended_at IS NULL AND password_hash <> '!purging' RETURNING *")
        .bind(&username).fetch_optional(&mut *tx).await?.ok_or_else(suspended)?;
    let mut user = User::from_row(&row)?;
    let evidence = Sso {
        mode: provider.two_factor,
        amr: app.map(|app| app.amr.clone()).unwrap_or_default(),
    };
    // Lock first, so enabling codes and issuing a session cannot race. No link,
    // profile, groups, or bearer changes are committed while waiting for a code.
    if user.totp_at.is_some() && !sso_trusted(Some(&evidence)) {
        domains::check_signin(&mut tx, &user.username, false).await?;
        let app = app.ok_or_else(flow::expired)?;
        let login =
            crate::api::two_factor::provider::Login::new(&mut tx, &user, app, already_linked, t)
                .await?;
        let reply =
            crate::api::two_factor::sign_in::after_provider(&sealer, &mut tx, &user, login, t)
                .await?;
        tx.commit().await?;
        return Err(reply);
    }
    let changed = if !already_linked {
        sqlx::query(
            "INSERT INTO sso_links(issuer, subject, provider, username, linked_at, last_login_at)
             VALUES($1, $2, $3, $4, $5, $5) ON CONFLICT DO NOTHING",
        )
        .bind(&id.issuer)
        .bind(id.subject.as_str())
        .bind(&id.provider)
        .bind(&username)
        .bind(t)
        .execute(&mut *tx)
        .await?
    } else {
        sqlx::query(
            "UPDATE sso_links SET last_login_at=$3 WHERE issuer=$1 AND subject=$2 AND username=$4 AND (CAST($5 AS TEXT) IS NULL OR provider=$5)",
        )
        .bind(&id.issuer)
        .bind(id.subject.as_str())
        .bind(t)
        .bind(&username)
        .bind(confirm_as.map(|_| id.provider.as_str()))
        .execute(&mut *tx)
        .await?
    };
    if changed.rows_affected() != 1 {
        tx.rollback().await?;
        return Ok(None);
    }
    if provider.forward.is_some() && !already_linked {
        for action in ["forward_auth_create", "forward_auth_link"] {
            crate::api::instance_audit::record_in(
                &mut tx,
                &username,
                action,
                None,
                serde_json::json!({"provider":id.provider}),
                t,
            )
            .await?;
        }
    }
    let session = ProviderSession {
        id,
        confirmation: app.filter(|app| app.confirm),
        evidence,
        second: None,
        created: joined.is_some(),
    };
    let (token, confirmation, changes) = session
        .issue(
            state,
            &mut tx,
            &sealer,
            &mut user,
            display.filter(|_| joined.is_none()),
            t,
        )
        .await?;
    if joined.is_some() {
        joined = Some(auth::join_managed(&mut tx, &state.limits, &defaults, &username, t).await?);
    }
    tx.commit().await?;
    let created = joined.is_some();
    after_login(state, &user, &token, &id.provider, joined, changes).await?;
    Ok(Some(SignIn::Session {
        user,
        created,
        confirmation,
        token,
    }))
}

pub(crate) struct ProviderSession<'a> {
    pub id: &'a Identity,
    pub confirmation: Option<&'a AppCode>,
    pub evidence: Sso,
    pub second: Option<Proof>,
    pub created: bool,
}

/// The provider exchange and the second-factor continuation both publish
/// these changes only after the account and session transaction commits.
pub(crate) struct LoginChanges {
    renamed: bool,
    policy: Vec<WsEvent>,
}

impl ProviderSession<'_> {
    // The account and its link stay locked through the token, profile and group writes.
    pub(crate) async fn issue(
        self,
        state: &AppState,
        tx: &mut sqlx::Transaction<'_, sqlx::Any>,
        sealer: &crate::crypt::secrets::Sealer,
        user: &mut User,
        display: Option<String>,
        t: i64,
    ) -> Result<(String, Option<Confirmation>, LoginChanges), ApiError> {
        let username = &user.username;
        let mut renamed = false;
        if let Some(name) = display
            && name != user.display_name
        {
            let taken = if name.to_lowercase() == *username {
                names::three_looks(username, &name)
                    || names::capitals_pass_for_another(&mut **tx, &name, username).await?
            } else {
                names::passes_for_another(&mut **tx, &name, username).await?
            };
            if !taken {
                auth::update_display_name(tx, username, &name).await?;
                user.display_name = name;
                renamed = true;
            }
        }
        let policy = super::groups::reconcile_profile(
            tx,
            state,
            username,
            super::groups::Origin::Login {
                created: self.created,
                id: self.id,
            },
        )
        .await?;
        if crate::infrastructure::domains::alias() {
            // Address verification may have expired while waiting for locks.
            domains::providers::check_bound_on(
                tx,
                state,
                &self.id.provider,
                &domains::providers::Binding::current().ok_or_else(flow::expired)?,
            )
            .await?;
        }
        crate::api::account_deletion::cancel_in(tx, username).await?;
        let token = auth::new_token();
        user.sso_two_factor = sso_trusted(Some(&self.evidence)).then_some(self.evidence.mode);
        user.sso_local_otp = user.sso_two_factor.is_none().then_some(matches!(
            self.second,
            Some(Proof::Totp | Proof::RecoveryCode)
        ));
        crate::api::sessions::issue(
            tx,
            &token,
            username,
            t,
            crate::api::sessions::SignIn::Sso {
                provider: &self.id.provider,
                sid: self.id.sid.as_ref().map(OidcKey::as_str),
                evidence: self.evidence,
                second: self.second,
            },
        )
        .await?;
        let confirmation = if let Some(app) = self.confirmation {
            let session_deadline = [
                state.limits.session_max_age_secs,
                state.limits.session_idle_secs,
            ]
            .into_iter()
            .filter(|limit| *limit > 0)
            .map(|limit| t.saturating_add(limit))
            .min()
            .unwrap_or(i64::MAX);
            Some(
                flow::issue_confirmation(tx, sealer, app, username, &token, session_deadline, t)
                    .await?,
            )
        } else {
            None
        };
        Ok((token, confirmation, LoginChanges { renamed, policy }))
    }
}

pub(crate) async fn after_login(
    state: &AppState,
    user: &User,
    token: &str,
    provider: &str,
    joined: Option<auth::Joined>,
    changes: LoginChanges,
) -> Result<(), ApiError> {
    let username = &user.username;
    let created = joined.is_some();
    for event in changes.policy {
        state.hub.broadcast(event);
    }
    if let Some(joined) = joined {
        auth::announce_account(state, user, joined).await;
    } else if changes.renamed {
        state.hub.broadcast(WsEvent::UserUpdated {
            user: UserRef::from(user),
            scope: crate::api::access::user_scope(&state.read(), username).await,
        });
    }
    crate::api::sessions::changed(state, username);
    super::audit::note(
        &state.db,
        username,
        if state
            .sso
            .config
            .forward
            .as_ref()
            .is_some_and(|p| p.name == provider)
        {
            "forward_auth_signin"
        } else {
            "sso.sign_in"
        },
        None,
        serde_json::json!({"provider":provider,"created":created}),
    )
    .await;
    if let Err(error) = super::groups::reconcile_grants(state, username).await {
        sqlx::query("DELETE FROM tokens WHERE token=$1 AND username=$2")
            .bind(secret_key(token))
            .bind(username)
            .execute(&state.db)
            .await?;
        return Err(error);
    }
    Ok(())
}

/// Attach the verified identity while the ticket's originating session is still valid.
pub async fn link(
    state: &AppState,
    username: &str,
    session_key: &str,
    id: &Identity,
) -> Result<(), ApiError> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    domains::providers::lock_selection(&mut tx).await?;
    if !domains::providers::session_matches(&mut tx, session_key).await? {
        return Err(flow::expired());
    }
    domains::providers::check_bound_on(
        &mut tx,
        state,
        &id.provider,
        &domains::providers::Binding::current().ok_or_else(flow::expired)?,
    )
    .await?;
    let locked = sqlx::query("UPDATE users SET suspended_at=suspended_at WHERE username=$1 AND suspended_at IS NULL AND password_hash <> '!purging'")
        .bind(username).execute(&mut *tx).await?;
    let t = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(t);
    let active: Option<i32> = sqlx::query_scalar("SELECT 1 FROM tokens WHERE username=$1 AND token=$2 AND created_at >= $3 AND (last_used_at >= $4 OR created_at >= $4)")
        .bind(username).bind(session_key).bind(born).bind(used).fetch_optional(&mut *tx).await?;
    if locked.rows_affected() != 1 || active.is_none() {
        return Err(super::flow::expired());
    }
    let inserted = sqlx::query("INSERT INTO sso_links(issuer,subject,provider,username,linked_at,last_login_at)
        SELECT $1,$2,$3,$4,$5,$5 WHERE NOT EXISTS (SELECT 1 FROM sso_links WHERE username=$4 AND provider=$3)
        ON CONFLICT DO NOTHING")
        .bind(&id.issuer).bind(id.subject.as_str()).bind(&id.provider).bind(username).bind(t)
        .execute(&mut *tx).await?;
    if inserted.rows_affected() == 0 {
        let owner: Option<(String, String)> = sqlx::query_as(
            "SELECT username,provider FROM sso_links WHERE issuer=$1 AND subject=$2",
        )
        .bind(&id.issuer)
        .bind(id.subject.as_str())
        .fetch_optional(&mut *tx)
        .await?;
        match owner {
            Some((actor, _)) if actor != username => {
                return Err(ApiError::conflict(
                    axum::http::StatusCode::BAD_REQUEST,
                    "That sign-in belongs to another account",
                ));
            }
            Some((_, provider)) if provider == id.provider => (),
            _ => {
                return Err(ApiError::conflict(
                    axum::http::StatusCode::BAD_REQUEST,
                    "Already linked",
                ));
            }
        }
    } else {
        crate::api::instance_audit::record_in(
            &mut tx,
            username,
            "sso.link",
            None,
            serde_json::json!({"provider":id.provider}),
            t,
        )
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(crate) struct AccountLink {
    pub provider: String,
    pub linked_at: i64,
    pub can_unlink: bool,
}

pub(crate) async fn account_links(
    db: &Db,
    state: &AppState,
    user: &User,
) -> Result<Vec<AccountLink>, ApiError> {
    links_on(&mut *db.acquire().await?, state, user).await
}

async fn links_on(
    conn: &mut sqlx::AnyConnection,
    state: &AppState,
    user: &User,
) -> Result<Vec<AccountLink>, ApiError> {
    let rows: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT provider,issuer,linked_at FROM sso_links WHERE username=$1 ORDER BY provider",
    )
    .bind(&user.username)
    .fetch_all(&mut *conn)
    .await?;
    let usable: std::collections::HashSet<&str> = rows
        .iter()
        .filter(|(id, issuer, _)| state.sso.config.policy(id, issuer).is_some())
        .map(|(id, _, _)| id.as_str())
        .collect();
    // A stored password is not a way back in when the account's effective
    // policy disables password sign-in. Recheck on the unlink transaction.
    let password = if usable.len() == 1 && has_password(user) {
        let settings = crate::api::site_admins::settings_on(conn).await?;
        crate::api::access_profiles::enabled_in(
            conn,
            &user.username,
            rchat_access_policy::Switch::PasswordLogin,
            settings.password_login,
        )
        .await?
    } else {
        false
    };
    let protected = if !password && usable.len() == 1 {
        usable.into_iter().next().map(str::to_owned)
    } else {
        None
    };
    Ok(rows
        .into_iter()
        .map(|(provider, _, linked_at)| AccountLink {
            can_unlink: protected.as_ref() != Some(&provider),
            provider,
            linked_at,
        })
        .collect())
}

/// Serialize removals on the account so concurrent requests preserve a sign-in method.
/// Refuses the removal of `provider` from `user` as `unlink` would, before it is confirmed:
/// 404 for no such link, 400 while it is the account's last way to sign in.
pub async fn may_unlink(state: &AppState, user: &User, provider: &str) -> Result<(), ApiError> {
    let links = account_links(&state.db, state, user).await?;
    let link = links
        .iter()
        .find(|link| link.provider == provider)
        .ok_or_else(crate::api::access::not_found)?;
    match link.can_unlink {
        true => Ok(()),
        false => Err(ApiError::conflict(
            axum::http::StatusCode::BAD_REQUEST,
            "Add a password or another sign-in first",
        )),
    }
}

pub async fn unlink(state: &AppState, user: &User, provider: &str) -> Result<(), ApiError> {
    let mut tx = crate::db::begin_write(&state.db).await?;
    super::groups::lock_assignments(&mut tx).await?;
    let row = sqlx::query("UPDATE users SET suspended_at=suspended_at WHERE username=$1 AND uid=$2 AND suspended_at IS NULL AND password_hash <> '!purging' RETURNING *")
        .bind(&user.username).bind(user.uid).fetch_optional(&mut *tx).await?.ok_or_else(suspended)?;
    let current = User::from_row(&row)?;
    let links = links_on(&mut tx, state, &current).await?;
    let link = links
        .iter()
        .find(|link| link.provider == provider)
        .ok_or_else(crate::api::access::not_found)?;
    if !link.can_unlink {
        return Err(ApiError::conflict(
            axum::http::StatusCode::BAD_REQUEST,
            "Add a password or another sign-in first",
        ));
    }
    let protect_admin = current.staff().is_some()
        && crate::api::site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?;
    sqlx::query("DELETE FROM sso_links WHERE username=$1 AND provider=$2")
        .bind(&user.username)
        .bind(provider)
        .execute(&mut *tx)
        .await?;
    if protect_admin
        && !crate::api::site_admins::guard_requirement_change(&mut tx, &state.sso.config).await?
    {
        return Err(ApiError::invalid(
            rchat_identity::protections::NO_ADMIN_LEFT,
            "provider",
        ));
    }
    let cleared = sqlx::query("DELETE FROM sso_user_groups WHERE username=$1 AND source=$2")
        .bind(&user.username)
        .bind(provider)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    // Invalidate pending provider sign-ins even if the same account is linked
    // again within the resolution of linked_at. Keep unrelated password steps.
    sqlx::query(
        "DELETE FROM auth_pending WHERE uid=$1 AND kind='second_factor' AND lookup LIKE 'oidc/%'",
    )
    .bind(user.uid)
    .execute(&mut *tx)
    .await?;
    crate::api::instance_audit::record_in(
        &mut tx,
        &user.username,
        "sso.unlink",
        None,
        serde_json::json!({"provider":provider}),
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    if cleared > 0 {
        super::groups::spawn_reconcile(state, vec![user.username.clone()]);
    }
    Ok(())
}

pub(crate) async fn set_active_in(
    tx: &mut sqlx::AnyConnection,
    username: &str,
    active: bool,
    at: i64,
) -> sqlx::Result<bool> {
    let changed = if active {
        sqlx::query("UPDATE users SET suspended_at=NULL WHERE username=$1 AND suspended_at IS NOT NULL AND password_hash <> '!purging'").bind(username).execute(&mut *tx).await?
    } else {
        sqlx::query("UPDATE users SET suspended_at=$2 WHERE username=$1 AND suspended_at IS NULL AND password_hash <> '!purging'").bind(username).bind(at).execute(&mut *tx).await?
    }.rows_affected() != 0;
    if changed {
        crate::api::applications::members::account_state(tx, username, active, at).await?;
    }
    if changed && !active {
        crate::api::auth::end_sessions(tx, username, None, at).await?;
    }
    Ok(changed)
}

pub async fn suspend(state: &AppState, username: &str) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    let changed = set_active_in(&mut tx, username, false, state.clock.unix()).await?;
    tx.commit().await?;
    if changed {
        state.hub.broadcast(WsEvent::TokensRevoked {
            username: username.to_owned(),
        });
    }
    Ok(changed)
}

pub async fn unsuspend(state: &AppState, username: &str) -> Result<bool, ApiError> {
    let mut tx = state.db.begin().await?;
    let changed = set_active_in(&mut tx, username, true, state.clock.unix()).await?;
    tx.commit().await?;
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{auth, test_util::each_db, user_for_token};
    use axum::{Json, extract::State, http::StatusCode};
    use serde_json::json;
    pub(super) async fn account(state: &AppState, name: &str) -> String {
        auth::register(
            State(state.clone()),
            Default::default(),
            Json(
                serde_json::from_value(
                    json!({"username":name,"password":"test","avatar_kind":"identicon"}),
                )
                .unwrap(),
            ),
        )
        .await
        .unwrap()
        .0
        .token
        .into_inner()
    }
    async fn login(
        state: &AppState,
        password: &str,
        at: i64,
    ) -> Result<Json<auth::AuthResp>, ApiError> {
        auth::login_at(
            state,
            serde_json::from_value(json!({"username":"alice","password":password})).unwrap(),
            at,
        )
        .await
    }
    #[tokio::test]
    async fn suspension_ends_sessions_and_refuses_sign_in() {
        for (state, db) in each_db("suspend_sessions").await {
            let first = account(&state, "alice").await;
            let other = account(&state, "bob").await;
            let t = now();
            let second = login(&state, "test", t).await.unwrap().0.token.into_inner();
            let mut events = state.hub.subscribe();
            let (first_change, concurrent_change) =
                tokio::join!(suspend(&state, "alice"), suspend(&state, "alice"));
            assert_ne!(first_change.unwrap(), concurrent_change.unwrap());
            assert!(!suspend(&state, "alice").await.unwrap());
            assert!(
                matches!(events.try_recv(),Ok(WsEvent::TokensRevoked{username}) if username=="alice")
            );
            assert!(events.try_recv().is_err());
            for token in [&first, &second] {
                assert!(user_for_token(&state, token).await.unwrap().is_none());
            }
            assert!(user_for_token(&state, &other).await.unwrap().is_some());
            assert!(
                matches!(login(&state,"test",t+4).await,Err(ApiError(StatusCode::UNAUTHORIZED,s,_)) if s=="Invalid credentials")
            );
            assert!(unsuspend(&state, "alice").await.unwrap());
            assert!(!unsuspend(&state, "alice").await.unwrap());
            assert!(login(&state, "test", t + 8).await.is_ok());
            assert!(user_for_token(&state, &first).await.unwrap().is_none());
            db.done(state).await;
        }
    }
    #[tokio::test]
    async fn passwordless_accounts_never_verify() {
        for (state, db) in each_db("passwordless_signin").await {
            account(&state, "alice").await;
            sqlx::query("UPDATE users SET password_hash = $1 WHERE username = 'alice'")
                .bind(crate::db::NO_PASSWORD_HASH)
                .execute(&state.db)
                .await
                .unwrap();
            let t = now();
            for (i, secret) in ["!sso", "", "test"].iter().enumerate() {
                assert!(
                    matches!(login(&state,secret,t+i as i64*4).await,Err(ApiError(StatusCode::UNAUTHORIZED,s,_)) if s=="Invalid credentials")
                );
            }
            db.done(state).await;
        }
    }
}

#[cfg(test)]
#[path = "accounts/tests.rs"]
mod sign_in_tests;
