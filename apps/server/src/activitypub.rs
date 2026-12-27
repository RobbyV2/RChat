//! ActivityPub server federation. The public origin owns stable identifiers.
//! Client requests use the normal authenticated API. Remote activities use
//! their own HTTP signatures and never consume the caller's RChat session.
use crate::{
    api::{self, ApiError, ApiErrorBody, Authed, OkResp, access::not_found, social_policy},
    db::{self, Db, User},
    state::AppState,
};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{AnyConnection, Row};
use url::Url;
use utoipa::{IntoParams, ToSchema};

pub(crate) mod client;
mod delivery;
mod inbox;
mod local;
mod policy;
mod publish;
mod queue;
pub(crate) mod signatures;
mod transport;

pub(crate) use client::reportable;
pub(crate) use delivery::drain;
pub(crate) use queue::changed;

const PUBLIC: &str = "https://www.w3.org/ns/activitystreams#Public";

#[derive(Clone, Debug)]
struct RemoteActor {
    id: String,
    host: String,
    username: String,
    name: String,
    inbox: String,
    key_id: String,
    public_key: String,
}

#[derive(Clone, Debug)]
struct LocalPost {
    id: i64,
    text: String,
    created_at: i64,
    updated_at: Option<i64>,
    attachment: Option<Value>,
    sensitive: bool,
    summary: Option<String>,
}

fn invalid() -> ApiError {
    ApiError::invalid("Invalid ActivityPub request", "activity")
}

fn origin(state: &AppState) -> Result<String, ApiError> {
    let url = state.instance.public_url.as_ref().ok_or_else(not_found)?;
    if url.scheme() != "https"
        || url.path() != "/"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(not_found());
    }
    let base = url.origin().ascii_serialization();
    state
        .instance
        .verifier
        .accept(&base)
        .map_err(|_| not_found())?;
    Ok(base)
}

fn segment(name: &str) -> impl std::fmt::Display + '_ {
    use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
    const SEGMENT: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'~');
    utf8_percent_encode(name, SEGMENT)
}

fn actor(origin: &str, username: &str) -> String {
    format!("{origin}/ap/users/{}", segment(username))
}

fn object(origin: &str, id: i64) -> String {
    format!("{origin}/ap/posts/{id}")
}

fn fresh_id(origin: &str, username: &str) -> Result<String, ApiError> {
    let token = hex::encode(rchat_crypto::random::array::<16>().map_err(ApiError::internal)?);
    Ok(format!("{}/activities/{token}", actor(origin, username)))
}

async fn account(state: &AppState, username: &str) -> Result<i64, ApiError> {
    if matches!(username, "" | "." | "..")
        || username.contains(['/', '\\', '\0', '@'])
        || !policy::enabled(state).await?
    {
        return Err(not_found());
    }
    let mut tx = state.db.begin().await?;
    let uid:i64=sqlx::query_scalar("SELECT uid FROM users WHERE username=$1 AND uid IS NOT NULL AND suspended_at IS NULL AND password_hash<>'!purging'")
        .bind(username).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let rules = social_policy::author_in(&mut tx, username).await?;
    if !rules.activitypub || !(rules.activitypub_publish || rules.activitypub_receive) {
        return Err(not_found());
    }
    tx.commit().await?;
    Ok(uid)
}

pub(crate) fn client_routes() -> Router<AppState> {
    client::routes()
}

pub(crate) fn routes() -> Router<AppState> {
    publish::routes().merge(inbox::routes())
}

/// Called before account removal. References to a remote author belong to
/// that account's followers, never to a successor with the same handle.
pub(crate) async fn forget(tx: &mut AnyConnection, username: &str) -> sqlx::Result<()> {
    for sql in [
        "DELETE FROM ap_deliveries WHERE username=$1",
        "DELETE FROM ap_replies WHERE username=$1",
        "DELETE FROM ap_keys WHERE username=$1",
        "DELETE FROM ap_publications WHERE username=$1",
        "DELETE FROM ap_follows WHERE local_uid=(SELECT uid FROM users WHERE username=$1)",
        "DELETE FROM ap_feed WHERE local_uid=(SELECT uid FROM users WHERE username=$1)",
        "DELETE FROM ap_reactions WHERE local_uid=(SELECT uid FROM users WHERE username=$1)",
        "DELETE FROM ap_moderation WHERE local_uid=(SELECT uid FROM users WHERE username=$1)",
        "DELETE FROM ap_received WHERE local_uid=(SELECT uid FROM users WHERE username=$1)",
    ] {
        sqlx::query(sql).bind(username).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Trim only expired idempotency keys and unreferenced content. A pending job
/// and a local reader's timeline both retain the matching remote object.
pub(crate) async fn sweep(state: &AppState) -> sqlx::Result<()> {
    let now = state.clock.unix();
    for (sql,seconds) in [
        ("DELETE FROM ap_received WHERE (local_uid,activity) IN
           (SELECT local_uid,activity FROM ap_received WHERE received_at<$1 ORDER BY received_at LIMIT 1000)",7*86400),
        ("DELETE FROM ap_publications WHERE post IN
           (SELECT p.post FROM ap_publications p WHERE p.kind='Delete' AND p.updated_at<$1
            AND NOT EXISTS(SELECT 1 FROM ap_deliveries d WHERE d.post=p.post)
            ORDER BY p.updated_at LIMIT 500)",30*86400),
        ("DELETE FROM ap_posts WHERE id IN
           (SELECT p.id FROM ap_posts p WHERE COALESCE(p.deleted_at,p.updated_at)<$1
            AND NOT EXISTS(SELECT 1 FROM ap_feed f WHERE f.post=p.id)
            AND NOT EXISTS(SELECT 1 FROM ap_deliveries d WHERE d.target=p.id)
            AND NOT EXISTS(SELECT 1 FROM ap_reactions r WHERE r.object=p.id)
            AND NOT EXISTS(SELECT 1 FROM ap_replies a WHERE a.object=p.id)
            ORDER BY p.updated_at LIMIT 500)",30*86400),
    ] {
        sqlx::query(sql).bind(now.saturating_sub(seconds)).execute(&state.db).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
