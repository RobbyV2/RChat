//! Authorization code and pushed authorization requests. No redirect leaves
//! this server until the redirect URI has been verified for this client.
pub(crate) mod params;
#[cfg(test)]
pub(in crate::api) mod tests;

use super::client::{self, Client, Fields, Problem, private};
use crate::api::SettingsExt as _;
use crate::{
    api::{
        ApiError,
        instance::Peer,
        pending::{self, Kind},
    },
    crypt::secrets::Sealer,
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::{RawForm, RawQuery, State, rejection::RawFormRejection},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use params::Authorization;
use serde::Serialize;
use sqlx::AnyConnection;
use utoipa::ToSchema;
use zeroize::Zeroizing;

const PAR_PREFIX: &str = "urn:ietf:params:oauth:request_uri:";

pub(super) async fn encrypted_allowed(state: &AppState) -> bool {
    let settings = crate::api::Settings::cached(&state.db).await;
    settings.e2ee && settings.application_encrypted_access
}

pub(super) async fn put<T: Serialize>(
    conn: &mut AnyConnection,
    sealer: &Sealer,
    kind: Kind,
    uid: i64,
    app: &str,
    value: &T,
    now: i64,
) -> Result<String, ApiError> {
    let data = Zeroizing::new(serde_json::to_string(value).map_err(ApiError::internal)?);
    let made = pending::put(conn, sealer, kind, uid, &data, now, 0).await?;
    sqlx::query("UPDATE auth_pending SET app_id=$1 WHERE id=$2")
        .bind(app)
        .bind(db::secret_key(&made.handle))
        .execute(conn)
        .await?;
    Ok(made.handle)
}

pub(super) fn local_error(message: &'static str) -> Response {
    let page = Html(format!(
        "<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Sign-in unavailable</title><main><h1>Sign-in unavailable</h1><p>{message}.</p><p>Return to the application and try again.</p></main>"
    ));
    private(
        (
            StatusCode::BAD_REQUEST,
            [(
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; frame-ancestors 'none'",
            )],
            page,
        )
            .into_response(),
    )
}

pub(super) fn see_other(location: String) -> Response {
    let Ok(value) = header::HeaderValue::from_str(&location) else {
        return local_error("This application sent an invalid return address");
    };
    private((StatusCode::SEE_OTHER, [(header::LOCATION, value)]).into_response())
}

pub(super) fn form(input: Result<RawForm, RawFormRejection>) -> Result<Fields, Problem> {
    let RawForm(bytes) = input.map_err(|_| Problem::invalid("Use a URL-encoded form"))?;
    Fields::parse(&bytes)
}

/// Begin an authorization code request
///
/// Send the registered client and redirect URI, response_type=code, scope
/// including openid and an S256 PKCE challenge. A pushed request instead
/// supplies client_id and request_uri. The browser continues on the site.
#[utoipa::path(get,path="/oauth/authorize",tag="Applications",params(
    ("client_id"=String,Query,description="Registered application identifier"),
    ("request_uri"=Option<String>,Query,description="Single-use pushed request handle"),
    ("redirect_uri"=Option<String>,Query,description="Exact registered return address"),
    ("response_type"=Option<String>,Query,description="Only code is supported"),
    ("scope"=Option<String>,Query,description="Space-separated permissions including openid"),
    ("code_challenge"=Option<String>,Query,description="Base64url SHA-256 hash of the PKCE verifier"),
    ("code_challenge_method"=Option<String>,Query,description="Only S256 is supported"),
    ("state"=Option<String>,Query,description="Opaque state echoed on the return address"),
    ("nonce"=Option<String>,Query,description="Value to bind to an ID token")
),responses(
    (status=303,description="Continue to consent or a registered return address"),
    (status=400,description="Unknown application, invalid redirect or malformed request"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,description="Too many attempts")
),security(()))]
pub(crate) async fn authorize(
    State(state): State<AppState>,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
) -> Result<Response, ApiError> {
    begin(
        &state,
        &headers,
        Fields::parse(query.as_deref().unwrap_or_default().as_bytes()),
    )
    .await
}

/// Begin authorization with a form
///
/// The same fields as the authorization query, sent in an application/x-www-form-urlencoded body.
#[utoipa::path(post,path="/oauth/authorize",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=303,description="Continue to consent or a registered return address"),
    (status=400,description="Unknown application, invalid redirect or malformed request"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,description="Too many attempts")
),security(()))]
pub(crate) async fn authorize_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    begin(&state, &headers, form(input)).await
}

async fn begin(
    state: &AppState,
    headers: &HeaderMap,
    input: Result<Fields, Problem>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(state, headers).await?;
    let fields = match input {
        Ok(fields) => fields,
        Err(e) => return Ok(local_error(e.error_description)),
    };
    let id = fields.value("client_id");
    let client = Client::find(&mut *state.db.acquire().await?, id).await?;
    let Some(client) = client else {
        if rchat_identity::cimd::client_id_url_ok(id)
            && crate::api::Settings::cached(&state.db)
                .await
                .application_metadata_documents
        {
            // A first contact may populate the cache. Only a signed-in local account can adopt.
            let _ = super::cimd::lookup(state, id).await;
            return Ok(local_error("This service isn't set up on this site yet."));
        }
        return Ok(local_error("This application is not known here"));
    };
    let now = state.clock.unix();
    let encrypted_allowed = encrypted_allowed(state).await;
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    let checked = if let Some(uri) = fields.get("request_uri") {
        let invalid = || local_error("The pushed request is invalid or has expired");
        let Some(handle) = uri.strip_prefix(PAR_PREFIX) else {
            return Ok(invalid());
        };
        if !fields.only(&["client_id", "request_uri"]) {
            return Ok(invalid());
        }
        let taken = match pending::take(&mut tx, &state.crypt, Kind::Par, 0, handle, now).await {
            Ok(taken) => taken,
            Err(e) if e.status().is_client_error() => return Ok(invalid()),
            Err(e) => return Err(e),
        };
        let checked: Authorization =
            serde_json::from_str(&taken.data).map_err(ApiError::internal)?;
        if !checked.live(&client, &issuer, encrypted_allowed) {
            return Ok(invalid());
        }
        checked
    } else {
        let uri = fields.value("redirect_uri");
        if !params::verified_redirect(&client, uri) {
            return Ok(local_error(
                "This application sent a return address it did not register",
            ));
        }
        match Authorization::check(&client, &fields, issuer.clone(), false, encrypted_allowed) {
            Ok(checked) => checked,
            Err(e) => {
                return Ok(see_other(params::redirect(
                    uri,
                    &issuer,
                    fields.get("state"),
                    Err(e),
                )));
            }
        }
    };
    let handle = put(&mut tx, &sealer, Kind::Authorize, 0, id, &checked, now).await?;
    tx.commit().await?;
    Ok(see_other(format!("{issuer}/authorize/{handle}/")))
}

/// Handle for a validated request. Use it once with the same client identifier.
#[derive(Serialize, ToSchema)]
pub struct PushedRequest {
    /// The request_uri argument of the authorization endpoint.
    request_uri: String,
    /// Lifetime of this handle, in seconds.
    expires_in: i64,
}

/// Push an authorization request
///
/// Send the authorization fields directly, with client authentication when
/// confidential. Only the opaque single-use handle travels through the browser.
#[utoipa::path(post,path="/oauth/par",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=201,body=PushedRequest,description="Single-use request handle"),
    (status=400,body=Problem,description="Invalid authorization request"),
    (status=401,body=Problem,description="Client authentication failed"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,body=Problem,description="Request budget exhausted")
),security(()))]
pub(crate) async fn push_authorization(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let result = async {
        let fields = form(input)?;
        let client = client::authenticate(&state, peer, &headers, &fields).await?;
        if fields.get("request_uri").is_some() {
            return Err(Problem::invalid("Do not nest pushed requests"));
        }
        let encrypted_allowed = encrypted_allowed(&state).await;
        let checked = Authorization::check(&client, &fields, issuer, true, encrypted_allowed)?;
        let sealer = Sealer::of(&state.db).await.map_err(|_| Problem::server())?;
        let mut tx = db::begin_write(&state.db).await?;
        let handle = put(
            &mut tx,
            &sealer,
            Kind::Par,
            0,
            &client.id,
            &checked,
            state.clock.unix(),
        )
        .await?;
        tx.commit().await?;
        Ok(private(
            (
                StatusCode::CREATED,
                Json(PushedRequest {
                    request_uri: format!("{PAR_PREFIX}{handle}"),
                    expires_in: Kind::Par.life(),
                }),
            )
                .into_response(),
        ))
    }
    .await;
    Ok(result.into_response())
}
