//! Sign in on the issuer, with a separate host-only flow cookie on the
//! protected site. Neither OAuth tokens nor RChat session cookies are sent to
//! upstream sites. Only a configured reverse proxy can request identity headers.
mod access;
#[cfg(test)]
mod tests;
pub(crate) use access::{Assertions, check};

use super::{
    authorize::{self, params::Authorization},
    client::{self, Client, private},
    keys,
    requests::Code,
    token,
};
use crate::{
    api::{
        ApiError,
        access::not_found,
        applications::{self, proxy::ProxyDefinition},
        pending::{self, Kind},
    },
    crypt::secrets::Sealer,
    db,
    state::AppState,
};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
};
use rchat_identity::{
    codes::{self, SecretKind},
    forward::{self, Page, ProxyApplication},
    jose, pkce, signin,
};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, Row};
use url::Url;

const IDLE: i64 = 12 * 3600;
const PREFIX: &str = "/_rchat/proxy/";

struct Site {
    app: ProxyApplication,
    settings: ProxyDefinition,
    rev: i64,
}

impl Site {
    async fn at(state: &AppState, host: &str) -> Result<Option<Self>, ApiError> {
        Self::lookup(state, host, None).await
    }

    // The internal receiver of an auth subrequest must never be a protected
    // host, including a host assigned to another application. db::reader
    // reads the local SQLite WAL without queuing on its single writer.
    // PostgreSQL uses its primary pool, never a replica.
    async fn lookup(
        state: &AppState,
        host: &str,
        internal: Option<&str>,
    ) -> Result<Option<Self>, ApiError> {
        if !state.proxy.ready() || !state.proxy.allows(host) {
            return Ok(None);
        }
        let row=sqlx::query("SELECT a.id,a.proxy,a.rev,a.paused_at FROM proxy_hosts h JOIN applications a ON a.id=h.app_id WHERE h.host=$1 AND a.kind='proxy' AND a.deleted_at IS NULL
            AND NOT EXISTS(SELECT 1 FROM proxy_hosts p WHERE p.host=$2)")
            .bind(host).bind(internal).fetch_optional(&db::reader(&state.db)).await?;
        let Some(row) = row else { return Ok(None) };
        let settings = ProxyDefinition::from_row(&row)?;
        if !settings.configured(&state.proxy) || !settings.hosts.iter().any(|h| h == host) {
            return Ok(None);
        }
        let app = settings.model(&row.try_get::<String, _>("id")?);
        Ok(Some(Site {
            app,
            settings,
            rev: row.try_get("rev")?,
        }))
    }
    fn cookie<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        let prefix = if self.app.cookie_domain.is_some() {
            ""
        } else {
            "__Host-"
        };
        cookie(headers, &format!("{prefix}rchat_proxy_{}", self.app.id)).filter(|s| {
            matches!(
                codes::secret_kind_of(s),
                Some(codes::TokenKind::Secret(SecretKind::Proxy))
            )
        })
    }
}

/// The consent page receives the outcome for the selected account. Lists of
/// accounts, role ids and the other hosts remain private to administrators.
pub(super) async fn effect(
    state: &AppState,
    request: &Authorization,
    user: &db::User,
) -> Result<String, ApiError> {
    let url = Url::parse(&request.redirect).map_err(ApiError::internal)?;
    let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
    let site = Site::at(state, host)
        .await?
        .filter(|site| site.app.id == request.client_id && site.rev == request.rev)
        .ok_or_else(pending::expired)?;
    let result = access::groups(
        &mut *db::reader(&state.db).acquire().await?,
        &site,
        user.uid,
        &user.username,
    )
    .await?;
    let Some(groups) = result else {
        return Ok("This account does not have access to the protected site.".to_string());
    };
    let mut description = "This account can access the protected site.".to_string();
    if !groups.is_empty() {
        description.push_str(" The site receives the names of your matching roles.");
    }
    if site.app.needs_two_factor {
        description.push_str(" You need a two-factor sign-in.");
    }
    Ok(description)
}

fn field<'a>(headers: &'a HeaderMap, key: &str) -> Option<&'a str> {
    let mut values = headers.get_all(key).iter();
    let first = values.next()?.to_str().ok()?;
    (values.next().is_none() && !first.is_empty()).then_some(first)
}

fn host(headers: &HeaderMap) -> Result<String, ApiError> {
    field(headers, "host")
        .map(forward::canonical_host)
        .ok_or_else(not_found)
}

fn cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .filter_map(|s| s.trim().split_once('='))
        .filter_map(|(k, v)| (k == name).then_some(v));
    let value = values.next()?;
    (values.next().is_none() && !value.is_empty()).then_some(value)
}

fn set_cookie(response: &mut Response, value: String) -> Result<(), ApiError> {
    response.headers_mut().append(
        header::SET_COOKIE,
        HeaderValue::from_str(&value).map_err(ApiError::internal)?,
    );
    Ok(())
}

fn flow_cookie(raw: &str, age: i64) -> String {
    format!(
        "{}={raw}; Path=/; Max-Age={age}; Secure; HttpOnly; SameSite=Lax",
        forward::FLOW_COOKIE
    )
}

fn page(site: Option<&Site>, reason: Page) -> Response {
    let name = site
        .map_or("this site", |s| s.settings.name.as_str())
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let message = match reason {
        Page::NotAllowed => format!("You do not have access to {name}."),
        Page::NotSetUp => "This site is missing its sign-in configuration.".into(),
        Page::Paused => format!("Sign-in to {name} is paused."),
        Page::NeedsTwoFactor => format!(
            "{name} needs two-factor authentication. Sign in again with your authenticator code."
        ),
    };
    let retry=site.filter(|_|matches!(reason,Page::NotAllowed|Page::NeedsTwoFactor)).map(|s|format!(r#"<p><a href="{}start?application={}&amp;choose=true">Sign in as someone else</a></p>"#,PREFIX,s.app.id)).unwrap_or_default();
    private((StatusCode::FORBIDDEN,[(header::CONTENT_SECURITY_POLICY,"default-src 'none'; frame-ancestors 'none'")],Html(format!("<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content=\"width=device-width,initial-scale=1\"><title>Access unavailable</title><main><h1>Access unavailable</h1><p>{message}</p>{retry}</main>"))).into_response())
}

pub(crate) async fn denied(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let site = Site::at(&state, &host(&headers)?)
        .await?
        .ok_or_else(not_found)?;
    Ok(page(Some(&site), Page::NotAllowed))
}
pub(crate) async fn needs_two_factor(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let site = Site::at(&state, &host(&headers)?)
        .await?
        .ok_or_else(not_found)?;
    Ok(page(Some(&site), Page::NeedsTwoFactor))
}

#[derive(Deserialize)]
pub(crate) struct Start {
    application: Option<String>,
    rd: Option<String>,
    #[serde(default)]
    choose: bool,
}

#[derive(Serialize, Deserialize)]
struct Flow {
    app: String,
    rev: i64,
    host: String,
    binding: String,
    verifier: String,
    rd: String,
}

pub(crate) async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<Start>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let host = host(&headers)?;
    let Some(site) = Site::at(&state, &host)
        .await?
        .filter(|s| Some(&s.app.id) == input.application.as_ref())
    else {
        return Ok(page(None, Page::NotSetUp));
    };
    if site.app.paused {
        return Ok(page(Some(&site), Page::Paused));
    }
    let now = state.clock.unix();
    let secret = crate::identity::new_seed();
    let flow = Flow {
        app: site.app.id.clone(),
        rev: site.rev,
        host: host.clone(),
        binding: pkce::challenge_of(&secret),
        verifier: crate::identity::new_seed(),
        rd: forward::safe_return(&site.app, input.rd.as_deref()),
    };
    let sealer = Sealer::of(&state.db).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    let id = &site.app.id;
    let pending = authorize::put(&mut tx, &sealer, Kind::ProxyFlow, 0, id, &flow, now).await?;
    let request = Authorization {
        client_id: id.clone(),
        rev: site.rev,
        issuer: issuer.clone(),
        redirect: format!("https://{host}{PREFIX}callback"),
        challenge: pkce::challenge_of(&flow.verifier),
        state: Some(pending),
        scopes: vec!["openid".into(), "profile".into()],
        prompts: if input.choose {
            vec!["select_account".into()]
        } else {
            vec![]
        },
        login_hint: None,
        nonce: None,
        max_age: None,
        wants_two_factor: site.app.needs_two_factor,
        join_servers: vec![],
    };
    let handle = authorize::put(&mut tx, &sealer, Kind::Authorize, 0, id, &request, now).await?;
    tx.commit().await?;
    let mut response = authorize::see_other(format!("{issuer}/authorize/{handle}/"));
    set_cookie(&mut response, flow_cookie(&secret, Kind::ProxyFlow.life()))?;
    Ok(response)
}

#[derive(Deserialize)]
pub(crate) struct Callback {
    state: String,
    iss: String,
    code: Option<String>,
    error: Option<String>,
}

async fn use_code(
    conn: &mut AnyConnection,
    state: &AppState,
    flow: &Flow,
    issuer: &str,
    handle: &str,
    now: i64,
) -> Result<Code, ApiError> {
    let uid: i64 = sqlx::query_scalar(
        "SELECT uid FROM auth_pending WHERE id=$1 AND kind='code' AND app_id=$2",
    )
    .bind(db::secret_key(handle))
    .bind(&flow.app)
    .fetch_optional(&mut *conn)
    .await?
    .ok_or_else(pending::expired)?;
    let taken = pending::take(conn, &state.crypt, Kind::Code, uid, handle, now).await?;
    let code: Code = serde_json::from_str(&taken.data).map_err(ApiError::internal)?;
    let client = Client::for_consent(conn, &flow.app)
        .await?
        .filter(|c| c.proxy && !c.paused && c.rev == flow.rev)
        .ok_or_else(pending::expired)?;
    if code.client_id != client.id
        || code.uid != uid
        || code.rev != flow.rev
        || code.issuer != issuer
        || code.redirect != format!("https://{}{PREFIX}callback", flow.host)
        || !pkce::verifier_ok(&flow.verifier, &code.challenge)
        || !["openid", "profile"]
            .iter()
            .all(|scope| client.allows(scope) && code.scopes.iter().any(|s| s == scope))
    {
        return Err(pending::expired());
    }
    Ok(code)
}

pub(crate) async fn callback(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<Callback>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let host = host(&headers)?;
    let site = Site::at(&state, &host).await?.ok_or_else(not_found)?;
    let now = state.clock.unix();
    let binding = cookie(&headers, forward::FLOW_COOKIE).map(pkce::challenge_of);
    if input.iss != issuer || site.app.paused || binding.is_none() {
        return Ok(page(Some(&site), Page::NotAllowed));
    }
    let snapshot = keys::current(&state).await.map_err(ApiError::internal)?;
    let mut tx = db::begin_write(&state.db).await?;
    applications::lock_consent(&mut tx, &site.app.id).await?;
    let taken = pending::take(&mut tx, &state.crypt, Kind::ProxyFlow, 0, &input.state, now).await?;
    let flow: Flow = serde_json::from_str(&taken.data).map_err(ApiError::internal)?;
    let context = forward::Flow {
        application: flow.app.clone(),
        host: flow.host.clone(),
        binding: flow.binding.clone(),
        expires_at: taken.expires_at,
    };
    if flow.rev != site.rev
        || !forward::callback_ok(Some(&context), &site.app.id, &host, binding.as_deref(), now)
    {
        return Ok(page(Some(&site), Page::NotAllowed));
    }
    let Some(handle) = input.code.filter(|_| input.error.is_none()) else {
        tx.commit().await?;
        let mut response = page(Some(&site), Page::NotAllowed);
        set_cookie(&mut response, flow_cookie("", 0))?;
        return Ok(response);
    };
    let code = use_code(&mut tx, &state, &flow, &issuer, &handle, now).await?;
    let mfa = token::validate_session(&mut tx, &state, code.grant_id, &code.session_id, now)
        .await
        .map_err(|_| pending::expired())?;
    let identity = super::id_token::identity(
        &mut tx,
        &snapshot,
        &issuer,
        &flow.app,
        code.grant_id,
        &code.scopes,
        now,
    )
    .await
    .map_err(|_| pending::expired())?;
    let profile = identity.profile.ok_or_else(pending::expired)?;
    let allowed = access::groups(&mut tx, &site, code.uid, &profile.preferred_username)
        .await?
        .is_some();
    let two_kinds = signin::acr_of(&code.amr) == signin::ACR_2;
    if !allowed || (site.app.needs_two_factor && !two_kinds) {
        tx.commit().await?;
        let mut response = page(
            Some(&site),
            if allowed {
                Page::NeedsTwoFactor
            } else {
                Page::NotAllowed
            },
        );
        set_cookie(&mut response, flow_cookie("", 0))?;
        return Ok(response);
    }
    let session = codes::new_secret(SecretKind::Proxy);
    let lifetime = site.settings.session_hours * 3600;
    sqlx::query("INSERT INTO grant_sessions(sid,grant_id,token_id,code_key,avatar_key,provider_mfa,created_at) VALUES($1,$2,$3,$4,$5,$6,$7)")
        .bind(&code.sid).bind(code.grant_id).bind(&code.session_id).bind(db::secret_key(&handle)).bind(identity.avatar).bind(i64::from(mfa)).bind(now).execute(&mut *tx).await?;
    let saved=sqlx::query("INSERT INTO proxy_sessions(key,app_id,grant_id,uid,host,sid,provider,two_kinds,created_at,last_seen_at,expires_at)
        SELECT $1,$2,$3,$4,$5,$6,t.token,$7,$8,$8,$9 FROM tokens t JOIN users u ON u.username=t.username
        JOIN grants g ON g.uid=u.uid WHERE u.uid=$4 AND g.id=$3 AND g.app_id=$2 AND COALESCE(t.session_id,t.token)=$10 AND g.revoked_at IS NULL")
        .bind(db::secret_key(&session)).bind(&flow.app).bind(code.grant_id).bind(code.uid).bind(&host).bind(&code.sid)
        .bind(i64::from(two_kinds)).bind(now).bind(now+lifetime).bind(&code.session_id).execute(&mut *tx).await?;
    if saved.rows_affected() != 1 {
        return Err(pending::expired());
    }
    tx.commit().await?;
    let mut response = authorize::see_other(forward::safe_return(&site.app, Some(&flow.rd)));
    set_cookie(&mut response, flow_cookie("", 0))?;
    set_cookie(
        &mut response,
        forward::cookie(&site.app, &session, lifetime),
    )?;
    Ok(response)
}

pub(crate) async fn sign_out(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(input): Query<Start>,
) -> Result<Response, ApiError> {
    let host = host(&headers)?;
    let site = Site::at(&state, &host).await?.ok_or_else(not_found)?;
    if let Some(raw) = site.cookie(&headers) {
        let mut tx = db::begin_write(&state.db).await?;
        let sid:Option<String>=sqlx::query_scalar("DELETE FROM proxy_sessions WHERE key=$1 AND app_id=$2 AND (host=$3 OR $4=1) RETURNING sid")
            .bind(db::secret_key(raw)).bind(&site.app.id).bind(&host).bind(i64::from(site.app.cookie_domain.is_some())).fetch_optional(&mut *tx).await?;
        if let Some(sid) = sid {
            sqlx::query("UPDATE grant_sessions SET ended_at=$1 WHERE sid=$2")
                .bind(state.clock.unix())
                .bind(sid)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
    }
    let mut response = authorize::see_other(forward::safe_return(&site.app, input.rd.as_deref()));
    set_cookie(&mut response, forward::cookie(&site.app, "", 0))?;
    Ok(response)
}
