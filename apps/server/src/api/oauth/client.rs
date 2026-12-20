//! Client identification, credentials and limits shared by the provider endpoints.
//! A valid credential always gets checked, even after repeated failed attempts.
use crate::api::SettingsExt as _;
use crate::{
    api::{
        ApiError, Settings, access::not_found, applications::settings::ApplicationSettings, budget,
    },
    db,
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use axum::{
    Json,
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rchat_identity::limits;
use serde::Serialize;
use sqlx::{AnyConnection, Row};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr},
    sync::LazyLock,
    time::Duration,
};
use url::form_urlencoded;
use utoipa::ToSchema;
use zeroize::{Zeroize, Zeroizing};

/// A pinned origin is the only issuer. A request Host or proxy header may not
/// change it, including while a single request passes between server copies.
pub(super) async fn issuer(state: &AppState, _headers: &HeaderMap) -> Result<String, ApiError> {
    let url = state.instance.public_url.as_ref().ok_or_else(not_found)?;
    if !Settings::cached(&state.db).await.oauth_provider {
        return Err(crate::api::policy::refused(
            &rchat_settings::items::FEATURE_OAUTH_PROVIDER,
            not_found(),
        ));
    }
    Ok(url.origin().ascii_serialization())
}

/// An OAuth failure. Descriptions are fixed text and never include request values.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[schema(as = OAuthProblem)]
pub struct Problem {
    /// Standard OAuth error code.
    pub(super) error: &'static str,
    /// A short explanation in plain ASCII.
    pub(super) error_description: &'static str,
    #[serde(skip)]
    status: u16,
    #[serde(skip)]
    retry: Option<u64>,
}

impl Problem {
    pub(super) fn new(error: &'static str, error_description: &'static str) -> Self {
        Self {
            error,
            error_description,
            status: 400,
            retry: None,
        }
    }
    pub(super) fn invalid(description: &'static str) -> Self {
        Self::new("invalid_request", description)
    }
    pub(super) fn client() -> Self {
        Self {
            status: 401,
            ..Self::new(
                "invalid_client",
                "Check the client identifier and credentials",
            )
        }
    }
    pub(super) fn server() -> Self {
        Self {
            status: 500,
            ..Self::new("server_error", "The server could not complete this request")
        }
    }
    pub(super) fn slow(wait: Duration, capacity: bool) -> Self {
        Self {
            status: 429,
            retry: Some(wait.as_secs_f64().ceil().max(1.) as u64),
            ..Self::new(
                "temporarily_unavailable",
                if capacity {
                    "This application is at capacity"
                } else {
                    "Too many requests"
                },
            )
        }
    }
}

pub(super) fn private(mut response: Response) -> Response {
    let h = response.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    h.insert(header::PRAGMA, header::HeaderValue::from_static("no-cache"));
    h.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    response
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let mut response = (
            StatusCode::from_u16(self.status).unwrap_or(StatusCode::BAD_REQUEST),
            Json(self),
        )
            .into_response();
        if self.status == 401 {
            response.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                header::HeaderValue::from_static("Basic realm=\"oauth\""),
            );
        }
        if let Some(wait) = self.retry {
            response
                .headers_mut()
                .insert(header::RETRY_AFTER, wait.into());
        }
        private(response)
    }
}

impl From<sqlx::Error> for Problem {
    fn from(_: sqlx::Error) -> Self {
        Self::server()
    }
}
impl From<ApiError> for Problem {
    fn from(err: ApiError) -> Self {
        if err.status().is_server_error() {
            Self::server()
        } else {
            Self::invalid("This request has expired")
        }
    }
}

/// Keep the distinction between absent and empty values. In particular, never
/// let a second client_id, redirect_uri or request_uri replace the first one.
#[derive(Default)]
pub(super) struct Fields(BTreeMap<String, String>);

impl Drop for Fields {
    fn drop(&mut self) {
        for value in self.0.values_mut() {
            value.zeroize();
        }
    }
}

impl Fields {
    pub fn parse(input: &[u8]) -> Result<Self, Problem> {
        if input.len() > 16 * 1024 {
            return Err(Problem::invalid("The request is too long"));
        }
        let mut fields = Self::default();
        for (key, value) in form_urlencoded::parse(input) {
            if fields.0.len() >= 64 || fields.0.contains_key(key.as_ref()) {
                return Err(Problem::invalid("Unexpected or repeated request parameter"));
            }
            fields.0.insert(key.into_owned(), value.into_owned());
        }
        Ok(fields)
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
    pub fn value(&self, key: &str) -> &str {
        self.get(key).unwrap_or("")
    }
    pub fn only(&self, keys: &[&str]) -> bool {
        self.0.keys().all(|k| keys.contains(&k.as_str()))
    }
}

pub(super) struct Client {
    pub id: String,
    pub settings: ApplicationSettings,
    pub paused: bool,
    pub rev: i64,
    pub identity_rev: i64,
    pub disabled: Vec<String>,
    pub may_ask_admin: bool,
    pub admin_scope: bool,
    pub metadata: bool,
    pub proxy: bool,
}

impl Client {
    pub async fn find(conn: &mut AnyConnection, id: &str) -> Result<Option<Self>, ApiError> {
        Ok(Self::for_consent(conn, id)
            .await?
            .filter(|client| !client.proxy))
    }

    /// Proxy applications can take part only in the issuer's internal consent flow.
    /// Public authorize, token and client authentication continue to use find.
    pub async fn for_consent(conn: &mut AnyConnection, id: &str) -> Result<Option<Self>, ApiError> {
        let Some(row) = sqlx::query(
            "SELECT a.*, COALESCE((SELECT value FROM settings WHERE key='application_admin_scope'),'0') AS admin_scope
             FROM applications a WHERE a.id=$1 AND a.deleted_at IS NULL
              AND (a.source<>'cimd' OR EXISTS (SELECT 1 FROM settings WHERE key='application_metadata_documents' AND value='1'))",
        )
        .bind(id)
        .fetch_optional(conn)
        .await?
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            id: id.to_owned(),
            settings: ApplicationSettings::from_row(&row)?,
            metadata: row.try_get::<String, _>("source")? == "cimd",
            proxy: row.try_get::<String, _>("kind")? == "proxy",
            paused: row.try_get::<Option<i64>, _>("paused_at")?.is_some(),
            rev: row.try_get("rev")?,
            identity_rev: row.try_get("identity_rev")?,
            may_ask_admin: row.try_get::<i64, _>("may_ask_admin")? != 0,
            admin_scope: row.try_get::<String, _>("admin_scope")? == "1",
            disabled: serde_json::from_str(&row.try_get::<String, _>("scopes_off")?)
                .map_err(ApiError::internal)?,
        }))
    }
    pub fn allows(&self, scope: &str) -> bool {
        (scope != "admin" || (self.may_ask_admin && self.admin_scope))
            && self.settings.scopes.iter().any(|s| s == scope)
            && !self.disabled.iter().any(|s| s == scope)
    }
    pub fn grants(&self, grant: &str) -> bool {
        self.settings.grant_types.iter().any(|g| g == grant)
    }
}

static FAILED: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-failed", 100_000));
static GROUP: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-group", 100_000));
static TOTAL: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-client", 100_000));
fn window(limit: u32, seconds: u64) -> Policy {
    Policy::Window {
        limit,
        window: Duration::from_secs(seconds),
    }
}

fn basic(headers: &HeaderMap) -> Result<Option<(String, Zeroizing<String>)>, Problem> {
    let mut auth = headers.get_all(header::AUTHORIZATION).iter();
    let Some(header) = auth.next() else {
        return Ok(None);
    };
    if auth.next().is_some() {
        return Err(Problem::client());
    }
    let (kind, encoded) = header
        .to_str()
        .ok()
        .and_then(|h| h.split_once(' '))
        .ok_or_else(Problem::client)?;
    if !kind.eq_ignore_ascii_case("basic") || encoded.len() > 1024 {
        return Err(Problem::client());
    }
    let bytes = Zeroizing::new(STANDARD.decode(encoded).map_err(|_| Problem::client())?);
    let (id, secret) = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|s| s.split_once(':'))
        .ok_or_else(Problem::client)?;
    // RFC 6749 section 2.3.1 applies form encoding to the two halves separately.
    let decode = |s: &str| -> Result<String, Problem> {
        if s.contains(['&', '=']) || s.is_empty() {
            return Err(Problem::client());
        }
        form_urlencoded::parse(s.as_bytes())
            .next()
            .map(|(k, _)| k.into_owned())
            .ok_or_else(Problem::client)
    };
    Ok(Some((decode(id)?, Zeroizing::new(decode(secret)?))))
}

pub(super) async fn ceiling(state: &AppState, id: &str) -> Result<(), Problem> {
    TOTAL
        .take(state, id, window(limits::APPLICATION_PER_MINUTE, 60), 1.)
        .await
        .map_err(|d| Problem::slow(d, true))
}

pub(super) fn address(state: &AppState, peer: Option<IpAddr>, headers: &HeaderMap) -> IpAddr {
    peer.map(|ip| state.instance.proxy_trust.client(ip, headers))
        .unwrap_or(Ipv4Addr::UNSPECIFIED.into())
}

pub(super) async fn group_budget(state: &AppState, key: &str) -> Result<(), Problem> {
    GROUP
        .take(
            state,
            key,
            window(limits::APPLICATION_GROUP_PER_MINUTE, 60),
            1.,
        )
        .await
        .map_err(|d| Problem::slow(d, false))
}

/// Public requests spend the group share only. The endpoint charges the
/// client-wide ceiling after it identifies a live code or refresh token.
pub(super) async fn authenticate(
    state: &AppState,
    peer: Option<IpAddr>,
    headers: &HeaderMap,
    fields: &Fields,
) -> Result<Client, Problem> {
    let credentials = basic(headers)?;
    let (id, secret) = match credentials.as_ref() {
        Some((id, secret))
            if fields.get("client_secret").is_none()
                && fields.get("client_id").is_none_or(|f| f == id) =>
        {
            (id.as_str(), Some(secret.as_str()))
        }
        Some(_) => return Err(Problem::client()),
        None => (fields.value("client_id"), fields.get("client_secret")),
    };
    if id.is_empty() || id.len() > rchat_identity::cimd::CLIENT_ID_MAX_LEN {
        return Err(Problem::client());
    }
    let addr = address(state, peer, headers);
    let mut conn = state.db.acquire().await?;
    let client = Client::find(&mut conn, id)
        .await?
        .ok_or_else(Problem::client)?;
    let key = format!("{id}:{}", budget::group(addr));
    let confidential = client.settings.client_type == "confidential";
    let assertion =
        fields.get("client_assertion").is_some() || fields.get("client_assertion_type").is_some();
    let valid = if client.metadata && confidential {
        secret.is_none() && super::cimd::assertion(state, &mut conn, id, fields).await?
    } else if assertion {
        false
    } else {
        match (confidential,secret){
        (true,Some(secret))=>sqlx::query("UPDATE application_secrets SET last_used_at=$1 WHERE app_id=$2 AND key=$3 AND revoked_at IS NULL")
            .bind(state.clock.unix()).bind(id).bind(db::secret_key(secret)).execute(&mut *conn).await?.rows_affected()==1,
        (false,None)=>true,
        _=>false,
    }
    };
    drop(conn);
    if !valid {
        FAILED
            .take(
                state,
                &key,
                window(limits::CLIENT_FAILS_PER_GROUP_HOUR, 3600),
                1.,
            )
            .await
            .map_err(|d| Problem::slow(d, false))?;
        return Err(Problem::client());
    }
    group_budget(state, &key).await?;
    if confidential {
        ceiling(state, id).await?;
    }
    Ok(client)
}
