//! UserInfo accepts application access tokens only. Re-read the grant on each
//! call so removing a permission changes the claims immediately.
#[cfg(test)]
mod tests;
use super::{
    client::{self, Fields, Problem},
    id_token, keys, principal,
};
use crate::api::SettingsExt as _;
use crate::{
    api::{ApiError, ApiErrorBody, Settings, access::not_found, avatars, brand},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rchat_identity::codes::SecretKind;
use serde_json::{Value, json};
use sqlx::Row;
use std::{sync::LazyLock, time::Duration};

static BUDGET: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-userinfo", 100_000));

fn bearer_error(status: StatusCode, error: &'static str, challenge: &'static str) -> Response {
    let description = match status {
        StatusCode::BAD_REQUEST => "Send a single access token",
        StatusCode::FORBIDDEN => "The openid permission is required",
        _ => "The access token is invalid or expired",
    };
    let mut response = (status, Json(Problem::new(error, description))).into_response();
    response.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(challenge),
    );
    client::private(response)
}

fn invalid() -> Response {
    bearer_error(
        StatusCode::UNAUTHORIZED,
        "invalid_token",
        r#"Bearer error="invalid_token""#,
    )
}

fn malformed() -> Response {
    bearer_error(
        StatusCode::BAD_REQUEST,
        "invalid_request",
        r#"Bearer error="invalid_request""#,
    )
}

async fn claims(state: &AppState, issuer: &str, token: &str) -> Result<Response, Problem> {
    if principal::kind(token) != Some(SecretKind::Access) {
        return Ok(invalid());
    }
    let caller = match principal::resolve(state, token, SecretKind::Access).await {
        Ok(Some(caller)) => caller,
        Err(e) if e.status().is_server_error() => return Err(Problem::server()),
        _ => return Ok(invalid()),
    };
    BUDGET
        .take(
            state,
            caller.stored(),
            Policy::Window {
                limit: 60,
                window: Duration::from_secs(60),
            },
            1.,
        )
        .await
        .map_err(|wait| Problem::slow(wait, false))?;
    let Some(grant) = caller.user.principal.grant() else {
        return Ok(invalid());
    };
    let Some(app) = grant.application.as_deref() else {
        return Ok(invalid());
    };
    if !grant.scopes.contains("openid") {
        return Ok(bearer_error(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            r#"Bearer error="insufficient_scope", scope="openid""#,
        ));
    }
    let keys = keys::current(state).await.map_err(|_| Problem::server())?;
    let mut conn = state.db.acquire().await?;
    let scope: Vec<_> = grant.scopes.iter().cloned().collect();
    let identity = match id_token::identity(
        &mut conn,
        &keys,
        issuer,
        app,
        grant.id,
        &scope,
        state.clock.unix(),
    )
    .await
    {
        Ok(identity) => identity,
        Err(problem) if problem.error == "invalid_grant" => return Ok(invalid()),
        Err(problem) => return Err(problem),
    };
    let mut claims = json!({"sub":identity.sub});
    if let Some(profile) = identity.profile {
        claims["name"] = json!(profile.name);
        claims["preferred_username"] = json!(profile.preferred_username);
        claims["picture"] = json!(profile.picture);
        claims["updated_at"] = json!(profile.updated_at);
        claims["rchat_instance"] = json!(profile.rchat_instance);
    }
    if let Some(servers) = identity.rchat_servers {
        claims["groups"] = json!(identity.groups);
        claims["rchat_servers"] = Value::Array(
            servers
                .iter()
                .map(|s| json!({"server":s.server,"name":s.name,"roles":s.roles}))
                .collect(),
        );
    }
    Ok(Json(claims).into_response())
}

async fn answer(state: AppState, headers: HeaderMap, body: &[u8]) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let token;
    let fields;
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        if headers.get_all(header::AUTHORIZATION).iter().count() != 1 || !body.is_empty() {
            return Ok(malformed());
        }
        let Some((kind, value)) = value.to_str().ok().and_then(|s| s.split_once(' ')) else {
            return Ok(invalid());
        };
        if !kind.eq_ignore_ascii_case("Bearer") {
            return Ok(invalid());
        }
        token = value.trim_start_matches(' ');
    } else if !body.is_empty() {
        if !headers
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.split(';').next())
            .is_some_and(|mime| {
                mime.trim()
                    .eq_ignore_ascii_case("application/x-www-form-urlencoded")
            })
        {
            return Ok(malformed());
        }
        let Ok(form) = Fields::parse(body) else {
            return Ok(malformed());
        };
        fields = form;
        if !fields.only(&["access_token"]) {
            return Ok(malformed());
        }
        token = fields.value("access_token");
    } else {
        return Ok(invalid());
    }
    Ok(client::private(
        claims(&state, &issuer, token).await.into_response(),
    ))
}

/// Read the person's granted OpenID claims
///
/// Requires a live application access token with openid. Profile and selected
/// server claims follow the current grant. Limit of 60 requests per token per minute.
#[utoipa::path(get,path="/oauth/userinfo",tag="Applications",responses(
    (status=200,body=Object,description="Pairwise subject and allowed claims"),
    (status=400,body=Problem,description="Multiple access tokens"),
    (status=401,body=Problem,description="Invalid or expired bearer access token"),
    (status=403,body=Problem,description="Missing openid permission"),
    (status=404,body=ApiErrorBody,description="No provider is available here"),
    (status=429,body=Problem,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn user_info(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    answer(state, headers, &[]).await
}

/// Read the person's granted OpenID claims with a form
///
/// Send access_token in a URL-encoded form or a bearer token in the header.
/// Returns the same claims as GET and shares its rate limit.
#[utoipa::path(post,path="/oauth/userinfo",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=200,body=Object,description="Pairwise subject and allowed claims"),
    (status=400,body=Problem,description="Malformed form or multiple access tokens"),
    (status=401,body=Problem,description="Invalid or expired bearer access token"),
    (status=403,body=Problem,description="Missing openid permission"),
    (status=404,body=ApiErrorBody,description="No provider is available here"),
    (status=429,body=Problem,description="Too many requests")
),security((),("bearer"=[])))]
pub(crate) async fn user_info_form(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, ApiError> {
    answer(state, headers, &body).await
}

/// Download a profile picture shared with an OpenID client
///
/// The picture URL is specific to the application. Removing the profile
/// permission or revoking the grant disables it. A static 128 pixel PNG.
#[utoipa::path(get,path="/api/v1/avatars/{file}",tag="Media",params(("file"=String,Path,description="Pairwise picture key followed by .png"),("v"=Option<i64>,Query,description="Profile revision")),responses(
    (status=200,body=Vec<u8>,content_type="image/png",description="Profile picture"),
    (status=404,body=ApiErrorBody,description="No such shared picture"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(()))]
pub(crate) async fn provider_avatar(
    State(state): State<AppState>,
    Path(file): Path<String>,
) -> Result<Response, ApiError> {
    let key = file
        .strip_suffix(".png")
        .filter(|k| {
            k.len() == 22
                && k.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        })
        .ok_or_else(not_found)?;
    let settings = Settings::cached(&state.db).await;
    if !settings.oauth_provider || !state.instance.pinned() {
        return Err(not_found());
    }
    let row = sqlx::query(
        "SELECT u.username,u.avatar_kind,u.avatar_color,u.avatar_image
        FROM grant_sessions s JOIN grants g ON g.id=s.grant_id JOIN users u ON u.uid=g.uid
        JOIN applications a ON a.id=g.app_id WHERE s.avatar_key=$1 AND s.ended_at IS NULL
        AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$2)
        AND (' ' || g.scopes || ' ') LIKE '% profile %' AND u.suspended_at IS NULL
        AND u.password_hash<>'!purging' AND a.paused_at IS NULL AND a.deleted_at IS NULL LIMIT 1",
    )
    .bind(key)
    .bind(state.clock.unix())
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(not_found)?;
    let username: String = row.try_get("username")?;
    let color: Option<String> = row.try_get("avatar_color")?;
    let solid = row.try_get::<String, _>("avatar_kind")? == "color";
    let stored = match row.try_get::<Option<String>, _>("avatar_image")? {
        Some(id) if settings.profile_pictures => avatars::stored::file(&state.db, &id, 1)
            .await?
            .map(|(_, file)| file),
        _ => None,
    };
    let bytes = tokio::task::spawn_blocking(move || {
        rchat_avatar::profile_png(stored.as_deref(), &username, solid, color.as_deref())
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(|_| not_found())?;
    let mut response = brand::image_response(bytes, key, None);
    response.headers_mut().remove(header::ETAG);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=60"),
    );
    Ok(response)
}
