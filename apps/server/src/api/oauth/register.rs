//! RFC 7591 registration. The ordinary grant gate resolves the personal token,
//! checks its registration permission and charges it for proof of work.
use super::client::{self, Problem};
use crate::api;
use crate::{
    api::{
        ApiError, ApiErrorBody,
        applications::{self, settings::ApplicationSettings},
        trust::gate::Resolved,
    },
    state::AppState,
};
use axum::{
    Extension, Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[cfg(test)]
mod tests;

/// Metadata accepted when a personal token registers an OAuth client.
#[derive(Deserialize, ToSchema)]
pub struct RegistrationRequest {
    /// Public name of the service.
    client_name: String,
    /// Exact callback addresses.
    redirect_uris: Vec<String>,
    /// Use none for public clients, client_secret_basic or client_secret_post otherwise.
    token_endpoint_auth_method: Option<String>,
    /// Defaults to authorization_code.
    grant_types: Option<Vec<String>>,
    /// Only code is available.
    response_types: Option<Vec<String>>,
    /// Space-separated permissions the client may request.
    scope: Option<String>,
    /// Home page of this service.
    client_uri: Option<String>,
    /// Privacy policy.
    policy_uri: Option<String>,
    /// Terms of service.
    tos_uri: Option<String>,
    /// Start a sign-in at this endpoint.
    initiate_login_uri: Option<String>,
    /// Exact return addresses following sign-out.
    #[serde(default)]
    post_logout_redirect_uris: Vec<String>,
    /// Endpoint that accepts sign-out notifications.
    backchannel_logout_uri: Option<String>,
    /// Require a session identifier in sign-out notifications.
    #[serde(default)]
    backchannel_logout_session_required: bool,
    /// Require the client to push authorization requests before redirecting.
    #[serde(default)]
    require_pushed_authorization_requests: bool,
    /// Signing algorithm for ID tokens.
    id_token_signed_response_alg: Option<String>,
}

/// The assigned identifier, initial credentials and accepted client metadata.
#[derive(Serialize, ToSchema)]
pub struct RegistrationResponse {
    /// Public client identifier.
    client_id: String,
    /// Confidential clients receive this once.
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret: Option<String>,
    /// When this client was registered, in Unix seconds.
    client_id_issued_at: i64,
    /// Zero for a secret with no fixed expiry. Absent for public clients.
    #[serde(skip_serializing_if = "Option::is_none")]
    client_secret_expires_at: Option<i64>,
    /// Public name.
    client_name: String,
    /// Registered callback addresses.
    redirect_uris: Vec<String>,
    /// Client authentication method.
    token_endpoint_auth_method: String,
    /// Registered OAuth grants.
    grant_types: Vec<String>,
    /// The code response type.
    response_types: Vec<String>,
    /// Space-separated permissions.
    scope: String,
    /// Registered home page.
    #[serde(skip_serializing_if = "Option::is_none")]
    client_uri: Option<String>,
    /// Registered privacy policy.
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_uri: Option<String>,
    /// Registered terms of service.
    #[serde(skip_serializing_if = "Option::is_none")]
    tos_uri: Option<String>,
    /// Registered sign-in endpoint.
    #[serde(skip_serializing_if = "Option::is_none")]
    initiate_login_uri: Option<String>,
    /// Registered sign-out redirects.
    post_logout_redirect_uris: Vec<String>,
    /// Registered endpoint for sign-out notifications.
    #[serde(skip_serializing_if = "Option::is_none")]
    backchannel_logout_uri: Option<String>,
    /// Whether sign-out notifications must include a session.
    backchannel_logout_session_required: bool,
    /// Whether pushed authorization requests are required.
    require_pushed_authorization_requests: bool,
    /// Signing algorithm for ID tokens.
    id_token_signed_response_alg: String,
}

fn metadata_error() -> Problem {
    Problem::new(
        "invalid_client_metadata",
        "Check the client name, permissions and sign-in settings",
    )
}

fn redirect_error() -> Problem {
    Problem::new("invalid_redirect_uri", "Provide a valid callback address")
}

impl RegistrationRequest {
    fn settings(self) -> Result<(ApplicationSettings, String), Problem> {
        if self.redirect_uris.is_empty() {
            return Err(redirect_error());
        }
        let auth = self
            .token_endpoint_auth_method
            .unwrap_or_else(|| "client_secret_basic".into());
        let client_type = match auth.as_str() {
            "none" => "public",
            "client_secret_basic" | "client_secret_post" => "confidential",
            _ => return Err(metadata_error()),
        };
        let mut grant_types = self
            .grant_types
            .unwrap_or_else(|| vec!["authorization_code".into()]);
        if !grant_types
            .iter()
            .any(|grant| grant == "authorization_code")
            || self
                .response_types
                .is_some_and(|v| v.as_slice() != ["code"])
        {
            return Err(metadata_error());
        }
        for grant in &mut grant_types {
            if grant == super::device::GRANT_TYPE {
                *grant = "device_code".into();
            }
        }
        let app = ApplicationSettings {
            name: self.client_name,
            description: None,
            icon_color: None,
            homepage_url: self.client_uri,
            privacy_url: self.policy_uri,
            terms_url: self.tos_uri,
            initiate_login_uri: self.initiate_login_uri,
            client_type: client_type.into(),
            redirect_uris: self.redirect_uris,
            post_logout_uris: self.post_logout_redirect_uris,
            backchannel_uri: self.backchannel_logout_uri,
            backchannel_session: self.backchannel_logout_session_required,
            scopes: self
                .scope
                .as_deref()
                .unwrap_or("openid profile")
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
            optional_scopes: vec![],
            grant_types,
            require_par: self.require_pushed_authorization_requests,
            id_token_alg: self
                .id_token_signed_response_alg
                .unwrap_or_else(|| "RS256".into()),
        };
        Ok((app, auth))
    }
}

fn registration_error(error: ApiError) -> Response {
    if !matches!(
        error.status(),
        StatusCode::BAD_REQUEST | StatusCode::CONFLICT
    ) {
        return error.into_response();
    }
    match error.reason().and_then(|r| r.field.as_deref()) {
        Some("redirect_uris" | "post_logout_uris") => redirect_error().into_response(),
        _ => metadata_error().into_response(),
    }
}

/// Register a client with a personal token
///
/// Requires the personal token's register_apps permission. Its account owns
/// the new application and can manage it in Settings.
#[utoipa::path(post,path="/oauth/register",tag="Applications",request_body=RegistrationRequest,responses(
    (status=201,body=RegistrationResponse,description="Registered client and any initial secret"),
    (status=400,body=Problem,description="Invalid client metadata or callback"),
    (status=401,body=ApiErrorBody,description="A personal token is required"),
    (status=403,body=ApiErrorBody,description="Missing registration permission or ownership limit reached"),
    (status=404,body=ApiErrorBody,description="Application registration unavailable"),
    (status=429,body=ApiErrorBody,description="Registration limit reached")
),security(("bearer"=[])))]
pub(crate) async fn register_oauth_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    resolved: Option<Extension<Resolved>>,
    body: Result<Json<RegistrationRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    client::issuer(&state, &headers).await?;
    let caller = match resolved.and_then(|Extension(Resolved(caller))| caller) {
        Some(caller) => Some(caller),
        None => api::resolve_caller(&state, &headers).await?,
    };
    let Some(caller) = caller.filter(|c| c.user.principal.personal_registration().is_some()) else {
        let mut response = crate::api::unauthorized().into_response();
        response.headers_mut().insert(
            header::WWW_AUTHENTICATE,
            header::HeaderValue::from_static("Bearer"),
        );
        return Ok(client::private(response));
    };
    let (app, auth) = match body
        .map_err(|_| metadata_error())
        .and_then(|Json(input)| input.settings())
    {
        Ok(v) => v,
        Err(error) => return Ok(error.into_response()),
    };
    let (client_id, client_secret, client_id_issued_at, mut app) =
        match applications::register_personal(&state, &caller, app).await {
            Ok(v) => v,
            Err(error) => return Ok(client::private(registration_error(error))),
        };
    for grant in &mut app.grant_types {
        if grant == "device_code" {
            *grant = super::device::GRANT_TYPE.into();
        }
    }
    let response = RegistrationResponse {
        client_id,
        client_secret_expires_at: client_secret.as_ref().map(|_| 0),
        client_secret,
        client_id_issued_at,
        client_name: app.name,
        redirect_uris: app.redirect_uris,
        token_endpoint_auth_method: auth,
        grant_types: app.grant_types,
        response_types: vec!["code".into()],
        scope: app.scopes.join(" "),
        client_uri: app.homepage_url,
        policy_uri: app.privacy_url,
        tos_uri: app.terms_url,
        initiate_login_uri: app.initiate_login_uri,
        post_logout_redirect_uris: app.post_logout_uris,
        backchannel_logout_uri: app.backchannel_uri,
        backchannel_logout_session_required: app.backchannel_session,
        require_pushed_authorization_requests: app.require_par,
        id_token_signed_response_alg: app.id_token_alg,
    };
    Ok(client::private(
        (StatusCode::CREATED, Json(response)).into_response(),
    ))
}
