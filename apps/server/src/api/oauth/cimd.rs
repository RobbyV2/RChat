//! A remote document can describe a client. Only a local account can adopt one.
use super::{
    client::{Fields, Problem},
    requests::{Private, private},
};
use crate::api::SettingsExt as _;
use crate::{
    api::{
        ApiError, ApiErrorBody, Settings,
        applications::{self, RegisteredApplication, settings::ApplicationSettings},
        reauth::AuthedSession,
    },
    db, net_guard,
    outbound::Value as Header,
    state::AppState,
};
use axum::{Json, extract::State};
use rchat_identity::{
    cimd,
    jose::{JwkSet, verify_with},
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use std::time::Duration;
use url::Url;
use utoipa::ToSchema;

#[cfg(test)]
mod tests;

const ASSERTION_TYPE: &str = "urn:ietf:params:oauth:client-assertion-type:jwt-bearer";

/// HTTPS URL a service publishes as its client identifier.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct MetadataRequest {
    /// Exact client identifier including the document path.
    url: String,
}

/// Adopt the same description that the account just reviewed.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AdoptMetadata {
    /// Exact client identifier.
    url: String,
    /// Fetch time returned with the preview.
    fetched_at: i64,
}

/// Locally validated description ready for review. It confers no sign-in rights.
#[derive(Serialize, ToSchema)]
pub struct MetadataPreview {
    /// URL checked against the document's client identifier.
    url: String,
    /// Server time of the fetch in Unix seconds.
    fetched_at: i64,
    /// Proposed application name, permissions and sign-in details.
    settings: ApplicationSettings,
}

#[derive(Deserialize)]
struct Document {
    client_id: String,
    client_name: String,
    description: Option<String>,
    redirect_uris: Vec<String>,
    jwks_uri: Option<String>,
    jwks: Option<JwkSet>,
    logo_uri: Option<String>,
    token_endpoint_auth_method: String,
    scope: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    client_uri: Option<String>,
    policy_uri: Option<String>,
    tos_uri: Option<String>,
    #[serde(default)]
    post_logout_redirect_uris: Vec<String>,
    backchannel_logout_uri: Option<String>,
    #[serde(default)]
    backchannel_logout_session_required: bool,
    initiate_login_uri: Option<String>,
    #[serde(default)]
    require_pushed_authorization_requests: bool,
    id_token_signed_response_alg: Option<String>,
}

fn reject() -> ApiError {
    ApiError::invalid(
        "Check the HTTPS address and the service's application description",
        "url",
    )
}

// Bound DNS, connection and the streamed body together. The pinned client never follows redirects.
async fn fetch(raw: &str, policy: cimd::FetchPolicy) -> Result<Vec<u8>, ApiError> {
    let timeout = Duration::from_millis(policy.timeout_ms);
    tokio::time::timeout(timeout, async {
        let url = Url::parse(raw).map_err(|_| reject())?;
        if !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
            || url.scheme() != "https"
        {
            return Err(reject());
        }
        let checked = net_guard::check(&url, &net_guard::Policy::issuers())
            .await
            .map_err(|_| reject())?;
        let mut response = checked
            .client(timeout, timeout)
            .map_err(|_| reject())?
            .get(url)
            .header("user-agent", Header::Fixed("RChat"))
            .header(
                "accept",
                Header::Fixed(if policy == cimd::LOGO {
                    "image/png"
                } else {
                    "application/json"
                }),
            )
            .send()
            .await
            .map_err(|_| reject())?;
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|n| n > policy.max_bytes as u64)
        {
            return Err(reject());
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|_| reject())? {
            if chunk.len() > policy.max_bytes - bytes.len() {
                return Err(reject());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })
    .await
    .map_err(|_| reject())?
}

impl Document {
    fn settings(&self, raw: &str) -> Result<ApplicationSettings, ApiError> {
        if self.client_id != raw
            || self.redirect_uris.is_empty()
            || self
                .response_types
                .as_ref()
                .is_some_and(|types| types.as_slice() != ["code"])
            || (self.jwks.is_some() && self.jwks_uri.is_some())
        {
            return Err(reject());
        }
        let client_type = match self.token_endpoint_auth_method.as_str() {
            "none" => "public",
            "private_key_jwt" if self.jwks.is_some() || self.jwks_uri.is_some() => "confidential",
            _ => return Err(reject()),
        };
        let mut settings = ApplicationSettings {
            name: self.client_name.clone(),
            description: self.description.clone(),
            icon_color: None,
            homepage_url: self.client_uri.clone(),
            privacy_url: self.policy_uri.clone(),
            terms_url: self.tos_uri.clone(),
            initiate_login_uri: self.initiate_login_uri.clone(),
            client_type: client_type.into(),
            redirect_uris: self.redirect_uris.clone(),
            post_logout_uris: self.post_logout_redirect_uris.clone(),
            backchannel_uri: self.backchannel_logout_uri.clone(),
            backchannel_session: self.backchannel_logout_session_required,
            scopes: self
                .scope
                .as_deref()
                .unwrap_or("openid profile")
                .split_ascii_whitespace()
                .map(str::to_owned)
                .collect(),
            optional_scopes: vec![],
            grant_types: self
                .grant_types
                .clone()
                .unwrap_or_else(|| vec!["authorization_code".into()]),
            require_par: self.require_pushed_authorization_requests,
            id_token_alg: self
                .id_token_signed_response_alg
                .clone()
                .unwrap_or_else(|| "RS256".into()),
        };
        settings.validate()?;
        Ok(settings)
    }
}

async fn cache(
    state: &AppState,
    preview: &MetadataPreview,
    keys: Option<&JwkSet>,
    logo: Option<Vec<u8>>,
) -> Result<(), ApiError> {
    let mut tx = db::begin_write(&state.db).await?;
    // The setting row serializes concurrent cache inserts across server copies.
    let enabled = sqlx::query(
        "UPDATE settings SET value=value WHERE key='application_metadata_documents' AND value='1'",
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if enabled != 1 {
        return Err(reject());
    }
    sqlx::query("DELETE FROM cimd_documents WHERE adopted_by IS NULL AND fetched_at<=$1")
        .bind(preview.fetched_at - cimd::CACHE_SECS)
        .execute(&mut *tx)
        .await?;
    let total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM cimd_documents WHERE adopted_by IS NULL")
            .fetch_one(&mut *tx)
            .await?;
    let remove = total + 1 - cimd::CACHE_MAX as i64;
    if remove > 0 {
        sqlx::query("DELETE FROM cimd_documents WHERE adopted_by IS NULL AND url IN
            (SELECT url FROM cimd_documents WHERE adopted_by IS NULL ORDER BY fetched_at,url LIMIT $1)")
            .bind(remove).execute(&mut *tx).await?;
    }
    let saved = sqlx::query(
        "INSERT INTO cimd_documents(url,fetched_at,settings,keys_json,logo)
            VALUES($1,$2,$3,$4,$5) ON CONFLICT(url) DO NOTHING",
    )
    .bind(&preview.url)
    .bind(preview.fetched_at)
    .bind(serde_json::to_string(&preview.settings).map_err(ApiError::internal)?)
    .bind(
        keys.map(serde_json::to_string)
            .transpose()
            .map_err(ApiError::internal)?,
    )
    .bind(logo)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if saved != 1 {
        return Err(reject());
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn lookup(state: &AppState, raw: &str) -> Result<MetadataPreview, ApiError> {
    if !cimd::client_id_url_ok(raw)
        || !Settings::cached(&state.db)
            .await
            .application_metadata_documents
    {
        return Err(reject());
    }
    let now = state.clock.unix();
    if let Some(row)=sqlx::query("SELECT settings,fetched_at,adopted_by FROM cimd_documents WHERE url=$1 AND (fetched_at>$2 OR adopted_by IS NOT NULL)")
        .bind(raw).bind(now-cimd::CACHE_SECS).fetch_optional(&state.db).await? {
        if row.try_get::<Option<i64>,_>("adopted_by")?.is_some(){return Err(reject());}
        return Ok(MetadataPreview{url:raw.into(),fetched_at:row.try_get("fetched_at")?,
            settings:serde_json::from_str(&row.try_get::<String,_>("settings")?).map_err(ApiError::internal)?});
    }
    let doc: Document =
        serde_json::from_slice(&fetch(raw, cimd::DOCUMENT).await?).map_err(|_| reject())?;
    let settings = doc.settings(raw)?;
    let keys = match doc.jwks_uri {
        Some(uri) => Some(
            serde_json::from_slice::<JwkSet>(&fetch(&uri, cimd::JWKS).await?)
                .map_err(|_| reject())?,
        ),
        None => doc.jwks,
    };
    if let Some(keys) = &keys
        && (keys.keys.len() > 32
            || !keys
                .keys
                .iter()
                .any(|k| k.signing_alg().is_some() && k.thumbprint().is_some()))
    {
        return Err(reject());
    }
    let logo = if let Some(uri) = doc.logo_uri {
        let bytes = fetch(&uri, cimd::LOGO).await?;
        applications::icons::check(&bytes)?;
        Some(bytes)
    } else {
        None
    };
    let preview = MetadataPreview {
        url: raw.into(),
        fetched_at: now,
        settings,
    };
    cache(state, &preview, keys.as_ref(), logo).await?;
    Ok(preview)
}

/// Review a service's application description
///
/// This saves a public description for at most 24 hours. The service cannot sign anyone in yet.
#[utoipa::path(post,path="/api/v1/applications/metadata",tag="Applications",request_body=MetadataRequest,responses(
    (status=200,body=MetadataPreview,description="Description ready to review"),
    (status=400,body=ApiErrorBody,description="Invalid document or address"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Registration unavailable")
),security(("bearer"=[])))]
pub(crate) async fn preview_metadata(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<MetadataRequest>,
) -> Result<Private<MetadataPreview>, ApiError> {
    applications::can_register(&state, &session.user).await?;
    Ok(private(lookup(&state, &req.url).await?))
}

/// Adopt a service's application description
///
/// The signed-in account becomes the first owner. The server issues no shared secret.
#[utoipa::path(post,path="/api/v1/applications/metadata/adopt",tag="Applications",request_body=AdoptMetadata,responses(
    (status=200,body=RegisteredApplication,description="The application and its first owner"),
    (status=400,body=ApiErrorBody,description="Invalid description or address"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Registration unavailable"),
    (status=409,body=ApiErrorBody,description="The description changed or someone already adopted it")
),security(("bearer"=[])))]
pub(crate) async fn adopt_metadata(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(req): Json<AdoptMetadata>,
) -> Result<Private<RegisteredApplication>, ApiError> {
    applications::can_register(&state, &session.user).await?;
    let preview = lookup(&state, &req.url).await?;
    if req.fetched_at != preview.fetched_at {
        return Err(reject());
    }
    applications::register(
        state,
        session,
        preview.settings,
        Some((&req.url, req.fetched_at)),
    )
    .await
}

#[derive(Deserialize)]
struct Assertion {
    iss: String,
    sub: String,
    aud: String,
    exp: i64,
    iat: i64,
    jti: String,
    nbf: Option<i64>,
}

pub(super) async fn assertion(
    state: &AppState,
    conn: &mut AnyConnection,
    id: &str,
    fields: &Fields,
) -> Result<bool, Problem> {
    if fields.value("client_assertion_type") != ASSERTION_TYPE {
        return Ok(false);
    }
    let token = fields.value("client_assertion");
    let Some(keys):Option<String>=sqlx::query_scalar("SELECT keys_json FROM cimd_documents WHERE url=$1 AND adopted_by IS NOT NULL AND keys_json IS NOT NULL")
        .bind(id).fetch_optional(&mut *conn).await? else{return Ok(false);};
    let set: JwkSet = serde_json::from_str(&keys).map_err(|_| Problem::server())?;
    let Some(proof) = set.keys.iter().find_map(|key| {
        let proof = verify_with(key, token).ok()?;
        if proof
            .kid
            .as_ref()
            .is_some_and(|kid| set.find(kid) != Some(key))
            || proof
                .typ
                .as_ref()
                .is_some_and(|t| !t.eq_ignore_ascii_case("JWT"))
        {
            return None;
        }
        Some(proof)
    }) else {
        return Ok(false);
    };
    let Ok(claims) = serde_json::from_slice::<Assertion>(&proof.payload) else {
        return Ok(false);
    };
    let issuer = state
        .instance
        .public_url
        .as_ref()
        .ok_or_else(Problem::server)?
        .origin()
        .ascii_serialization();
    let now = state.clock.unix();
    if claims.iss != id
        || claims.sub != id
        || claims.aud != format!("{issuer}/oauth/token")
        || claims.exp <= now
        || claims.exp > now + 300
        || claims.iat > now + 60
        || claims.iat < now - 300
        || claims.iat >= claims.exp
        || claims.nbf.is_some_and(|t| t > now)
        || claims.jti.is_empty()
        || claims.jti.len() > 256
    {
        return Ok(false);
    }
    let changed = sqlx::query(
        "INSERT INTO client_jtis(app_id,jti,expires_at) VALUES($1,$2,$3) ON CONFLICT DO NOTHING",
    )
    .bind(id)
    .bind(claims.jti)
    .bind(claims.exp)
    .execute(conn)
    .await?
    .rows_affected();
    Ok(changed == 1)
}
