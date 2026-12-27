use super::{
    ApiError, Authed, NAME_MAX, OkResp,
    auth::{Me, me_payload},
    reauth::{AuthedSession, ReAuthBody},
};
use crate::{
    infrastructure::domains::providers,
    sso::{
        accounts::{NameIssue, SignIn},
        flow::{self, CallbackError, FlowKind, NewFlow, Return},
    },
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Deserialize)]
pub(crate) struct StartParams {
    #[serde(rename = "return")]
    ret: Option<String>,
    port: Option<u16>,
    state: Option<String>,
    origin: Option<String>,
    challenge: Option<String>,
    ticket: Option<String>,
    confirm: Option<String>,
}
#[derive(Deserialize)]
pub(crate) struct CallbackParams {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
    iss: Option<String>,
}

fn redirect(url: String) -> Response {
    (
        StatusCode::FOUND,
        [
            (header::LOCATION, url.as_str()),
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
    )
        .into_response()
}
fn back(state: &AppState, ret: Return, query: &str) -> Result<Response, ApiError> {
    let public = providers::public(state).ok_or_else(flow::expired)?;
    Ok(redirect(flow::return_url(ret, &public, query)))
}
fn callback_error(
    state: &AppState,
    provider: &str,
    ret: Return,
    error: CallbackError,
) -> Result<Response, ApiError> {
    tracing::warn!(provider, ?error, "OIDC sign-in failed");
    back(state, ret, error.query())
}

/// Which operation the ticket authorizes.
#[derive(Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TicketPurpose {
    Link,
    Reauth,
}

/// Request a one-time ticket for a provider flow.
#[derive(Deserialize, ToSchema)]
pub struct TicketReq {
    /// Configured provider ID.
    pub provider: String,
    /// Operation to authorize.
    pub purpose: TicketPurpose,
    /// Confirmation for linking a new identity.
    pub reauth: Option<ReAuthBody>,
}

/// Single-use ticket to pass to the start endpoint.
#[derive(Serialize, ToSchema)]
pub struct TicketResp {
    /// Opaque ticket valid for five minutes.
    pub ticket: String,
}

/// Obtain a ticket for a signed-in account.
///
/// Pass the ticket to the provider's start URL on the same domain as the session.
/// Linking requires a password, backup phrase or fresh code from an existing link.
/// For a backup phrase, sign the recovery challenge with purpose `link_idp` and the target provider ID as context.
#[utoipa::path(post, path="/api/v1/me/sso/ticket", tag="Account", request_body=TicketReq, responses((status=200,description="Single-use provider ticket",body=TicketResp),(status=400,description="Missing confirmation or unsuitable provider"),(status=401,description="Missing or invalid session")),security(("bearer"=[])))]
pub(crate) async fn ticket(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(q): Json<TicketReq>,
) -> Result<impl IntoResponse, ApiError> {
    let provider = state
        .sso
        .provider(&q.provider)
        .ok_or_else(|| ApiError::conflict(StatusCode::BAD_REQUEST, "Not linked"))?;
    providers::require(&state, &q.provider, false).await?;
    if session.user.principal.grant().is_some()
        || !providers::session_matches(
            &mut *state.db.acquire().await?,
            &crate::db::secret_key(&session.token),
        )
        .await?
    {
        return Err(super::access::not_found());
    }
    let ticket = match q.purpose {
        TicketPurpose::Link => {
            let exists: Option<i32> = sqlx::query_scalar(
                "SELECT 1 FROM sso_links WHERE username=$1 AND (provider=$2 OR issuer=$3) LIMIT 1",
            )
            .bind(&session.user.username)
            .bind(&q.provider)
            .bind(&provider.config.issuer)
            .fetch_optional(&state.db)
            .await?;
            if exists.is_some() {
                return Err(ApiError::conflict(
                    StatusCode::BAD_REQUEST,
                    "Already linked",
                ));
            }
            let proof = q
                .reauth
                .ok_or_else(|| ApiError::invalid(super::reauth::ONE_WAY, "reauth"))?
                .try_into()?;
            super::reauth::check(
                &state,
                &session,
                proof,
                super::reauth::Purpose::LinkIdp {
                    provider: q.provider.clone(),
                },
            )
            .await?;
            flow::issue_ticket(&state, &session, &q.provider, FlowKind::Link).await?
        }
        TicketPurpose::Reauth => flow::reauth_ticket(&state, &session, &provider).await?,
    };
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(TicketResp { ticket }),
    ))
}

/// An external sign-in method attached to this account.
#[derive(Serialize, ToSchema)]
pub struct LinkedProvider {
    /// Provider identifier.
    pub provider: String,
    /// Configured display name, falling back to the identifier.
    pub name: String,
    /// Unix time in seconds when this sign-in was linked.
    pub linked_at: i64,
    /// Whether this provider can currently be removed while preserving usable sign-in methods.
    pub can_unlink: bool,
}

/// List this account's linked sign-in methods.
///
/// Returns each provider ID, display name, link creation time and current unlink eligibility. DELETE checks eligibility again.
#[utoipa::path(get,path="/api/v1/me/sso",operation_id="sso_list", tag="Account", responses((status=200,description="Linked providers",body=Vec<LinkedProvider>),(status=401,description="Missing or invalid session")),security(("bearer"=[])))]
pub(crate) async fn list(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<LinkedProvider>>, ApiError> {
    let rows = crate::sso::accounts::account_links(&state.db, &state, &user).await?;
    Ok(Json(
        rows.into_iter()
            .map(|link| {
                let provider = link.provider;
                let name = state
                    .sso
                    .provider(&provider)
                    .map_or_else(|| provider.clone(), |p| p.config.name.clone());
                LinkedProvider {
                    provider,
                    name,
                    linked_at: link.linked_at,
                    can_unlink: link.can_unlink,
                }
            })
            .collect(),
    ))
}

/// Confirmation for removing a linked provider.
#[derive(Deserialize, ToSchema)]
pub struct UnlinkReq {
    /// The account password, a fresh code from a linked provider, or a backup phrase proof
    /// (purpose `unlink_idp`, the provider ID as context).
    pub reauth: ReAuthBody,
}

/// Remove a linked sign-in method.
///
/// Removing a configured sign-in requires a local password or another link matching a configured provider ID and issuer, and a confirmation like linking one. Existing sessions stay signed in.
#[utoipa::path(delete,path="/api/v1/me/sso/{provider}",tag="Account",params(("provider"=String,Path,description="Linked provider ID")),request_body=UnlinkReq,responses((status=200,description="Provider removed",body=OkResp),(status=400,description="Another sign-in method is required, or not exactly one way to confirm"),(status=401,description="Missing or unknown bearer token, or a confirmation that does not hold"),(status=404,description="Provider link missing")),security(("bearer"=[])))]
pub(crate) async fn unlink(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(provider): Path<String>,
    Json(req): Json<UnlinkReq>,
) -> Result<Json<OkResp>, ApiError> {
    if crate::infrastructure::domains::alias() {
        providers::require(&state, &provider, false).await?;
        if !providers::session_matches(
            &mut *state.db.acquire().await?,
            &crate::db::secret_key(&session.token),
        )
        .await?
        {
            return Err(super::access::not_found());
        }
    }
    crate::sso::accounts::may_unlink(&state, &session.user, &provider).await?;
    let proof = req.reauth.try_into()?;
    super::reauth::check(
        &state,
        &session,
        proof,
        super::reauth::Purpose::UnlinkIdp {
            provider: provider.clone(),
        },
    )
    .await?;
    crate::sso::accounts::unlink(&state, &session.user, &provider).await?;
    Ok(super::ok())
}

/// Remove the provider with ID `ticket`.
///
/// This is the literal `ticket` case of the provider removal endpoint.
#[utoipa::path(delete,path="/api/v1/me/sso/ticket",tag="Account",request_body=UnlinkReq,responses((status=200,description="Provider removed",body=OkResp),(status=400,description="Another sign-in method is required, or not exactly one way to confirm"),(status=401,description="Missing or unknown bearer token, or a confirmation that does not hold"),(status=404,description="Provider link missing")),security(("bearer"=[])))]
pub(crate) async fn unlink_ticket_provider(
    state: State<AppState>,
    session: AuthedSession,
    req: Json<UnlinkReq>,
) -> Result<Json<OkResp>, ApiError> {
    unlink(state, session, Path("ticket".into()), req).await
}

/// Begin sign-in with a client-generated S256 challenge.
///
/// The provider must be offered on this domain. Verified aliases support
/// the local web page and native app. Other returns require the primary.
/// Web clients and the command line require approval on the instance.
/// A loopback return always uses 127.0.0.1 and the fixed /sso path.
#[utoipa::path(get, path = "/api/v1/auth/oidc/{provider}/start", tag = "Auth", params(("provider"=String,Path,description="Configured provider ID"),("return"=String,Query,description="web, app, client, or loopback"),("port"=Option<u16>,Query,description="Loopback listener port, 1024 through 65535"),("state"=Option<String>,Query,description="Loopback client nonce, 32 bytes in unpadded base64url"),("origin"=Option<String>,Query,description="Exact requesting origin for client returns"),("ticket"=Option<String>,Query,description="Single-use account ticket for web or app returns"),("confirm"=Option<String>,Query,description="1 requests fresh ordinary login for an existing linked account. Incompatible with ticket."),("challenge"=String,Query,description="Unpadded base64url SHA-256 digest of the client verifier")), responses((status=302,description="Provider authorization or fixed sign-in return URL"),(status=400,description="Invalid parameters"),(status=404,description="Unknown provider")), security(()))]
pub(crate) async fn start(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<StartParams>,
) -> Result<Response, ApiError> {
    let provider = state
        .sso
        .provider(&id)
        .ok_or_else(super::access::not_found)?;
    providers::require(&state, &id, false).await?;
    let ret = match (q.ret.as_deref(), q.origin, q.port, q.state) {
        (Some("web"), None, None, None) => Return::Web,
        (Some("app"), None, None, None) => Return::App,
        (Some("client"), Some(origin), None, None) if valid_client_origin(&origin) => {
            Return::Client { origin }
        }
        (Some("loopback"), None, Some(port @ 1024..), Some(state))
            if q.ticket.is_none()
                && q.confirm.is_none()
                && rchat_identity::pkce::challenge_shape(&state) =>
        {
            Return::Loopback { port, state }
        }
        _ => return Err(ApiError::invalid("Invalid return origin", "return")),
    };
    if !providers::allowed_return(&ret) {
        return Err(super::access::not_found());
    }
    let challenge = q
        .challenge
        .filter(|challenge| rchat_identity::pkce::challenge_shape(challenge))
        .ok_or_else(|| ApiError::invalid("Invalid challenge", "challenge"))?;
    if matches!(ret, Return::Client { .. }) && q.ticket.is_some() {
        return Err(ApiError::invalid(
            "Account tickets require a web or app return",
            "ticket",
        ));
    }
    let confirm = match q.confirm.as_deref() {
        Some("1") if q.ticket.is_none() => true,
        None => false,
        _ => return Err(ApiError::invalid("Invalid confirmation mode", "confirm")),
    };
    let (kind, user, session_key) = if let Some(value) = q.ticket {
        let Some(ticket) = flow::take_ticket(&state.db, &value, &id, state.clock.unix()).await?
        else {
            return callback_error(&state, &id, ret, CallbackError::Expired);
        };
        (ticket.kind, Some(ticket.user), Some(ticket.session_key))
    } else {
        (FlowKind::Login, None, None)
    };
    match flow::begin(
        &state,
        &provider,
        NewFlow {
            confirm,
            kind,
            ret: ret.clone(),
            challenge,
            user,
            session_key,
        },
    )
    .await
    {
        Ok(url) => Ok(redirect(url.into())),
        Err(e) => callback_error(&state, &id, ret, e),
    }
}

/// Redeem the provider response.
///
/// Only the domain that started the flow may redeem the provider code.
/// Only a verifier-bound single-use code or an error appears in the return URL.
#[utoipa::path(get, path = "/api/v1/auth/oidc/{provider}/callback", tag = "Auth", params(("provider"=String,Path,description="Configured provider ID"),("state"=String,Query,description="State value from the authorization request"),("code"=Option<String>,Query,description="Provider authorization code"),("error"=Option<String>,Query,description="Provider authorization error"),("iss"=Option<String>,Query,description="Authorization response issuer, when supplied by the provider")), responses((status=302,description="Redirect to sign-in return URL"),(status=404,description="Unknown provider")), security(()))]
pub(crate) async fn callback(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(q): Query<CallbackParams>,
) -> Result<Response, ApiError> {
    let provider = state
        .sso
        .provider(&id)
        .ok_or_else(super::access::not_found)?;
    providers::require(&state, &id, false).await?;
    let state_param = q.state.as_deref().unwrap_or_default();
    let result = if q
        .iss
        .as_ref()
        .is_some_and(|iss| *iss != provider.config.issuer)
    {
        Err(CallbackError::Failed)
    } else {
        match (q.error.as_deref(), q.code.as_deref()) {
            (Some("access_denied"), None) => Err(CallbackError::Denied),
            (None, Some(code)) if !code.is_empty() => Ok(code),
            _ => Err(CallbackError::Failed),
        }
    };
    let result = match result {
        Ok(code) => flow::finish(&state, &provider, state_param, code).await,
        Err(e) => flow::finish_response(&state, &provider, state_param, Err(e)).await,
    };
    match result {
        Ok((ret, value)) => {
            let key = if matches!(ret, Return::Client { .. } | Return::Loopback { .. }) {
                "consent"
            } else {
                "code"
            };
            back(&state, ret, &format!("{key}={value}"))
        }
        Err((ret, e)) => callback_error(&state, &id, ret, e),
    }
}

/// Proof of possession for a returned sign-in code.
#[derive(Deserialize, ToSchema)]
pub struct ExchangeReq {
    /// Single-use sign-in code received by the client.
    pub code: String,
    /// Original client-generated PKCE verifier.
    pub verifier: String,
    /// Chosen local username when retrying a username selection.
    pub username: Option<String>,
    /// Saved local username, required only when start requested confirmation.
    pub confirm_as: Option<String>,
}
/// Result of exchanging a verifier-bound sign-in code.
#[derive(Serialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExchangeResp {
    /// A session is ready for the verified account.
    Session {
        /// Bearer token for the signed-in account.
        token: String,
        /// Profile of the signed-in account.
        user: Box<Me>,
        /// Whether this provider supports configured sign-out.
        end_session: bool,
        /// Local return path for a sign-in through the site's proxy.
        #[serde(skip_serializing_if = "Option::is_none")]
        #[schema(required = false)]
        to: Option<String>,
        /// Fresh Settings proof when explicitly requested at sign-in.
        #[serde(skip_serializing_if = "Option::is_none")]
        confirmation: Option<flow::Confirmation>,
        /// A general trust token of the new session, when a sign-in trust token paid for the
        /// request.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[schema(required = false)]
        trust: Option<crate::api::trust::TrustGrant>,
    },
    /// A local account name is required to finish this exchange.
    PickUsername {
        /// Suggested local username, when available.
        suggestion: Option<String>,
        /// Reason for selecting a username, either taken or invalid.
        #[schema(value_type=String)]
        reason: NameIssue,
    },
    /// A provider identity has been attached to an existing local account.
    Linked {
        /// Configured provider ID of the linked identity.
        provider: String,
    },
}

/// Exchange the single-use code with the original verifier.
///
/// Exchange on the same domain that started and completed sign-in.
/// Unknown, expired, consumed, and mismatched codes give the same error. Session tokens appear only in the JSON response.
#[utoipa::path(post, path = "/api/v1/auth/oidc/exchange", tag = "Auth",request_body=ExchangeReq, responses((status=200,description="Session, linked provider or username selection",body=ExchangeResp),(status=400,description="Sign-in expired. Try again, or invalid username"),(status=401,description="A local second factor is required. Send the challenge to /auth/second_factor.",body=super::ApiErrorBody),(status=403,description="Account or registration policy denied sign-in")), security(()))]
pub(crate) async fn exchange(
    State(state): State<AppState>,
    paid: crate::api::trust::SigninPaid,
    Json(q): Json<ExchangeReq>,
) -> Result<Response, ApiError> {
    exchange_code(state, paid, q, Exchange::Login).await
}

/// Exchange a fresh saved-account login code for a session and Settings proof.
///
/// Requires the original verifier and saved username in `confirm_as`. Only codes from an ordinary login started with `confirm=1` are accepted.
#[utoipa::path(post, path = "/api/v1/auth/oidc/exchange/confirmation", tag = "Auth", request_body=ExchangeReq, responses((status=200,description="Session and one-use proof for the saved account",body=ExchangeResp),(status=400,description="Invalid, expired or incompatible exchange"),(status=401,description="A local second factor is required. Send the challenge to /auth/second_factor.",body=super::ApiErrorBody),(status=403,description="Account or provider link does not permit sign-in")), security(()))]
pub(crate) async fn exchange_confirmation(
    State(state): State<AppState>,
    paid: crate::api::trust::SigninPaid,
    Json(q): Json<ExchangeReq>,
) -> Result<Response, ApiError> {
    exchange_code(state, paid, q, Exchange::Confirm).await
}

pub(crate) enum Exchange {
    Login,
    Confirm,
    Forward,
}

pub(crate) async fn exchange_code(
    state: AppState,
    paid: crate::api::trust::SigninPaid,
    q: ExchangeReq,
    mode: Exchange,
) -> Result<Response, ApiError> {
    let confirm = matches!(mode, Exchange::Confirm);
    let forward = matches!(mode, Exchange::Forward);
    let invalid = || {
        if forward {
            ApiError::invalid("Invalid or expired code", "code")
        } else {
            flow::expired()
        }
    };
    if q.code.len() > 64
        || !rchat_identity::pkce::verifier_shape(&q.verifier)
        || (forward && q.confirm_as.is_some())
    {
        return Err(invalid());
    }
    let app = flow::take_login(&state.db, &q.code, state.clock.unix(), forward)
        .await
        .map_err(|error| {
            if error.status() == StatusCode::BAD_REQUEST {
                invalid()
            } else {
                error
            }
        })?;
    if app.forward_to.is_some() != forward
        || !rchat_identity::pkce::verifier_ok(&q.verifier, &app.challenge)
    {
        return Err(invalid());
    }
    app.check_domain(&state, &mut *state.db.acquire().await?)
        .await?;
    let provider = app.method(&state.sso).ok_or_else(invalid)?;
    if app.confirm != confirm
        || confirm != q.confirm_as.is_some()
        || (confirm && (app.kind != FlowKind::Login || q.username.is_some()))
    {
        return Err(flow::expired());
    }
    match (app.kind, app.user.as_deref(), app.session_key.as_deref()) {
        (FlowKind::Link, Some(user), Some(key)) => {
            crate::sso::accounts::link(&state, user, key, &app.identity).await?;
            return Ok((
                [(header::CACHE_CONTROL, "no-store")],
                Json(ExchangeResp::Linked {
                    provider: app.identity.provider,
                }),
            )
                .into_response());
        }
        (FlowKind::Login, None, None) => (),
        _ => return Err(flow::expired()),
    }
    let result = async {
        if let Some(name) = &q.username {
            super::check_len(name, NAME_MAX, "Username")?;
        }
        if let Some(name) = &q.confirm_as {
            super::check_len(name, NAME_MAX, "Username")?;
        }
        crate::sso::accounts::exchange(&state, &app, q.username.as_deref(), q.confirm_as.as_deref())
            .await
    }
    .await;
    let response = match result {
        Ok(SignIn::Session {
            user,
            token,
            confirmation,
            ..
        }) => {
            let me = me_payload(&state.db, &user, state.clock.unix()).await?;
            let end_session = provider.end_session(&state.sso).await;
            let trust = paid.for_new_session(&state, &token).await;
            ExchangeResp::Session {
                token,
                user: Box::new(me),
                end_session,
                to: app.forward_to,
                confirmation,
                trust,
            }
        }
        Ok(SignIn::NeedsUsername { suggestion, reason }) => {
            flow::put_back(&state.db, &q.code, &app, app.expires_at).await?;
            ExchangeResp::PickUsername { suggestion, reason }
        }
        Err(e) => {
            if q.username.is_some() && e.status() == StatusCode::BAD_REQUEST {
                flow::put_back(&state.db, &q.code, &app, app.expires_at).await?;
            }
            return Err(e);
        }
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response())
}

/// Signed notification from the configured identity provider.
#[derive(Deserialize, ToSchema)]
pub struct LogoutForm {
    /// Provider-signed back-channel logout JWT.
    logout_token: String,
}

/// End the provider sessions identified by a verified logout notification.
///
/// Accepts a signed logout token as form data. A session ID selects matching sessions from this
/// provider. A subject alone selects this provider's sessions for the linked account.
/// A verified notification ends the matching sessions across all site domains.
#[utoipa::path(post, path = "/api/v1/auth/oidc/{provider}/backchannel_logout", tag = "Auth", params(("provider"=String,Path,description="Configured provider ID")), request_body(content=LogoutForm,content_type="application/x-www-form-urlencoded"), responses((status=200,description="Matching sessions ended"),(status=400,description="Invalid logout request"),(status=404,description="Unknown provider")), security(()))]
pub(crate) async fn backchannel_logout(
    State(state): State<AppState>,
    Path(id): Path<String>,
    form: Result<axum::Form<LogoutForm>, axum::extract::rejection::FormRejection>,
) -> Result<Response, ApiError> {
    use crate::sso::{accounts::oidc_key, audit, jwt};
    let provider = state
        .sso
        .provider(&id)
        .ok_or_else(super::access::not_found)?;
    providers::require(&state, &id, true).await?;
    let invalid = |_| invalid_request();
    let token = form.map_err(|_| invalid_request())?.0.logout_token;
    let (alg, kid) = jwt::header(&token).map_err(invalid)?;
    let key = provider
        .key(state.sso.http(), alg, kid.as_deref())
        .await
        .map_err(invalid)?;
    let cfg = &provider.config;
    let claims = jwt::verify_logout_token(
        &token,
        &key,
        alg,
        &cfg.issuer,
        &cfg.client_id,
        state.clock.unix(),
    )
    .map_err(invalid)?;
    let mut tx = crate::db::begin_write(&state.db).await?;
    let users: Vec<String> = if let Some(sid) = claims.sid {
        super::two_factor::provider::cancel(&mut tx, &id, Some(&oidc_key(&sid)), None).await?;
        sqlx::query_scalar(
            "DELETE FROM tokens WHERE sso_provider=$1 AND sso_sid=$2 RETURNING username",
        )
        .bind(&id)
        .bind(oidc_key(&sid).as_str())
        .fetch_all(&mut *tx)
        .await?
    } else {
        let sub = claims.sub.ok_or_else(invalid_request)?;
        super::two_factor::provider::cancel(&mut tx, &id, None, Some(&oidc_key(&sub))).await?;
        sqlx::query_scalar(
            "DELETE FROM tokens WHERE sso_provider=$1 AND username IN
             (SELECT username FROM sso_links WHERE issuer=$2 AND subject=$3)
             RETURNING username",
        )
        .bind(&id)
        .bind(&cfg.issuer)
        .bind(oidc_key(&sub).as_str())
        .fetch_all(&mut *tx)
        .await?
    };
    tx.commit().await?;
    let count = users.len();
    for username in users.into_iter().collect::<std::collections::BTreeSet<_>>() {
        state
            .hub
            .broadcast(crate::ws::WsEvent::TokensRevoked { username });
    }
    audit::note(
        &state.db,
        "sso",
        "sso.backchannel_logout",
        Some(&id),
        serde_json::json!({"sessions": count}),
    )
    .await;
    Ok(([(header::CACHE_CONTROL, "no-store")], ()).into_response())
}

/// The OpenID back-channel logout refusal, in the shape that specification gives it.
fn invalid_request() -> ApiError {
    ApiError::spec(axum::http::StatusCode::BAD_REQUEST, "invalid_request")
}

#[cfg(test)]
mod tests;

fn valid_client_origin(origin: &str) -> bool {
    let Ok(url) = url::Url::parse(origin) else {
        return false;
    };
    url.origin().ascii_serialization() == origin
        && (url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
}

/// A client login receipt and the decision on it.
#[derive(Deserialize, ToSchema)]
pub struct ConsentRequest {
    /// Receipt from the consent return of the sign-in.
    receipt: String,
    /// Describe the login, allow it, or cancel it.
    action: flow::ConsentAction,
}
/// Describe or decide an outstanding client login from the instance's own consent page.
///
/// No authentication. The `Origin` header must be this instance's public origin. Allow and
/// cancel use up the receipt.
#[utoipa::path(post,path="/api/v1/auth/oidc/client-consent",tag="Auth",request_body=ConsentRequest,
 responses((status=200,description="Recorded destination and approved code, if any",body=flow::ConsentResult),(status=400,description="Invalid or expired receipt"),(status=403,description="Consent must come from this instance")),security(()))]
pub(crate) async fn client_consent(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(q): Json<ConsentRequest>,
) -> Result<Response, ApiError> {
    if crate::infrastructure::domains::alias() || providers::Binding::current().is_none() {
        return Err(super::access::not_found());
    }
    let public = state
        .instance
        .public_url
        .as_ref()
        .ok_or_else(|| {
            ApiError::off_site(
                axum::http::StatusCode::BAD_REQUEST,
                "Missing public URL",
                &rchat_settings::items::PUBLIC_URL,
            )
        })?
        .origin()
        .ascii_serialization();
    if headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) != Some(public.as_str()) {
        return Err(ApiError::conflict(
            StatusCode::FORBIDDEN,
            "Consent must come from this instance",
        ));
    }
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(flow::client_consent(&state, &q.receipt, q.action, state.clock.unix()).await?),
    )
        .into_response())
}
