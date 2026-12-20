//! RP-initiated logout. A verified hint identifies one session of one client.
//! Neither a navigation nor a decision by another account can end that session.
use super::{
    authorize, backchannel,
    client::{self, Client, Fields, Problem},
    keys,
    requests::{self, Private, private},
};
use crate::{
    api::{
        ApiError, ApiErrorBody, applications, grants,
        pending::{self, Kind},
        reauth::{AuthedSession, Session},
        sessions,
    },
    crypt::secrets::Sealer,
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::{Path, RawForm, RawQuery, State, rejection::RawFormRejection},
    http::HeaderMap,
    response::Response,
};
use rchat_identity::jose;
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;
use utoipa::ToSchema;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
struct Hint {
    iss: String,
    aud: String,
    sub: String,
    sid: String,
}
#[derive(Serialize, Deserialize)]
struct Request {
    issuer: String,
    client: String,
    rev: i64,
    sid: Option<String>,
    redirect: Option<String>,
    state: Option<String>,
}

async fn begin(
    state: &AppState,
    headers: &HeaderMap,
    fields: Result<Fields, Problem>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(state, headers).await?;
    let invalid = || {
        Ok(authorize::local_error(
            "Check the sign-out request and the registered return address",
        ))
    };
    let Ok(fields) = fields else { return invalid() };
    let hint = if let Some(text) = fields.get("id_token_hint") {
        let snapshot = keys::current(state).await.map_err(ApiError::internal)?;
        // An expired ID token is a valid hint. Its signature, type and issuer still have to match.
        let Ok(verified) = jose::verify_compact(&snapshot.public, text, jose::TYP_JWT) else {
            return invalid();
        };
        let Ok(hint) = serde_json::from_slice::<Hint>(&verified.payload) else {
            return invalid();
        };
        if hint.iss != issuer
            || hint.sub.is_empty()
            || hint.sid.is_empty()
            || fields.get("client_id").is_some_and(|id| id != hint.aud)
        {
            return invalid();
        }
        Some(hint)
    } else {
        None
    };
    let Some(id) = hint
        .as_ref()
        .map(|h| h.aud.as_str())
        .or_else(|| fields.get("client_id"))
    else {
        return invalid();
    };
    let Some(client) = Client::find(&mut *state.db.acquire().await?, id).await? else {
        return invalid();
    };
    let redirect = fields.get("post_logout_redirect_uri");
    if redirect.is_some_and(|uri| !client.settings.post_logout_uris.iter().any(|u| u == uri)) {
        return invalid();
    }
    let data = Request {
        issuer: issuer.clone(),
        client: client.id.clone(),
        rev: client.rev,
        sid: hint.map(|h| h.sid),
        redirect: redirect.map(str::to_owned),
        state: fields.get("state").map(str::to_owned),
    };
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    let handle = authorize::put(
        &mut tx,
        &sealer,
        Kind::Logout,
        0,
        &client.id,
        &data,
        state.clock.unix(),
    )
    .await?;
    tx.commit().await?;
    Ok(authorize::see_other(format!("{issuer}/logout/{handle}/")))
}

/// Request sign-out from an application
///
/// A signed ID token hint or client_id names the application. A supplied
/// post_logout_redirect_uri has to match a registered address exactly.
/// The person confirms the request on this site before any session ends.
#[utoipa::path(get,path="/oauth/logout",tag="Applications",params(
    ("id_token_hint"=Option<String>,Query,description="ID token issued by this site"),
    ("client_id"=Option<String>,Query,description="Client identifier when no ID token was provided"),
    ("post_logout_redirect_uri"=Option<String>,Query,description="Registered return address"),
    ("state"=Option<String>,Query,description="Opaque value for the return address")
),responses(
    (status=303,description="Continue to sign-out confirmation"),
    (status=400,description="The sign-out request is invalid"),
    (status=404,description="Sign-in is unavailable"),
    (status=429,description="Too many requests")
),security(()))]
pub(crate) async fn request_logout(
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

/// Request sign-out with a form
///
/// The same client, ID token hint, return address and state as the query version.
#[utoipa::path(post,path="/oauth/logout",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=303,description="Continue to sign-out confirmation"),
    (status=400,description="The sign-out request is invalid"),
    (status=404,description="Sign-in is unavailable"),
    (status=429,description="Too many requests")
),security(()))]
pub(crate) async fn request_logout_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    begin(&state, &headers, authorize::form(input)).await
}

impl Request {
    async fn check(&self, conn: &mut AnyConnection, issuer: &str) -> Result<Client, ApiError> {
        let app = Client::find(conn, &self.client)
            .await?
            .ok_or_else(pending::expired)?;
        if issuer != self.issuer
            || app.rev != self.rev
            || self
                .redirect
                .as_ref()
                .is_some_and(|uri| !app.settings.post_logout_uris.contains(uri))
        {
            return Err(pending::expired());
        }
        Ok(app)
    }
    async fn matches(
        &self,
        conn: &mut AnyConnection,
        session: &Session,
    ) -> Result<Vec<(i64, String)>, ApiError> {
        let current = requests::authentication(conn, session).await?;
        Ok(sqlx::query_as(
            "SELECT g.id,s.sid FROM grant_sessions s JOIN grants g ON s.grant_id=g.id
            WHERE s.token_id=$1 AND g.uid=$2 AND g.app_id=$3 AND s.ended_at IS NULL
            AND g.revoked_at IS NULL AND (s.sid=$4 OR CAST($4 AS TEXT) IS NULL)",
        )
        .bind(current.session_id)
        .bind(session.user.uid)
        .bind(&self.client)
        .bind(&self.sid)
        .fetch_all(conn)
        .await?)
    }
    fn destination(self) -> Option<String> {
        let mut uri = self.redirect?;
        if let Some(state) = self.state {
            let text = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("state", &state)
                .finish();
            uri.push(if uri.contains('?') { '&' } else { '?' });
            uri.push_str(&text);
        }
        Some(uri)
    }
}

/// Application and account match for sign-out confirmation.
#[derive(Serialize, ToSchema)]
pub struct LogoutReview {
    /// Registered name of the requesting application.
    name: String,
    /// Whether the request refers to a specific sign-in.
    hinted: bool,
    /// Whether this browser session owns the requested sign-in.
    matches: bool,
}

/// Review a sign-out request
///
/// A bearer token checks only the current browser session. No account
/// identifiers, session identifiers or return parameters are disclosed.
#[utoipa::path(get,path="/api/v1/oauth/logout/{handle}",tag="Applications",params(
    ("handle"=String,Path,description="One-use sign-out request handle")
),responses(
    (status=200,body=LogoutReview,description="Sign-out confirmation"),
    (status=400,body=ApiErrorBody,description="The request expired or changed"),
    (status=404,body=ApiErrorBody,description="Sign-in is unavailable")
),security((),("bearer"=[])))]
pub(crate) async fn review_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(handle): Path<String>,
    auth: Result<AuthedSession, ApiError>,
) -> Result<Private<LogoutReview>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let mut conn = state.db.acquire().await?;
    let raw = pending::inspect_request(
        &mut conn,
        &state.crypt,
        &handle,
        Kind::Logout,
        state.clock.unix(),
    )
    .await?;
    let request: Request = serde_json::from_str(&raw).map_err(ApiError::internal)?;
    let app = request.check(&mut conn, &issuer).await?;
    let matches = match auth {
        Ok(AuthedSession(session)) => !request.matches(&mut conn, &session).await?.is_empty(),
        Err(_) => false,
    };
    Ok(private(LogoutReview {
        name: app.settings.name,
        hinted: request.sid.is_some(),
        matches,
    }))
}

/// Confirmation of how much to sign out.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmLogout {
    /// Also end this account's current session on this site.
    also_site: bool,
}

/// Where to finish a confirmed sign-out.
#[derive(Serialize, ToSchema)]
pub struct LogoutResult {
    /// Registered return address including the original state, if requested.
    redirect_to: Option<String>,
}

/// Confirm sign-out from an application
///
/// Ends the selected sign-in and its token families. With also_site, the
/// browser's current session ends as well. Other accounts stay signed in.
#[utoipa::path(post,path="/api/v1/oauth/logout/{handle}/decision",tag="Applications",request_body=ConfirmLogout,params(
    ("handle"=String,Path,description="One-use sign-out request handle")
),responses(
    (status=200,body=LogoutResult,description="Sign-out complete"),
    (status=400,body=ApiErrorBody,description="Expired request or another session"),
    (status=401,body=ApiErrorBody,description="A sign-in is required"),
    (status=404,body=ApiErrorBody,description="Sign-in is unavailable")
),security(("bearer"=[])))]
pub(crate) async fn confirm_logout(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(handle): Path<String>,
    AuthedSession(session): AuthedSession,
    Json(body): Json<ConfirmLogout>,
) -> Result<Private<LogoutResult>, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let now = state.clock.unix();
    let mut tx = db::begin_write(&state.db).await?;
    let taken = pending::take(&mut tx, &state.crypt, Kind::Logout, 0, &handle, now).await?;
    let request: Request = serde_json::from_str(&taken.data).map_err(ApiError::internal)?;
    applications::lock(&mut tx, &request.client).await?;
    request.check(&mut tx, &issuer).await?;
    let sessions = request.matches(&mut tx, &session).await?;
    if request.sid.is_some() && sessions.is_empty() {
        return Err(pending::expired());
    }
    for (grant, sid) in sessions {
        sqlx::query("UPDATE grant_sessions SET ended_at=$1 WHERE sid=$2 AND ended_at IS NULL")
            .bind(now)
            .bind(&sid)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE grant_tokens SET revoked_at=$1,successor=NULL WHERE sid=$2 AND revoked_at IS NULL")
            .bind(now).bind(&sid).execute(&mut *tx).await?;
        backchannel::end(&mut tx, grant, Some(&sid), false, now).await?;
    }
    if body.also_site {
        sqlx::query("DELETE FROM tokens WHERE token=$1 AND username=$2")
            .bind(db::secret_key(&session.token))
            .bind(&session.user.username)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    sessions::revoked(&state, &session.user.username);
    grants::changed(&state, &session.user.username);
    if body.also_site {
        crate::e2ee::sessions::ended(&state).await
    }
    Ok(private(LogoutResult {
        redirect_to: request.destination(),
    }))
}
