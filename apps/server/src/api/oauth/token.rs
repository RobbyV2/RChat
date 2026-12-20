//! Exchange a one-use authorization code or rotate an application refresh
//! token. The issuer and client are checked before opening a pending record.
pub(super) mod exchange;
mod refresh;
#[cfg(test)]
pub(in crate::api) mod tests;

use super::{
    authorize,
    client::{self, Client, Fields, Problem},
    id_token::{self, Proof},
    keys::{self, Snapshot},
};
use crate::{
    api::{ApiError, instance::Peer},
    db,
    state::AppState,
};
use axum::{
    Json,
    extract::{RawForm, State, rejection::RawFormRejection},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use rchat_identity::{
    codes::{self, SecretKind},
    jose::{self, Alg},
};
use serde::{Deserialize, Serialize};
use sqlx::AnyConnection;
use utoipa::ToSchema;

const ACCESS: i64 = 3600;
const IDLE: i64 = 30 * 86400;
const LIFETIME: i64 = 365 * 86400;
const GRACE: i64 = 30;

pub(super) fn invalid_grant() -> Problem {
    Problem::new("invalid_grant", "The credential is invalid or expired")
}

/// An incoming webhook issued once alongside an access token.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct IssuedWebhook {
    /// Identifier of the new webhook.
    id: i64,
    /// The secret address for posting to the selected channel.
    url: String,
    /// Chosen server key.
    server: String,
    /// Chosen text channel.
    channel: i64,
}

/// The issued bearer token, lifetime in seconds, and actual permissions.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct TokenResponse {
    /// A bearer credential issued to this application.
    pub(super) access_token: String,
    /// Always Bearer.
    pub(super) token_type: String,
    /// Access lifetime in seconds. Absent for a first-party session with no fixed expiry.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) expires_in: Option<i64>,
    /// The permissions granted, separated by spaces.
    pub(super) scope: String,
    /// Rotating refresh credential when this flow is enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) refresh_token: Option<String>,
    /// Signed OpenID Connect identity when openid was granted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) id_token: Option<String>,
    /// Present only on the first exchange for an approved incoming webhook.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) webhook: Option<IssuedWebhook>,
}

struct Family<'a> {
    proof: Proof<'a>,
    id: &'a str,
    started: i64,
}

impl Family<'_> {
    fn has(&self, name: &str) -> bool {
        self.proof.scopes.iter().any(|s| s == name)
    }

    async fn issue(
        &self,
        conn: &mut AnyConnection,
        keys: &Snapshot,
        client: &Client,
        now: i64,
    ) -> Result<(TokenResponse, String, String), Problem> {
        let access_token = codes::new_secret(SecretKind::Access);
        let refresh_token = client
            .grants("refresh_token")
            .then(|| codes::new_secret(SecretKind::Refresh));
        let (claims, avatar) = id_token::claims(conn, keys, &self.proof, now).await?;
        let id_token = if self.has("openid") {
            let alg = Alg::parse(&client.settings.id_token_alg).ok_or_else(Problem::server)?;
            let signer = keys.signing(alg).ok_or_else(Problem::server)?;
            Some(
                jose::id_token(signer, &claims, Some(&access_token))
                    .map_err(|_| Problem::server())?,
            )
        } else {
            None
        };
        let response = TokenResponse {
            access_token,
            token_type: "Bearer".into(),
            scope: self.proof.scopes.join(" "),
            expires_in: Some(ACCESS),
            refresh_token,
            id_token,
            webhook: None,
        };
        Ok((response, avatar, claims.sub))
    }

    async fn save(
        &self,
        conn: &mut AnyConnection,
        tokens: &TokenResponse,
        now: i64,
    ) -> Result<(), Problem> {
        let access = Some(tokens.access_token.as_str());
        for (kind, token, expires) in [
            ("access", access, now + ACCESS),
            (
                "refresh",
                tokens.refresh_token.as_deref(),
                (now + IDLE).min(self.started + LIFETIME),
            ),
        ] {
            let Some(token) = token else { continue };
            sqlx::query("INSERT INTO grant_tokens(key,grant_id,kind,family,sid,scopes,offline,auth_time,amr,family_started_at,created_at,expires_at)
                VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)")
                .bind(db::secret_key(token)).bind(self.proof.grant_id).bind(kind).bind(self.id).bind(self.proof.sid)
                .bind(&tokens.scope).bind(i64::from(self.has("offline_access"))).bind(self.proof.auth_time).bind(self.proof.amr.join(","))
                .bind(self.started).bind(now).bind(expires).execute(&mut *conn).await?;
        }
        Ok(())
    }
}

pub(super) async fn validate_session(
    conn: &mut AnyConnection,
    state: &AppState,
    grant_id: i64,
    session: &str,
    now: i64,
) -> Result<bool, Problem> {
    let (born, used) = state.limits.session_cutoffs(now);
    sqlx::query_scalar::<_, Option<String>>(
        "SELECT t.sso_two_factor FROM grants g JOIN users u ON u.uid=g.uid
        JOIN tokens t ON t.username=u.username WHERE g.id=$1 AND COALESCE(t.session_id,t.token)=$2
        AND t.created_at>=$3 AND (t.created_at>=$4 OR t.last_used_at>=$4)",
    )
    .bind(grant_id)
    .bind(session)
    .bind(born)
    .bind(used)
    .fetch_optional(conn)
    .await?
    .map(|mode| mode.as_deref() == Some("provider"))
    .ok_or_else(invalid_grant)
}

pub(super) async fn check_client(conn: &mut AnyConnection, client: &Client) -> Result<(), Problem> {
    crate::api::applications::lock(conn, &client.id)
        .await
        .map_err(|_| invalid_grant())?;
    let current = Client::find(conn, &client.id)
        .await?
        .ok_or_else(invalid_grant)?;
    if current.paused || current.rev != client.rev {
        return Err(invalid_grant());
    }
    Ok(())
}

/// Exchange an authorization code, device code or refresh token
///
/// Poll a device request with its device_code and grant type
/// urn:ietf:params:oauth:grant-type:device_code, respecting its interval.
/// Use a URL-encoded form. The authorization_code flow requires the original
/// redirect_uri and PKCE code_verifier. The refresh_token flow rotates the
/// credential and may narrow scope. Confidential clients use HTTP Basic or
/// client_secret in the body, public clients send client_id alone.
#[utoipa::path(post,path="/oauth/token",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=200,body=TokenResponse,description="Issued bearer credential and granted scopes"),
    (status=400,body=Problem,description="Invalid grant, scope or flow"),
    (status=401,body=Problem,description="Client authentication failed"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,body=Problem,description="Request budget exhausted")
),security(()))]
pub(crate) async fn oauth_token(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let result = async {
        let fields = authorize::form(input)?;
        if fields.value("grant_type") == super::device::GRANT_TYPE {
            return super::device::poll(&state, peer, &headers, &issuer, &fields).await;
        }
        let client = client::authenticate(&state, peer, &headers, &fields).await?;
        if client.paused {
            return Err(invalid_grant());
        }
        match fields.value("grant_type") {
            "authorization_code" if client.grants("authorization_code") => {
                exchange::redeem(&state, &client, &issuer, &fields).await
            }
            "refresh_token" if client.grants("refresh_token") => {
                refresh::rotate(&state, &client, &issuer, &fields).await
            }
            "authorization_code" | "refresh_token" => Err(Problem::new(
                "unauthorized_client",
                "This application cannot use that flow",
            )),
            _ => Err(Problem::new(
                "unsupported_grant_type",
                "Use an authorization code, device code or refresh token",
            )),
        }
    }
    .await;
    Ok(client::private(result.map(Json).into_response()))
}
