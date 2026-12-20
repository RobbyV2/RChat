//! A token belongs to one application. Look it up with the authenticated client
//! in the query, including on revocation, and answer uniformly for misses.
use super::{
    authorize,
    client::{self, Client, Fields, Problem},
    keys,
};
use crate::{
    api::{ApiError, instance::Peer, sessions, two_factor},
    db::{self, User},
    limits::{bucket::Policy, shared::Rate},
    state::AppState,
};
use axum::{
    Json,
    extract::{RawForm, State, rejection::RawFormRejection},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use rchat_identity::{
    codes::{self, SecretKind, TokenKind},
    subject,
};
use serde_json::{Value, json};
use sqlx::Row;
use std::{sync::LazyLock, time::Duration};

#[cfg(test)]
mod tests;

static PACE: LazyLock<Rate> = LazyLock::new(|| Rate::new("oauth-introspection", 100_000));

fn token_key(fields: &Fields) -> Result<Option<String>, Problem> {
    let token = fields.value("token");
    if token.is_empty() {
        return Err(Problem::invalid("A token is required"));
    }
    Ok(matches!(
        codes::secret_kind_of(token),
        Some(TokenKind::Secret(SecretKind::Access | SecretKind::Refresh))
    )
    .then(|| db::secret_key(token)))
}

async fn pace(state: &AppState, id: &str) -> Result<(), Problem> {
    PACE.take(
        state,
        id,
        Policy::Window {
            limit: 600,
            window: Duration::from_secs(60),
        },
        1.,
    )
    .await
    .map_err(|wait| Problem::slow(wait, true))
}

async fn inspect(
    state: &AppState,
    client: &Client,
    issuer: &str,
    fields: &Fields,
) -> Result<Value, Problem> {
    let inactive = || json!({"active":false});
    let public = client.settings.client_type == "public";
    if !public {
        pace(state, &client.id).await?;
    }
    let Some(key) = token_key(fields)? else {
        return Ok(inactive());
    };
    if client.paused {
        return Ok(inactive());
    }
    let now = state.clock.unix();
    let (born, used) = state.limits.session_cutoffs(now);
    let row=sqlx::query("SELECT u.*, tp.issued_at AS temp_issued_at,tp.expires_at AS temp_expires_at,
        t.sid,t.kind AS token_kind,t.scopes AS issued,t.created_at AS iat,t.expires_at AS exp,
        g.scopes AS granted,a.subject_group,a.subject_key_v
        FROM grant_tokens t JOIN grants g ON g.id=t.grant_id JOIN applications a ON a.id=g.app_id
        JOIN users u ON u.uid=g.uid LEFT JOIN temp_passwords tp ON tp.username=u.username
        JOIN grant_sessions s ON s.sid=t.sid AND s.grant_id=t.grant_id
        WHERE t.key=$1 AND g.app_id=$2 AND g.kind='application' AND t.kind IN ('access','refresh')
        AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$3)
        AND t.used_at IS NULL AND t.revoked_at IS NULL AND t.expires_at>$3
        AND a.deleted_at IS NULL AND a.paused_at IS NULL AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
        AND (t.offline=1 OR (s.ended_at IS NULL AND EXISTS(
            SELECT 1 FROM tokens orig WHERE COALESCE(orig.session_id,orig.token)=s.token_id AND orig.username=u.username
            AND orig.created_at>=$4 AND (orig.created_at>=$5 OR orig.last_used_at>=$5))))")
        .bind(key).bind(&client.id).bind(now).bind(born).bind(used).fetch_optional(&state.db).await?;
    let Some(row) = row else {
        return Ok(inactive());
    };
    if public {
        client::ceiling(state, &client.id).await?;
        pace(state, &client.id).await?;
    }
    let user = User::from_row(&row)?;
    if let Err(e) = two_factor::requirements::check(&state.db, &user, now).await {
        if e.status().is_server_error() {
            return Err(Problem::server());
        }
        return Ok(inactive());
    }
    let keys = keys::current(state).await.map_err(|_| Problem::server())?;
    let group: String = row.try_get("subject_group")?;
    let version =
        u32::try_from(row.try_get::<i64, _>("subject_key_v")?).map_err(|_| Problem::server())?;
    let sub = subject::subject_of(&keys.pairwise, version, &group, user.uid)
        .ok_or_else(Problem::server)?;
    let granted: String = row.try_get("granted")?;
    let issued: String = row.try_get("issued")?;
    let scopes = issued
        .split_ascii_whitespace()
        .filter(|s| {
            client.allows(s)
                && granted.split_ascii_whitespace().any(|g| g == *s)
                && (*s != "admin" || user.staff().is_some())
        })
        .collect::<Vec<_>>();
    let refresh = row.try_get::<String, _>("token_kind")? == "refresh";
    let mut result = json!({
        "active":true,"scope":scopes.join(" "),"client_id":client.id,"sub":sub,
        "exp":row.try_get::<i64,_>("exp")?,"iat":row.try_get::<i64,_>("iat")?,
        "token_type":if refresh{"refresh_token"}else{"Bearer"},
        "aud":issuer,"iss":issuer,"sid":row.try_get::<String,_>("sid")?
    });
    if scopes.contains(&"profile") {
        result["username"] = json!(user.username);
    }
    Ok(result)
}

async fn revoke(state: &AppState, client: &Client, fields: &Fields) -> Result<(), Problem> {
    let Some(key) = token_key(fields)? else {
        return Ok(());
    };
    let mut tx = db::begin_write(&state.db).await?;
    // Serialize against refresh rotation and authorization code exchange.
    crate::api::applications::lock(&mut tx, &client.id).await?;
    let row = sqlx::query(
        "SELECT t.kind,t.grant_id,t.family,u.username FROM grant_tokens t
      JOIN grants g ON g.id=t.grant_id JOIN users u ON u.uid=g.uid
      WHERE t.key=$1 AND g.app_id=$2 AND g.kind='application' AND t.kind IN ('access','refresh')
        AND t.revoked_at IS NULL AND g.revoked_at IS NULL",
    )
    .bind(&key)
    .bind(&client.id)
    .fetch_optional(&mut *tx)
    .await?;
    let Some(row) = row else { return Ok(()) };
    if client.settings.client_type == "public" {
        client::ceiling(state, &client.id).await?
    }
    let now = state.clock.unix();
    let id: i64 = row.try_get("grant_id")?;
    if row.try_get::<String, _>("kind")? == "refresh" {
        let family: String = row.try_get("family")?;
        sqlx::query("UPDATE grant_tokens SET revoked_at=$1,successor=NULL WHERE grant_id=$2 AND family=$3 AND revoked_at IS NULL")
          .bind(now).bind(id).bind(family).execute(&mut *tx).await?;
    } else {
        sqlx::query("UPDATE grant_tokens SET revoked_at=$1 WHERE grant_id=$2 AND key=$3 AND revoked_at IS NULL")
          .bind(now).bind(id).bind(key).execute(&mut *tx).await?;
    }
    let username: String = row.try_get("username")?;
    tx.commit().await?;
    sessions::revoked(state, &username);
    crate::api::grants::changed(state, &username);
    Ok(())
}

/// Inspect an application token
///
/// Submit a URL-encoded token and client credentials. Public clients submit
/// client_id. An unknown, inactive or foreign token returns active=false.
#[utoipa::path(post,path="/oauth/introspect",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=200,body=Object,description="The active flag and claims for an active application token"),
    (status=400,body=Problem,description="Missing token or malformed request"),
    (status=401,body=Problem,description="Client authentication failed"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,body=Problem,description="Request budget exhausted")
),security(()))]
pub(crate) async fn introspect_token(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    let issuer = client::issuer(&state, &headers).await?;
    let result = async {
        let fields = authorize::form(input)?;
        let client = client::authenticate(&state, peer, &headers, &fields).await?;
        inspect(&state, &client, &issuer, &fields).await
    }
    .await;
    Ok(client::private(result.map(Json).into_response()))
}

/// Revoke an application token
///
/// Submit a URL-encoded token and client credentials. A refresh token ends its
/// family. An access token ends only itself. Other tokens have no effect.
#[utoipa::path(post,path="/oauth/revoke",tag="Applications",request_body(content=Object,content_type="application/x-www-form-urlencoded"),responses(
    (status=200,description="The credential is no longer usable by the requesting client"),
    (status=400,body=Problem,description="Missing token or malformed request"),
    (status=401,body=Problem,description="Client authentication failed"),
    (status=404,description="The site does not offer sign-in"),
    (status=429,body=Problem,description="Request budget exhausted")
),security(()))]
pub(crate) async fn revoke_application_token(
    State(state): State<AppState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    input: Result<RawForm, RawFormRejection>,
) -> Result<Response, ApiError> {
    client::issuer(&state, &headers).await?;
    let result = async {
        let fields = authorize::form(input)?;
        let client = client::authenticate(&state, peer, &headers, &fields).await?;
        revoke(&state, &client, &fields).await
    }
    .await;
    Ok(client::private(
        result.map(|()| StatusCode::OK).into_response(),
    ))
}
