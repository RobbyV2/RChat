//! Session-only management of the account's personal bearer tokens. The grant
//! owns the settings and the credential row holds only the keyed digest.
use crate::api::SettingsExt as _;
use axum::Json;
use axum::extract::{Path, State};
use axum::http::{StatusCode, header};
use rchat_identity::codes::{SecretKind, new_secret};
use rchat_identity::scopes;
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use utoipa::ToSchema;

use super::access::{not_found, switches::Switches};
use super::reauth::{self, AuthedSession, Purpose, ReAuthBody, Session};
use super::sessions::{AddressPolicy, SessionAddress};
use super::two_factor::notices::{self, Security};
use super::{ApiError, ApiErrorBody, OkResp, Settings, ok};
use crate::db::{self, secret_key};
use crate::state::AppState;

#[cfg(test)]
mod tests;

type Private<T> = ([(header::HeaderName, &'static str); 1], Json<T>);

fn private<T>(value: T) -> Private<T> {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

/// Method ceiling and preset for a new personal token.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum TokenLevel {
    /// Read with GET and HEAD.
    #[default]
    Read,
    /// Allow changes within the selected permissions.
    Write,
}

impl TokenLevel {
    fn stored(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

/// Token settings visible only in the account's own signed-in sessions.
#[derive(Serialize, ToSchema)]
pub struct PersonalToken {
    /// Stable management handle, independent of the credential.
    id: i64,
    /// Label chosen by the owner.
    name: String,
    /// Method ceiling.
    level: TokenLevel,
    /// Effective permissions in the application permission catalog.
    scopes: Vec<String>,
    /// Selected server names. Null means all, an empty list means none.
    servers: Option<Vec<String>>,
    /// Allow dynamic client registration.
    register_apps: bool,
    /// Creation time, Unix seconds.
    created_at: i64,
    /// Expiration time in Unix seconds, null if it never expires.
    expires_at: Option<i64>,
    /// Latest use in Unix seconds, recorded at most every ten minutes.
    last_used_at: Option<i64>,
    /// Approximate location derived from the latest address the site retained.
    last_location: Option<String>,
    /// Address or network under the current session privacy policy.
    last_address: Option<String>,
    /// Units spent from the latest active proof-of-work budget.
    trust_used: Option<i64>,
    /// When that budget expires, Unix seconds.
    trust_until: Option<i64>,
}

/// Creation and rotation return the credential once.
#[derive(Serialize, ToSchema)]
pub struct IssuedToken {
    /// Token settings.
    token: PersonalToken,
    /// Bearer credential beginning with `rcp_`. Save it now.
    secret: String,
}

/// Make a token with the listed permissions or a preset.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct CreateToken {
    /// Short name for this token, up to 80 characters.
    name: String,
    /// Read by default.
    #[serde(default)]
    level: TokenLevel,
    /// Custom list of permissions. Defaults to the preset for the level.
    scopes: Option<Vec<String>>,
    /// Server names to allow. Omit for all servers, send an empty list for none.
    servers: Option<Vec<String>>,
    /// Allow this token to register applications. Off by default.
    #[serde(default)]
    register_apps: bool,
    /// Expire after 1, 7, 30, 90 or 365 days. Defaults to 30.
    days: Option<i64>,
    /// Expire at this future Unix timestamp instead of specifying days.
    expires_at: Option<i64>,
    /// Make a token without an expiry, if enabled.
    #[serde(default)]
    never: bool,
    /// Confirm the change. A phrase signs `personal_token` with an empty context.
    reauth: ReAuthBody,
}

/// Change a personal token without replacing its credential.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct PatchToken {
    /// Replacement name.
    name: Option<String>,
    /// Replacement method ceiling. Leaves the permissions unchanged unless supplied.
    level: Option<TokenLevel>,
    /// Replacement permissions.
    scopes: Option<Vec<String>>,
    /// Replacement server selection. An empty list means none.
    servers: Option<Vec<String>>,
    /// Remove the server restriction.
    #[serde(default)]
    all_servers: bool,
    /// Allow or disallow dynamic client registration.
    register_apps: Option<bool>,
    /// Confirm the change with purpose `personal_token`.
    reauth: ReAuthBody,
}

/// Confirm replacing a credential.
#[derive(Deserialize, ToSchema)]
pub struct RotateToken {
    /// Confirm the change with purpose `personal_token`.
    reauth: ReAuthBody,
}

fn name_of(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > 80
        || name
            .chars()
            .any(|c| c.is_control() || super::names::hidden_char(c))
    {
        return Err(ApiError::invalid(
            "Choose a name of 1 to 80 visible characters",
            "name",
        ));
    }
    Ok(name.to_owned())
}

fn permissions(level: TokenLevel, asked: Option<Vec<String>>) -> Result<Vec<String>, ApiError> {
    let defaults = || {
        scopes::personal_preset(match level {
            TokenLevel::Read => scopes::Level::Read,
            TokenLevel::Write => scopes::Level::Write,
        })
    };
    let asked = asked.unwrap_or_else(defaults);
    if asked.is_empty()
        || asked.len() > scopes::SCOPES.len()
        || asked.iter().any(|s| !scopes::personal_scope(s))
    {
        return Err(ApiError::invalid(
            "Choose one or more personal token permissions",
            "scopes",
        ));
    }
    Ok(scopes::normalize_ticks(&asked))
}

fn expiration(
    now: i64,
    days: Option<i64>,
    at: Option<i64>,
    never: bool,
) -> Result<Option<i64>, ApiError> {
    match (days, at, never) {
        (None, None, true) => Ok(None),
        (None, Some(at), false) if at > now => Ok(Some(at)),
        (None, None, false) => Ok(Some(now.saturating_add(30 * 86400))),
        (Some(days @ (1 | 7 | 30 | 90 | 365)), None, false) => {
            Ok(Some(now.saturating_add(days * 86400)))
        }
        _ => Err(ApiError::invalid(
            "Choose one expiry in the future",
            "expires_at",
        )),
    }
}

async fn server_list(
    conn: &mut AnyConnection,
    username: &str,
    names: Option<Vec<String>>,
) -> Result<Option<String>, ApiError> {
    let Some(names) = names else { return Ok(None) };
    let mut names: Vec<_> = names.into_iter().map(|n| n.trim().to_lowercase()).collect();
    names.sort();
    names.dedup();
    for chunk in names.chunks(100) {
        let sql = format!(
            "SELECT COUNT(*) FROM members WHERE username=$1 AND server IN ({})",
            super::placeholders(2, chunk.len())
        );
        let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).bind(username);
        for server in chunk {
            query = query.bind(server);
        }
        if query.fetch_one(&mut *conn).await? != chunk.len() as i64 {
            return Err(ApiError::invalid(
                "Choose servers you have joined",
                "servers",
            ));
        }
    }
    Ok(Some(
        serde_json::to_string(&names).map_err(ApiError::internal)?,
    ))
}

async fn confirm(state: &AppState, session: &Session, proof: ReAuthBody) -> Result<(), ApiError> {
    let settings = Settings::cached(&state.db).await;
    Switches::site(&settings).on::<rchat_settings::features::PersonalTokens>()?;
    reauth::check(state, session, proof.try_into()?, Purpose::PersonalToken).await
}

async fn owner<'a>(
    state: &'a AppState,
    session: &Session,
) -> Result<sqlx::Transaction<'a, sqlx::Any>, ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    super::sessions::hold_owner(&mut tx, state, session).await?;
    Ok(tx)
}

async fn listed(
    conn: &mut AnyConnection,
    state: &AppState,
    uid: i64,
    id: Option<i64>,
) -> Result<Vec<PersonalToken>, ApiError> {
    let now = state.clock.unix();
    let policy = AddressPolicy::parse(&db::sessions::address_policy(&mut *conn).await?);
    let rows=sqlx::query("SELECT id,name,level,scopes,servers,register_apps,created_at,expires_at,last_used_at,last_address,last_network,trust_until,trust_used FROM grants WHERE uid=$1 AND kind='personal' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$2) AND (CAST($3 AS BIGINT) IS NULL OR id=$3) ORDER BY created_at DESC,id DESC")
        .bind(uid).bind(now).bind(id).fetch_all(&mut *conn).await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let exact: Option<String> = row.try_get("last_address")?;
        let network: Option<String> = row.try_get("last_network")?;
        let (last_address, last_location) =
            match SessionAddress::owner(policy, exact.as_deref(), network.as_deref()) {
                Some(addr) => {
                    let (text, location) = addr.present(state.session_locations.as_deref());
                    (Some(text), location)
                }
                None => (None, None),
            };
        let trust_until = row
            .try_get::<Option<i64>, _>("trust_until")?
            .filter(|&t| t > now);
        out.push(PersonalToken {
            id: row.try_get("id")?,
            name: row
                .try_get::<Option<String>, _>("name")?
                .unwrap_or_default(),
            level: if row.try_get::<Option<String>, _>("level")?.as_deref() == Some("read") {
                TokenLevel::Read
            } else {
                TokenLevel::Write
            },
            scopes: row
                .try_get::<String, _>("scopes")?
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
            servers: row
                .try_get::<Option<String>, _>("servers")?
                .map(|s| serde_json::from_str(&s))
                .transpose()
                .map_err(ApiError::internal)?,
            register_apps: row.try_get::<i64, _>("register_apps")? != 0,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
            last_used_at: row.try_get("last_used_at")?,
            last_address,
            last_location,
            trust_until,
            trust_used: if trust_until.is_some() {
                row.try_get("trust_used")?
            } else {
                None
            },
        });
    }
    Ok(out)
}

async fn one(
    conn: &mut AnyConnection,
    state: &AppState,
    uid: i64,
    id: i64,
) -> Result<PersonalToken, ApiError> {
    listed(conn, state, uid, Some(id))
        .await?
        .pop()
        .ok_or_else(not_found)
}

async fn issue(
    conn: &mut AnyConnection,
    token: PersonalToken,
    now: i64,
) -> Result<IssuedToken, ApiError> {
    let secret = new_secret(SecretKind::Personal);
    sqlx::query("INSERT INTO grant_tokens(key,grant_id,kind,scopes,created_at,expires_at) VALUES ($1,$2,'personal',$3,$4,$5)")
        .bind(secret_key(&secret)).bind(token.id).bind(token.scopes.join(" ")).bind(now).bind(token.expires_at).execute(conn).await?;
    Ok(IssuedToken { token, secret })
}

/// List personal tokens
///
/// Shows the active tokens owned by this account. Credentials are never listed.
/// A session can still inspect and revoke tokens while the feature is off.
#[utoipa::path(get,path="/api/v1/me/tokens",tag="Account",responses(
    (status=200,body=Vec<PersonalToken>,description="Active personal tokens, newest first"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required")
),security(("bearer"=[])))]
pub(crate) async fn list_tokens(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Private<Vec<PersonalToken>>, ApiError> {
    let mut conn = state.db.acquire().await?;
    Ok(private(
        listed(&mut conn, &state, session.user.uid, None).await?,
    ))
}

/// Create a personal token
///
/// Use the read or write preset or choose permissions. Save the returned secret now.
/// The account receives a security notice. Confirmation is required.
#[utoipa::path(post,path="/api/v1/me/tokens",tag="Account",request_body=CreateToken,responses(
    (status=200,body=IssuedToken,description="New personal token and its one-time secret"),
    (status=400,body=ApiErrorBody,description="Invalid settings or the account reached its token limit"),
    (status=401,body=ApiErrorBody,description="Sign in or confirm again"),
    (status=403,body=ApiErrorBody,description="Personal tokens or the selected expiry are disabled")
),security(("bearer"=[])))]
pub(crate) async fn create_token(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<CreateToken>,
) -> Result<Private<IssuedToken>, ApiError> {
    let now = state.clock.unix();
    let name = name_of(&req.name)?;
    let scopes = permissions(req.level, req.scopes)?;
    let expiry = expiration(now, req.days, req.expires_at, req.never)?;
    if expiry.is_none() {
        let settings = Settings::cached(&state.db).await;
        Switches::site(&settings).on::<rchat_settings::features::PersonalTokensNeverExpire>()?;
    }
    confirm(&state, &session, req.reauth).await?;
    let mut tx = owner(&state, &session).await?;
    let uid = session.user.uid;
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM grants WHERE uid=$1 AND kind='personal' AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$2)")
        .bind(uid).bind(now).fetch_one(&mut *tx).await?;
    let limit = state.limits.personal_tokens_per_account;
    if count >= limit {
        return Err(ApiError::limit(
            StatusCode::BAD_REQUEST,
            format!("An account can have up to {limit} personal tokens"),
            &rchat_settings::items::PERSONAL_TOKENS_PER_ACCOUNT,
        ));
    }
    let servers = server_list(&mut tx, &session.user.username, req.servers).await?;
    let id:i64=sqlx::query_scalar("INSERT INTO grants(uid,kind,name,level,scopes,servers,register_apps,created_at,updated_at,expires_at) VALUES($1,'personal',$2,$3,$4,$5,$6,$7,$7,$8) RETURNING id")
        .bind(uid).bind(&name).bind(req.level.stored()).bind(scopes.join(" ")).bind(servers).bind(i64::from(req.register_apps)).bind(now).bind(expiry)
        .fetch_one(&mut *tx).await?;
    let token = one(&mut tx, &state, uid, id).await?;
    let issued = issue(&mut tx, token, now).await?;
    let notice = notices::write(
        &mut tx,
        &session.user.username,
        Security::PersonalToken {
            name,
            never: expiry.is_none(),
            rotated: false,
        },
    )
    .await?;
    tx.commit().await?;
    notice.send(&state);
    Ok(private(issued))
}

/// Edit a personal token
///
/// Change a name, permissions or server selection. Confirmation is required.
/// The same credential uses the updated permissions immediately.
#[utoipa::path(patch,path="/api/v1/me/tokens/{id}",tag="Account",params(("id"=i64,Path,description="Token management handle")),request_body=PatchToken,responses(
    (status=200,body=PersonalToken,description="Updated token settings"),
    (status=400,body=ApiErrorBody,description="Invalid selection or name"),
    (status=401,body=ApiErrorBody,description="Sign in or confirm again"),
    (status=403,body=ApiErrorBody,description="Personal tokens are disabled"),
    (status=404,body=ApiErrorBody,description="No such active token of this account")
),security(("bearer"=[])))]
pub(crate) async fn patch_token(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    Json(req): Json<PatchToken>,
) -> Result<Private<PersonalToken>, ApiError> {
    if req.all_servers && req.servers.is_some() {
        return Err(ApiError::invalid(
            "Choose all servers or a selection",
            "servers",
        ));
    }
    confirm(&state, &session, req.reauth).await?;
    let mut tx = owner(&state, &session).await?;
    let uid = session.user.uid;
    let current = one(&mut tx, &state, uid, id).await?;
    let level = req.level.unwrap_or(current.level);
    let name = match req.name {
        Some(name) => name_of(&name)?,
        None => current.name,
    };
    let scopes = match req.scopes {
        Some(asked) => permissions(level, Some(asked))?,
        None => current.scopes,
    }
    .join(" ");
    let servers = if req.all_servers {
        None
    } else if let Some(names) = req.servers {
        server_list(&mut tx, &session.user.username, Some(names)).await?
    } else {
        current
            .servers
            .map(|s| serde_json::to_string(&s))
            .transpose()
            .map_err(ApiError::internal)?
    };
    let register = req.register_apps.unwrap_or(current.register_apps);
    sqlx::query("UPDATE grants SET name=$1,level=$2,scopes=$3,servers=$4,register_apps=$5,updated_at=$6 WHERE id=$7 AND uid=$8 AND kind='personal' AND revoked_at IS NULL")
        .bind(name).bind(level.stored()).bind(&scopes).bind(servers).bind(i64::from(register)).bind(state.clock.unix()).bind(id).bind(uid)
        .execute(&mut *tx).await?;
    sqlx::query("UPDATE grant_tokens SET scopes=$1 WHERE grant_id=$2 AND kind='personal' AND revoked_at IS NULL").bind(scopes).bind(id).execute(&mut *tx).await?;
    let token = one(&mut tx, &state, uid, id).await?;
    tx.commit().await?;
    super::sessions::revoked(&state, &session.user.username);
    Ok(private(token))
}

/// Rotate a personal token
///
/// Immediately replace the credential. The name, permissions, server selection and expiry stay the same.
#[utoipa::path(post,path="/api/v1/me/tokens/{id}/rotate",tag="Account",params(("id"=i64,Path,description="Token management handle")),request_body=RotateToken,responses(
    (status=200,body=IssuedToken,description="Replacement credential shown once"),
    (status=401,body=ApiErrorBody,description="Sign in or confirm again"),
    (status=403,body=ApiErrorBody,description="Personal tokens are disabled"),
    (status=404,body=ApiErrorBody,description="No such active token of this account")
),security(("bearer"=[])))]
pub(crate) async fn rotate_token(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    Json(req): Json<RotateToken>,
) -> Result<Private<IssuedToken>, ApiError> {
    confirm(&state, &session, req.reauth).await?;
    let mut tx = owner(&state, &session).await?;
    let now = state.clock.unix();
    let token = one(&mut tx, &state, session.user.uid, id).await?;
    sqlx::query("DELETE FROM grant_tokens WHERE grant_id=$1 AND kind='personal'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE grants SET updated_at=$1,trust_until=NULL,trust_used=NULL WHERE id=$2")
        .bind(now)
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let notice = notices::write(
        &mut tx,
        &session.user.username,
        Security::PersonalToken {
            name: token.name,
            never: token.expires_at.is_none(),
            rotated: true,
        },
    )
    .await?;
    let token = one(&mut tx, &state, session.user.uid, id).await?;
    let issued = issue(&mut tx, token, now).await?;
    tx.commit().await?;
    super::sessions::revoked(&state, &session.user.username);
    notice.send(&state);
    Ok(private(issued))
}

async fn revoke(
    state: &AppState,
    session: &Session,
    id: Option<i64>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = owner(state, session).await?;
    let changed=sqlx::query("DELETE FROM grants WHERE uid=$1 AND kind='personal' AND (CAST($2 AS BIGINT) IS NULL OR id=$2)")
        .bind(session.user.uid).bind(id).execute(&mut *tx).await?.rows_affected();
    if id.is_some() && changed == 0 {
        return Err(not_found());
    }
    tx.commit().await?;
    super::sessions::revoked(state, &session.user.username);
    Ok(ok())
}

/// Revoke a personal token
///
/// The credential immediately stops working.
#[utoipa::path(delete,path="/api/v1/me/tokens/{id}",tag="Account",params(("id"=i64,Path,description="Token management handle")),responses(
    (status=200,body=OkResp,description="Token revoked"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required"),
    (status=404,body=ApiErrorBody,description="No such token of this account")
),security(("bearer"=[])))]
pub(crate) async fn revoke_token(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
) -> Result<Json<OkResp>, ApiError> {
    revoke(&state, &session, Some(id)).await
}

/// Revoke all personal tokens
///
/// This leaves signed-in sessions and application grants unchanged.
#[utoipa::path(delete,path="/api/v1/me/tokens",tag="Account",responses(
    (status=200,body=OkResp,description="All personal tokens revoked"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required")
),security(("bearer"=[])))]
pub(crate) async fn revoke_tokens(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<OkResp>, ApiError> {
    revoke(&state, &session, None).await
}
