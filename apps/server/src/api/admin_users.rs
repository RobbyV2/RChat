pub(crate) mod protection_counts;
pub(crate) mod protections;

use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};

use crate::api::access::not_found;
use crate::api::admin::SiteAdmin;
use crate::api::auth::{
    NewAccount, add_admin_account, announce_account, shaped_display_name, username_key,
};
use crate::api::features::Feature;
use crate::api::policy::Policy;
use crate::api::temp_passwords::{self, Issued, Issuer};
use crate::api::two_factor::{
    devices,
    requirements::{self, RequiredProtection},
};
use crate::api::{
    ApiError, Authed, OkResp, ProfanityTarget, SERVER_ERROR, Settings, UserRef, check_profanity, ok,
};
use crate::db::{AvatarKind, get_user, temp_password};
use crate::state::AppState;
use crate::ws::WsEvent;

/// The answer to issuing a temporary password while nobody can sign in with a password.
pub(crate) const PASSWORDS_OFF: &str = "Password sign-in is off";
/// The answer to issuing a temporary password for the caller's own account.
pub(crate) const OWN_PASSWORD: &str = "Use Settings to change your own password";

/// Refuses while password sign-in is off: a temporary password could not sign in.
pub(crate) async fn passwords_on(state: &AppState) -> Result<Settings, ApiError> {
    let settings = Settings::cached(&state.db).await;
    match settings.password_login {
        true => Ok(settings),
        false => Err(ApiError::off_site(
            StatusCode::BAD_REQUEST,
            PASSWORDS_OFF,
            Feature::PasswordLogin.item(),
        )),
    }
}

/// Issue a new temporary password for an account
///
/// Replaces the account's password with a generated temporary one, ends every session of the
/// account and closes its connections. The password is in this answer only: the instance keeps
/// its hash. It signs in for `temp_password_hours`, and the account must then choose its own
/// (`password_change`). The backup phrase stays. Refused for the caller's own account (400) and
/// while `password_login` is off (400, reason `off_site`). Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/admin/users/{username}/temp_password", tag = "Admin", operation_id = "admin_temp_password", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "The temporary password", body = Issued), (status = 400, description = "`Use Settings to change your own password`, or `Password sign-in is off` (reason `off_site`)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn reset_password(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<Issued>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let key = username.to_lowercase();
    if key == user.username {
        return Err(ApiError::invalid(OWN_PASSWORD, "username"));
    }
    let settings = Settings::cached(&state.db).await;
    let issued = temp_passwords::reset(
        &state.db,
        &key,
        Issuer::Account(&user.username),
        settings.temp_password_hours,
        state.clock.unix(),
    )
    .await?;
    state
        .hub
        .broadcast(WsEvent::TokensRevoked { username: key });
    Ok(Json(issued))
}

/// Sign an account out everywhere
///
/// Ends every session of the account and closes its connections. The password stays.
#[utoipa::path(post, path = "/api/v1/admin/users/{username}/sign_out", tag = "Admin", operation_id = "admin_sign_out", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "Every session of the account ended", body = OkResp), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn sign_out(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<OkResp>, ApiError> {
    let user = SiteAdmin::of(user)?.into_user();
    let Some(target) = get_user(&state.db, &username).await? else {
        return Err(not_found());
    };
    let mut tx = crate::db::begin_write(&state.db).await?;
    if target.username != user.username {
        super::site_admins::ordinary_target(&mut tx, &target.username).await?;
    }
    let ended =
        crate::api::auth::end_sessions(&mut tx, &target.username, None, state.clock.unix()).await?;
    crate::api::instance_audit::record_in(
        &mut tx,
        &user.username,
        "user.sign_out",
        Some(&target.username),
        serde_json::json!({ "sessions": ended }),
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    state.hub.broadcast(WsEvent::TokensRevoked {
        username: target.username,
    });
    Ok(ok())
}

/// The temporary password of an account in the account view.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = TemporaryPassword)]
pub struct Temporary {
    /// Unix seconds.
    pub issued_at: i64,
    /// When it stops signing in (unix seconds); null for never.
    pub expires_at: Option<i64>,
    /// Whether it has expired.
    pub expired: bool,
}

/// One account as the site administration page shows it.
#[derive(Serialize, utoipa::ToSchema)]
#[schema(as = AdminAccount)]
pub struct AdminUser {
    /// Stable target for confirming changes to this account.
    #[schema(required = false)]
    pub uid: i64,
    /// The account.
    pub user: UserRef,
    /// Unix seconds.
    pub created_at: i64,
    /// How the account signs in: `text` or `words`.
    pub sign_in: String,
    /// Set while the account's password is a temporary one.
    pub temporary: Option<Temporary>,
    /// Whether the account has a backup phrase.
    pub phrase: bool,
    /// When the backup phrase was set, in Unix seconds.
    #[serde(default)]
    pub phrase_at: Option<i64>,
    /// How the second factor is met.
    #[serde(default)]
    pub two_factor: String,
    /// When authenticator codes were enabled, in Unix seconds.
    #[serde(default)]
    pub two_factor_at: Option<i64>,
    /// Number of unexpired remembered devices.
    #[serde(default)]
    pub devices: i64,
    /// Required protections and their state.
    #[serde(default)]
    pub protections: Vec<RequiredProtection>,
    /// Open sessions.
    pub sessions: i64,
    /// Servers the account is a member of.
    pub servers: i64,
}

/// Get one account
///
/// How the account signs in, whether its password is a temporary one, whether it has a backup
/// phrase, and how many sessions and servers it has.
#[utoipa::path(get, path = "/api/v1/admin/users/{username}", tag = "Admin", operation_id = "admin_get_account", params(("username" = String, Path, description = "Username, case-insensitive")), responses((status = 200, description = "The account", body = AdminUser), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no account by that name", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn get_account(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
) -> Result<Json<AdminUser>, ApiError> {
    SiteAdmin::of(user)?;
    let db = &state.read();
    let Some(mut target) = get_user(db, &username).await? else {
        return Err(not_found());
    };
    let t = state.clock.unix();
    target.temp = temp_password(db, &target.username).await?;
    let settings = Settings::cached(&state.db).await;
    let (devices, protections, managed) = {
        let mut conn = db.acquire().await?;
        let (evaluation, managed) =
            requirements::assess_account(&mut conn, &state.sso.config, &settings, &target, t)
                .await?;
        (
            devices::count(&mut conn, target.uid, t).await?,
            requirements::ProtectionStatus::of(&evaluation).required,
            managed,
        )
    };
    let temporary = target.temp.map(|temp| Temporary {
        issued_at: temp.issued_at,
        expires_at: temp.expires_at,
        expired: temp.expired(t),
    });
    let (sessions, servers) = crate::db::accounts::footprint(db, &target.username).await?;
    Ok(Json(AdminUser {
        uid: target.uid,
        user: UserRef::from(&target),
        created_at: target.created_at,
        sign_in: target.password_kind.clone(),
        temporary,
        phrase: target.recovery_pub.is_some(),
        phrase_at: target.recovery_set_at,
        two_factor: protection_counts::factor_name(target.totp_at.is_some(), managed),
        two_factor_at: target.totp_at,
        devices,
        protections,
        sessions,
        servers,
    }))
}

/// The most servers one request adds an account to.
pub(crate) const SERVERS_MAX: usize = 20;
/// The most roles one request gives an account in one server.
pub(crate) const ROLES_MAX: usize = 20;

/// A server to add an account to, with the roles it gets there.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct ServerEntry {
    /// The server's key or name.
    server: String,
    /// Ids of roles of that server.
    #[serde(default)]
    roles: Vec<i64>,
}

/// Request body of `POST /api/v1/admin/users`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct NewAccountReq {
    /// Optional access profile, or null for Default.
    #[serde(default)]
    profile_id: Option<i64>,
    /// The rules of `POST /api/v1/auth/register`.
    username: String,
    /// 1 to 32 characters; the username as written when left out or blank.
    #[serde(default)]
    display_name: Option<String>,
    /// Up to 20 servers to join besides the default servers.
    #[serde(default)]
    servers: Vec<ServerEntry>,
}

/// What became of one server of the request.
#[derive(Serialize, utoipa::ToSchema)]
pub struct ServerResult {
    /// The server as the request named it.
    pub server: String,
    /// Whether the account was added.
    pub ok: bool,
    /// Why the account was not added.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// A new account with its temporary password, which is in this answer only.
#[derive(Serialize, utoipa::ToSchema)]
pub struct CreatedAccount {
    /// The account.
    pub user: UserRef,
    /// The temporary password.
    #[schema(value_type = String)]
    pub temp_password: crate::secret::Handed,
    /// When it stops signing in (unix seconds); null for never.
    pub expires_at: Option<i64>,
    /// What became of each server of the request.
    pub servers: Vec<ServerResult>,
}

fn entries_fit(servers: &[ServerEntry]) -> Result<(), ApiError> {
    if servers.len() > SERVERS_MAX {
        return Err(ApiError::invalid("At most 20 servers", "servers"));
    }
    if servers.iter().any(|entry| entry.roles.len() > ROLES_MAX) {
        return Err(ApiError::invalid("At most 20 roles in a server", "servers"));
    }
    Ok(())
}

/// Adds `username` to each of `servers`, one after the other. A server that fails is told in
/// its result and stops none of the others.
async fn add_to_servers(
    state: &AppState,
    admin: crate::db::Staff<'_>,
    username: &str,
    servers: Vec<ServerEntry>,
) -> Vec<ServerResult> {
    let mut results = Vec::with_capacity(servers.len());
    for ServerEntry { server, roles } in servers {
        let added = crate::api::servers::add_for(state, admin, &server, username, &roles).await;
        results.push(match added {
            Ok(key) => ServerResult {
                server: key,
                ok: true,
                error: None,
            },
            Err(e) => {
                let failed = e.failed();
                let error = e.error().to_string();
                ServerResult {
                    server,
                    ok: false,
                    error: Some(match failed {
                        true => SERVER_ERROR.to_string(),
                        false => error,
                    }),
                }
            }
        });
    }
    results
}

/// Create an account
///
/// Makes an account with a generated temporary password, which is in this answer only. The
/// account joins the default servers, then each server of `servers` with the roles given for
/// it; `servers` in the answer says which of those worked, and one that failed leaves the
/// account and the others in place. The account is never a site administrator, and works in
/// every `registration` mode. Refused while `password_login` is off (400, reason `off_site`).
/// The username and display name follow the rules of sign-up. Strict rate-limit bucket.
#[utoipa::path(post, path = "/api/v1/admin/users", tag = "Admin", operation_id = "admin_create_account", request_body = NewAccountReq, responses((status = 200, description = "The account and its temporary password", body = CreatedAccount), (status = 400, description = "`Password sign-in is off` (reason `off_site`), a username or display name sign-up refuses (`Username is taken`), more than 20 servers or 20 roles for one server, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the strict bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn create_account(
    State(state): State<AppState>,
    Authed(user): Authed,
    Json(req): Json<NewAccountReq>,
) -> Result<Json<CreatedAccount>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let user = admin.user();
    let NewAccountReq {
        profile_id,
        username,
        display_name,
        servers,
    } = req;
    let settings = match profile_id {
        None => passwords_on(&state).await?,
        Some(_) => Settings::cached(&state.db).await,
    };
    let key = username_key(&username)?;
    entries_fit(&servers)?;
    let display_name = match display_name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => shaped_display_name(&state.db, name).await?,
        Some(_) | None => username.clone(),
    };
    check_profanity(&state.db, ProfanityTarget::Usernames, &username).await?;
    let temp_password = temp_passwords::generate();
    let password_hash = crate::api::auth::hash_password(&temp_password).await?;
    let defaults = Policy::cached(&state.db).await.default_servers.clone();
    let t = state.clock.unix();
    let expires_at = temp_passwords::expiry(settings.temp_password_hours, t);
    let mut tx = crate::db::begin_write(&state.db).await?;
    requirements::hold_site_admins(&mut tx).await?;
    super::access_profiles::lock_profiles(&mut tx).await?;
    let profile_id = super::access_profiles::assignable(&mut tx, profile_id).await?;
    let joined = add_admin_account(
        &mut tx,
        &state.limits,
        &defaults,
        profile_id,
        NewAccount {
            username: &key,
            display_name: &display_name,
            password_hash: &password_hash,
            password_kind: "text",
            avatar_kind: AvatarKind::Identicon,
            avatar_color: None,
            first_is_admin: false,
        },
        t,
    )
    .await?;
    temp_passwords::mark(&mut tx, &key, Some(&user.username), expires_at, t).await?;
    let asked: Vec<&str> = servers.iter().map(|entry| entry.server.as_str()).collect();
    let mut detail = serde_json::json!({ "display_name": display_name, "servers": asked });
    if let Some(id) = profile_id {
        detail["profile_id"] = id.into();
    }
    crate::api::instance_audit::record_in(
        &mut tx,
        &user.username,
        "user.create",
        Some(&key),
        detail,
        t,
    )
    .await?;
    tx.commit().await?;
    let Some(created) = get_user(&state.db, &key).await? else {
        return Err(ApiError::internal("the new account is missing"));
    };
    announce_account(&state, &created, joined).await;
    let servers = add_to_servers(&state, admin.staff(), &key, servers).await;
    Ok(Json(CreatedAccount {
        user: UserRef::from(&created),
        temp_password: crate::secret::Handed::new(temp_password),
        expires_at,
        servers,
    }))
}

/// Request body of `POST /api/v1/admin/users/{username}/servers`.
#[derive(Deserialize, utoipa::ToSchema)]
pub struct AddToServerReq {
    /// The server's key or name.
    server: String,
    /// Ids of roles of that server.
    #[serde(default)]
    roles: Vec<i64>,
}

/// Add an account to a server
///
/// Makes the account a member of the server, whatever `server_joining` says, and gives it the
/// roles. An account that is a member already only gets the roles. A missing server or account
/// answers 404, a role of another server 404 `Role not found`, a banned account 403.
#[utoipa::path(post, path = "/api/v1/admin/users/{username}/servers", tag = "Admin", operation_id = "admin_add_to_server", params(("username" = String, Path, description = "Username, case-insensitive")), request_body = AddToServerReq, responses((status = 200, description = "The account is a member with those roles", body = OkResp), (status = 400, description = "More than 20 roles, or malformed JSON (plain-text framework error)", body = crate::api::ApiErrorBody), (status = 401, description = "Missing or unknown bearer token", body = crate::api::ApiErrorBody), (status = 403, description = "The account is banned from the server", body = crate::api::ApiErrorBody), (status = 404, description = "`Not found`: the caller is not a site administrator, or no such account or server, or `Role not found`", body = crate::api::ApiErrorBody), (status = 429, description = "Too many requests in the general bucket", body = crate::api::ApiErrorBody)), security(("bearer" = [])))]
pub(crate) async fn add_to_server(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(username): Path<String>,
    Json(req): Json<AddToServerReq>,
) -> Result<Json<OkResp>, ApiError> {
    let admin = SiteAdmin::of(user)?;
    let user = admin.user();
    let AddToServerReq { server, roles } = req;
    if roles.len() > ROLES_MAX {
        return Err(ApiError::invalid("At most 20 roles in a server", "roles"));
    }
    let Some(target) = get_user(&state.db, &username).await? else {
        return Err(not_found());
    };
    let key =
        crate::api::servers::add_for(&state, admin.staff(), &server, &target.username, &roles)
            .await?;
    crate::api::instance_audit::record(
        &state.db,
        &user.username,
        "server.add_member",
        Some(&target.username),
        serde_json::json!({ "server": key, "roles": roles }),
    )
    .await?;
    Ok(ok())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod protection_tests;
