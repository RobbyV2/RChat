//! Consent lives on the issuer. The page receives display data, not the
//! registered redirect, PKCE challenge or state. A decision consumes exactly
//! one pending request in the same transaction as any resulting code.
pub(super) mod grants;

use super::{
    authorize::{self, params::Authorization},
    client::{self, Client, Problem},
};
use crate::{
    api::{
        ApiError, ApiErrorBody,
        applications::{self, ApplicationCard},
        pending::{self, Kind},
        reauth::{self, AuthedSession, Purpose, ReAuthBody, Session},
        sessions,
    },
    crypt::secrets::Sealer,
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
};
use grants::Selection;
use rchat_identity::scopes::{self, ApplicationScopes};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub(super) type Private<T> = ([(header::HeaderName, &'static str); 1], Json<T>);
pub(super) fn private<T>(value: T) -> Private<T> {
    ([(header::CACHE_CONTROL, "no-store")], Json(value))
}

/// What the issuer can display before a person chooses whether to sign in.
#[derive(Serialize, ToSchema)]
pub struct AuthorizationRequest {
    /// Display details, including owners, verification and registration date.
    application: ApplicationCard,
    /// Return host or reverse-domain private scheme. No path or query.
    redirect_host: String,
    /// Public device keys pushed directly by the application.
    #[serde(skip_serializing_if = "Option::is_none")]
    e2ee_device: Option<rchat_e2ee::device::application::ApplicationKeys>,
    /// Requested permissions, including openid and profile.
    pub(super) scopes: Vec<String>,
    /// Permissions the person may decline individually.
    optional_scopes: Vec<String>,
    /// Initial permission selection, before any edits.
    selected_scopes: Vec<String>,
    /// Servers suggested for joining on this person's behalf.
    join_servers: Vec<String>,
    /// Servers selected in a still-covering grant for this account.
    selected_servers: Vec<String>,
    /// Prompt words requested by the application.
    prompts: Vec<String>,
    /// An optional hint to match against local accounts only.
    login_hint: Option<String>,
    /// Ask for confirmation before approving this request.
    reauthenticate: bool,
    /// The selected account has already approved the whole request.
    covered: bool,
}

async fn load(
    state: &AppState,
    handle: &str,
    issuer: &str,
) -> Result<(Authorization, Client), ApiError> {
    let mut conn = state.db.acquire().await?;
    let data =
        pending::inspect_authorization(&mut conn, &state.crypt, handle, state.clock.unix()).await?;
    let request: Authorization = serde_json::from_str(&data).map_err(ApiError::internal)?;
    let client = Client::for_consent(&mut conn, &request.client_id)
        .await?
        .ok_or_else(pending::expired)?;
    drop(conn);
    if !request.live(&client, issuer, authorize::encrypted_allowed(state).await) {
        return Err(pending::expired());
    }
    Ok((request, client))
}

pub(super) fn permission_rules(client: &Client) -> ApplicationScopes {
    ApplicationScopes {
        allowed: client.settings.scopes.clone(),
        optional: client.settings.optional_scopes.clone(),
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct Authentication {
    pub(super) auth_time: i64,
    pub(super) amr: String,
    pub(super) session_id: String,
}

pub(super) async fn authentication(
    conn: &mut sqlx::AnyConnection,
    session: &Session,
) -> Result<Authentication, ApiError> {
    sqlx::query_as("SELECT COALESCE(auth_time,created_at) AS auth_time,amr,COALESCE(session_id,token) AS session_id FROM tokens WHERE token=$1 AND username=$2")
        .bind(db::secret_key(&session.token)).bind(&session.user.username).fetch_optional(conn).await?.ok_or_else(crate::api::unauthorized)
}

fn needs_proof(
    request: &Authorization,
    session: &Session,
    auth: &Authentication,
    now: i64,
) -> bool {
    request.prompt("login")
        || request
            .max_age
            .is_some_and(|max| max == 0 || now.saturating_sub(auth.auth_time) > max)
        || (request.wants_two_factor
            && session.user.totp_at.is_some()
            && !auth.amr.split(',').any(|s| s == "mfa"))
}

/// Read a sign-in request
///
/// The handle identifies one checked request for ten minutes. Pass the selected
/// account's bearer token to check whether that account has already consented.
#[utoipa::path(get,path="/api/v1/oauth/requests/{handle}",tag="Applications",params(("handle"=String,Path,description="Authorization handle from the sign-in page")),responses(
    (status=200,body=AuthorizationRequest,description="Application and requested permissions"),
    (status=400,body=ApiErrorBody,description="The request has expired or changed"),
    (status=404,body=ApiErrorBody,description="The issuer is unavailable")
),security((),("bearer"=[])))]
pub(crate) async fn authorization_request(
    State(state): State<AppState>,
    Path(handle): Path<String>,
    headers: HeaderMap,
    auth: Result<AuthedSession, ApiError>,
) -> Result<Private<AuthorizationRequest>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let (request, client) = load(&state, &handle, &issuer).await?;
    let Json(mut application) =
        applications::application_card(State(state.clone()), Path(client.id.clone())).await?;
    let is_admin = auth
        .as_ref()
        .is_ok_and(|AuthedSession(session)| session.user.staff().is_some());
    let mut reauthenticate = request.prompt("login");
    let mut selected_servers = Vec::new();
    let mut covered = false;
    if let Ok(AuthedSession(session)) = auth {
        application.with_servers(&state, &session.user).await?;
        if client.proxy {
            application
                .describe_proxy(super::proxy::effect(&state, &request, &session.user).await?);
        }
        let now = state.clock.unix();
        let mut conn = state.db.acquire().await?;
        reauthenticate = needs_proof(
            &request,
            &session,
            &authentication(&mut conn, &session).await?,
            now,
        );
        if let Some(prior) = grants::previous(&mut conn, session.user.uid, &client, now).await? {
            covered = prior.covers(&request, &client, &[], &request.join_servers);
            if covered && request.scopes.iter().any(|s| s == "servers") {
                selected_servers = prior.servers();
            }
        }
    }
    let rules = permission_rules(&client);
    let visible = scopes::granted(
        &request.scopes,
        is_admin,
        client.may_ask_admin,
        client.admin_scope,
    );
    let optional_scopes = visible
        .iter()
        .filter(|s| scopes::is_optional(&rules, s))
        .cloned()
        .collect();
    let selected_scopes = scopes::initial_ticks(&visible, &rules, is_admin);
    Ok(private(AuthorizationRequest {
        application,
        redirect_host: request.host(),
        e2ee_device: request.e2ee_device,
        scopes: visible,
        optional_scopes,
        selected_scopes,
        join_servers: request.join_servers,
        selected_servers,
        prompts: request.prompts,
        login_hint: request.login_hint,
        reauthenticate,
        covered,
    }))
}

/// Channel chosen by the person for an incoming webhook.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct WebhookPick {
    /// Server key of the chosen channel.
    pub(super) server: String,
    /// Numeric channel identifier.
    pub(super) channel: i64,
}

/// A decision by the account selected on the consent page.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AuthorizationDecision {
    /// True to approve these permissions. False denies the sign-in.
    pub(super) approve: bool,
    /// Permissions approved by the person, including all required ones.
    #[serde(default)]
    pub(super) scopes: Vec<String>,
    /// Server keys to which these permissions apply.
    #[serde(default)]
    servers: Vec<String>,
    /// Servers the application may join on the person's behalf.
    #[serde(default)]
    joins: Vec<String>,
    /// The chosen channel when granting webhook.incoming.
    pub(super) webhook: Option<WebhookPick>,
    /// Whether this client remembers the selected account locally.
    #[serde(default)]
    remember_account: bool,
    /// Confirmation for stale or sensitive sign-ins.
    pub(super) reauth: Option<ReAuthBody>,
    /// A silent request with several eligible accounts needs a selection.
    #[serde(default)]
    select_account: bool,
}

/// A registered return address including state and issuer.
#[derive(Serialize, ToSchema)]
pub struct AuthorizationResult {
    /// Grant awaiting a signed selection on an approved device.
    #[serde(skip_serializing_if = "Option::is_none")]
    encrypted_review: Option<i64>,
    /// Replace the current page with this address after the decision.
    redirect_to: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Code {
    pub grant_id: i64,
    #[serde(default)]
    pub encrypted_device: Option<String>,
    pub uid: i64,
    pub client_id: String,
    pub rev: i64,
    pub issuer: String,
    pub redirect: String,
    pub challenge: String,
    pub scopes: Vec<String>,
    pub nonce: Option<String>,
    pub sid: String,
    pub session_id: String,
    pub auth_time: i64,
    pub amr: Vec<String>,
    pub webhook: Option<WebhookPick>,
}

pub(super) fn validate(
    requested: &[String],
    suggested: &[String],
    client: &Client,
    body: &mut AuthorizationDecision,
) -> Result<Selection, ApiError> {
    let rules = permission_rules(client);
    let chosen = scopes::normalize_ticks(&body.scopes);
    let has = |s: &str| chosen.iter().any(|v| v == s);
    if chosen
        .iter()
        .any(|s| !requested.contains(s) || !client.allows(s))
        || requested
            .iter()
            .any(|s| !has(s) && !scopes::is_optional(&rules, s))
    {
        return Err(ApiError::invalid(
            "Choose only requested permissions and keep the required ones",
            "scopes",
        ));
    }
    if !has("servers") && !body.servers.is_empty() {
        return Err(ApiError::invalid(
            "Select the servers permission first",
            "servers",
        ));
    }
    if has("servers.join") && !suggested.is_empty() && body.joins.is_empty() {
        return Err(ApiError::invalid(
            "Choose at least one suggested server or turn off joins",
            "joins",
        ));
    }
    if (!has("servers.join") && !body.joins.is_empty())
        || body.joins.iter().any(|s| {
            s.is_empty() || s.len() > 64 || (!suggested.is_empty() && !suggested.contains(s))
        })
    {
        return Err(ApiError::invalid(
            "Choose only suggested servers to join",
            "joins",
        ));
    }
    if has("webhook.incoming") != body.webhook.is_some() {
        return Err(ApiError::invalid(
            "Choose one channel for the webhook",
            "webhook",
        ));
    }
    for items in [&mut body.servers, &mut body.joins] {
        items.sort();
        items.dedup();
    }
    Ok(Selection {
        scopes: chosen,
        servers: std::mem::take(&mut body.servers),
        joins: std::mem::take(&mut body.joins),
    })
}

fn denied(
    request: &Authorization,
    code: &'static str,
    reason: &'static str,
) -> Private<AuthorizationResult> {
    private(AuthorizationResult {
        encrypted_review: None,
        redirect_to: request.back(Err(Problem::new(code, reason))),
    })
}

pub(super) async fn validate_servers(
    conn: &mut sqlx::AnyConnection,
    user: &db::User,
    selected: &Selection,
) -> Result<(), ApiError> {
    for names in selected.servers.chunks(100) {
        let sql = format!(
            "SELECT COUNT(*) FROM members WHERE username=$1 AND server IN ({})",
            crate::api::placeholders(2, names.len())
        );
        let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql)).bind(&user.username);
        for name in names {
            query = query.bind(name);
        }
        if query.fetch_one(&mut *conn).await? != names.len() as i64 {
            return Err(ApiError::invalid(
                "Choose servers you have joined",
                "servers",
            ));
        }
    }
    Ok(())
}

/// Approve or deny an authorization request
///
/// Approval requires a signed-in account and a fresh review of application
/// settings. A successful decision consumes the request. Replace the consent
/// page with redirect_to. The authorization code is valid for one minute.
#[utoipa::path(post,path="/api/v1/oauth/requests/{handle}/decision",tag="Applications",request_body=AuthorizationDecision,params(("handle"=String,Path,description="Single-use authorization request handle")),responses(
    (status=200,body=AuthorizationResult,description="Registered return address with code or denial"),
    (status=400,body=ApiErrorBody,description="Expired request or invalid permission choice"),
    (status=401,body=ApiErrorBody,description="Sign in or confirm the selected account"),
    (status=404,body=ApiErrorBody,description="Unknown application"),
    (status=409,body=ApiErrorBody,description="The account has reached its application limit")
),security((),("bearer"=[])))]
pub(crate) async fn decide_authorization(
    State(state): State<AppState>,
    Path(handle): Path<String>,
    headers: HeaderMap,
    auth: Result<AuthedSession, ApiError>,
    Json(mut body): Json<AuthorizationDecision>,
) -> Result<Private<AuthorizationResult>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let (request, client) = load(&state, &handle, &issuer).await?;
    let silent = request.prompt("none");
    let now = state.clock.unix();
    let _remember_locally = body.remember_account;
    let mut refusal = None;
    let approved = if !body.approve {
        refusal = Some(("access_denied", "The person did not approve this request"));
        None
    } else if silent && body.select_account {
        refusal = Some(("account_selection_required", "Choose an account"));
        None
    } else {
        match auth {
            Ok(_) if silent && request.scopes.iter().any(|s| s == "webhook.incoming") => {
                refusal = Some(("consent_required", "Choose a channel for the webhook"));
                None
            }
            Ok(AuthedSession(session)) => {
                let proof = authentication(&mut *state.db.acquire().await?, &session).await?;
                let mut selection =
                    validate(&request.scopes, &request.join_servers, &client, &mut body)?;
                selection.scopes = scopes::granted(
                    &selection.scopes,
                    session.user.staff().is_some(),
                    client.may_ask_admin,
                    client.admin_scope,
                );
                let step_up = selection
                    .scopes
                    .iter()
                    .any(|s| scopes::scope_def(s).is_some_and(|d| d.step_up));
                if needs_proof(&request, &session, &proof, now) || step_up {
                    if silent {
                        refusal = Some(("login_required", "Confirm the selected account"));
                    } else {
                        let supplied = body.reauth.take().ok_or_else(|| {
                            ApiError::invalid_at(
                                StatusCode::UNAUTHORIZED,
                                "Confirm your sign-in",
                                "reauth",
                            )
                        })?;
                        reauth::check(
                            &state,
                            &session,
                            supplied.try_into()?,
                            Purpose::ApplicationConsent {
                                id: client.id.clone(),
                            },
                        )
                        .await?;
                    }
                }
                Some((session, selection))
            }
            Err(e) if silent && e.status().is_client_error() => {
                refusal = Some(if e.status() == StatusCode::UNAUTHORIZED {
                    ("login_required", "Sign in to continue")
                } else {
                    ("interaction_required", "Complete account setup")
                });
                None
            }
            Err(e) => return Err(e),
        }
    };
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    if let Some((session, _)) = &approved {
        sessions::hold_owner(&mut tx, &state, session).await?;
    }
    applications::lock_consent(&mut tx, &client.id).await?;
    let client = Client::for_consent(&mut tx, &client.id)
        .await?
        .ok_or_else(pending::expired)?;
    let taken = pending::take(&mut tx, &state.crypt, Kind::Authorize, 0, &handle, now).await?;
    let request: Authorization = serde_json::from_str(&taken.data).map_err(ApiError::internal)?;
    let encrypted_allowed = if request.e2ee_device.is_some() {
        sqlx::query(
            "SELECT 1 FROM settings WHERE key='application_encrypted_access' AND value='1'
            AND EXISTS (SELECT 1 FROM settings WHERE key='e2ee' AND value='1')",
        )
        .fetch_optional(&mut *tx)
        .await?
        .is_some()
    } else {
        false
    };
    if !request.live(&client, &issuer, encrypted_allowed) {
        return Err(pending::expired());
    }
    if let Some((code, reason)) = refusal {
        tx.commit().await?;
        return Ok(denied(&request, code, reason));
    }
    let (session, mut selection) = approved.ok_or_else(crate::api::unauthorized)?;
    let uid = session.user.uid;
    if selection.scopes.iter().any(|s| s == "admin")
        && !super::admin_scope::is_admin(&mut tx, uid).await?
    {
        selection.scopes.retain(|s| s != "admin");
    }
    let previous = grants::previous(&mut tx, uid, &client, now).await?;
    if silent
        && !previous
            .as_ref()
            .is_some_and(|p| p.covers(&request, &client, &selection.servers, &selection.joins))
    {
        tx.commit().await?;
        return Ok(denied(
            &request,
            "consent_required",
            "Approve the requested permissions",
        ));
    }
    validate_servers(&mut tx, &session.user, &selection).await?;
    let auth = authentication(&mut tx, &session).await?;
    let read = selection.scopes.iter().any(|s| s == "encrypted.read");
    let send = selection.scopes.iter().any(|s| s == "encrypted.send");
    if (send && !read) || (read && (silent || !encrypted_allowed)) {
        return Err(ApiError::invalid(
            "Review encrypted chats on an approved device",
            "scopes",
        ));
    }
    let issued = selection.scopes.clone();
    selection
        .scopes
        .retain(|s| !matches!(s.as_str(), "encrypted.read" | "encrypted.send"));
    let grant_id = grants::store(
        &mut tx,
        uid,
        Some(request.host()),
        &client,
        &selection,
        previous,
        now,
    )
    .await?;
    let sid = crate::identity::random_id();
    let encrypted_device = if read {
        let keys = request.e2ee_device.clone().ok_or_else(pending::expired)?;
        let device = keys.device_id.clone();
        crate::api::e2ee::applications::Review {
            grant: grant_id,
            application: rchat_e2ee::device::application::Application {
                id: client.id.clone(),
                name: client.settings.name.clone(),
            },
            keys,
            send,
            sid: sid.clone(),
        }
        .save(&mut tx, &sealer, uid, now)
        .await?;
        Some(device)
    } else {
        None
    };
    let data = Code {
        grant_id,
        encrypted_device,
        uid,
        client_id: client.id.clone(),
        rev: client.rev,
        issuer,
        redirect: request.redirect.clone(),
        challenge: request.challenge.clone(),
        scopes: issued,
        nonce: request.nonce.clone(),
        sid,
        session_id: auth.session_id,
        auth_time: auth.auth_time,
        amr: auth.amr.split(',').map(str::to_owned).collect(),
        webhook: body.webhook,
    };
    let code = authorize::put(&mut tx, &sealer, Kind::Code, uid, &client.id, &data, now).await?;
    tx.commit().await?;
    crate::api::grants::changed(&state, &session.user.username);
    Ok(private(AuthorizationResult {
        encrypted_review: read.then_some(grant_id),
        redirect_to: request.back(Ok(&code)),
    }))
}
