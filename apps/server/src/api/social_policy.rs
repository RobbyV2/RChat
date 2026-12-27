//! Hosted profile policy gates. An audience check, block check or media proof
//! is still required by the caller. Following and ranking never grant access.
//! Reads go to the writer, including a delivery or write in its own transaction.

mod model;
#[cfg(test)]
mod tests;

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderValue, header},
    response::Response,
    routing::get,
};
use sqlx::AnyConnection;
use std::collections::HashMap;

use super::{
    ApiError, ApiErrorBody, Settings, SettingsExt,
    access::not_found,
    access_profiles,
    reauth::{AuthedSession, Session},
};
use crate::{
    db::{self, User},
    state::AppState,
};
pub(crate) use model::SocialPolicy;
use model::{SocialPolicyPatch, SocialPreferences};

pub(crate) fn routes() -> Router<AppState> {
    Router::new()
        .route("/me/social", get(social_policy).patch(update_social_policy))
        .layer(axum::middleware::map_response(private))
}

async fn private(mut response: Response) -> Response {
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn site_in(conn: &mut AnyConnection) -> Result<Settings, ApiError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(super::controls::ROWS_SQL.as_str()))
        .fetch_all(conn)
        .await?;
    Ok(Settings::read_rows(&rows))
}

/// Use for instance switches only, never as permission for a local account.
pub(crate) async fn site(state: &AppState) -> Result<SocialPolicy, ApiError> {
    let settings = site_in(&mut *state.db.acquire().await?).await?;
    let mut policy = SocialPolicy::resolve(&settings, None, SocialPreferences::default());
    policy.activitypub = settings.profile_posts && settings.activitypub;
    Ok(policy)
}

/// A signed-out caller can see only public guest content. Durable actions,
/// ranking and native delivery all require credentials and their own gates.
pub(crate) async fn load(
    state: &AppState,
    viewer: Option<&User>,
) -> Result<SocialPolicy, ApiError> {
    if let Some(user) = viewer {
        return account(
            &mut *state.db.acquire().await?,
            &user.username,
            Some(user.uid),
        )
        .await;
    }
    let mut policy = site(state).await?;
    if !policy.guest_posts {
        return Ok(SocialPolicy {
            chronological: true,
            ..Default::default()
        });
    }
    policy.activitypub = false;
    policy.post_bookmarks = false;
    policy.post_notices = false;
    policy.post_follows = false;
    policy.social_ranking = false;
    policy.recommendations = false;
    Ok(policy)
}

/// Use immediately before exposing an existing author's post. A read of a
/// missing author never synthesizes site defaults for that username.
pub(crate) async fn author(state: &AppState, username: &str) -> Result<SocialPolicy, ApiError> {
    author_in(&mut *state.db.acquire().await?, username).await
}

pub(crate) async fn author_in(
    conn: &mut AnyConnection,
    username: &str,
) -> Result<SocialPolicy, ApiError> {
    account(conn, username, None).await
}

async fn account(
    conn: &mut AnyConnection,
    username: &str,
    expected: Option<i64>,
) -> Result<SocialPolicy, ApiError> {
    let settings = site_in(conn).await?;
    let records = access_profiles::social::accounts(conn, &[username], &settings).await?;
    let subject = records.get(username).ok_or_else(not_found)?;
    if expected.is_some_and(|uid| uid != subject.uid) {
        return Err(not_found());
    }
    resolve(&settings, subject)
}

fn resolve(
    settings: &Settings,
    subject: &access_profiles::social::SocialAccount,
) -> Result<SocialPolicy, ApiError> {
    let preferences = preferences(subject.preferences.as_deref())?;
    Ok(SocialPolicy::resolve(
        settings,
        Some(&subject.access),
        preferences,
    ))
}

/// Preference rows written by older builds and test fixtures may contain only
/// the choices they changed. Fill omitted fields from the current defaults,
/// then deserialize the complete object so unknown keys remain rejected.
fn preferences(raw: Option<&str>) -> Result<SocialPreferences, ApiError> {
    let Some(raw) = raw else {
        return Ok(SocialPreferences::default());
    };
    let mut value: serde_json::Value = serde_json::from_str(raw)
        .map_err(|_| ApiError::internal("Cannot read the social settings for this account"))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| ApiError::internal("Cannot read the social settings for this account"))?;
    let defaults =
        serde_json::to_value(SocialPreferences::default()).map_err(ApiError::internal)?;
    let default_object = defaults
        .as_object()
        .expect("preferences serialize as an object");
    for (key, default) in default_object {
        object.entry(key.clone()).or_insert_with(|| default.clone());
    }
    serde_json::from_value(value)
        .map_err(|_| ApiError::internal("Cannot read the social settings for this account"))
}

/// At most one page per request. No guest or suspended identity can acquire
/// a default policy by falling through a missing row.
pub(crate) async fn authors(
    state: &AppState,
    names: &[String],
) -> Result<HashMap<String, SocialPolicy>, ApiError> {
    if names.is_empty() {
        return Ok(HashMap::new());
    }
    if names.len() > 100 {
        return Err(ApiError::invalid(
            "Select at most 100 authors at once",
            "authors",
        ));
    }
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let mut tx = state.db.begin().await?;
    let settings = site_in(&mut tx).await?;
    let accounts = access_profiles::social::accounts(&mut tx, &names, &settings).await?;
    tx.commit().await?;
    accounts
        .into_iter()
        .map(|(name, account)| Ok((name, resolve(&settings, &account)?)))
        .collect()
}

fn direct(session: &Session) -> Result<(), ApiError> {
    if session.user.uid <= 0 || session.user.principal.grant().is_some() {
        return Err(not_found());
    }
    Ok(())
}

/// Read your profile post and feed settings
///
/// Return personal choices, active account restrictions and effective values.
/// Posting, signed-out access and delivery also check each post's audience.
/// This endpoint requires a direct signed-in account session.
#[utoipa::path(get,path="/api/v1/me/social",tag="Account", security(("bearer"=[])),
    responses(
        (status=200,description="Current social settings and effective permissions", body=SocialPolicy),
        (status=401,description="No active session",body=ApiErrorBody),
        (status=404,description="Account unavailable",body=ApiErrorBody),
        (status=429,description="Too many requests",body=ApiErrorBody)
    ))]
pub(crate) async fn social_policy(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
) -> Result<Json<SocialPolicy>, ApiError> {
    direct(&session)?;
    Ok(Json(load(&state, Some(&session.user)).await?))
}

/// Change your profile post and feed settings
///
/// Update only the supplied booleans. Enabling ActivityPub does not publish
/// anything. Publishing requires separate account consent, a public post
/// selected by its author and a fresh public visibility check. Turning off
/// ActivityPub also clears its publishing and receiving permissions.
#[utoipa::path(patch,path="/api/v1/me/social",tag="Account",security(("bearer"=[])),
    request_body=SocialPolicyPatch,
    responses(
        (status=200,description="Updated settings and effective permissions",body=SocialPolicy),
        (status=400,description="Invalid choice or feature restricted by policy",body=ApiErrorBody),
        (status=401,description="No active session",body=ApiErrorBody),
        (status=404,description="Account unavailable",body=ApiErrorBody),
        (status=429,description="Too many requests",body=ApiErrorBody)
    ))]
pub(crate) async fn update_social_policy(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Json(edit): Json<SocialPolicyPatch>,
) -> Result<Json<SocialPolicy>, ApiError> {
    direct(&session)?;
    let name = &session.user.username;
    let uid = session.user.uid;
    let mut tx = db::begin_write(&state.db).await?;
    // Serialize partial changes even for the first saved preference row.
    let sql = if db::is_sqlite(&state.db) {
        "SELECT u.uid FROM users u JOIN tokens t ON t.username=u.username WHERE u.username=$1 AND u.uid=$2 AND t.token=$3 AND t.created_at=$4"
    } else {
        "SELECT u.uid FROM users u JOIN tokens t ON t.username=u.username WHERE u.username=$1 AND u.uid=$2 AND t.token=$3 AND t.created_at=$4 FOR UPDATE OF u"
    };
    sqlx::query(sql)
        .bind(name)
        .bind(uid)
        .bind(db::secret_key(&session.token))
        .bind(session.created_at)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(not_found)?;
    let before = account(&mut tx, name, Some(uid)).await?;
    let choices = edit.apply(before.preferences, &before.allowed)?;
    if before.preferences == choices {
        tx.rollback().await?;
        return Ok(Json(before));
    }
    let json = serde_json::to_string(&choices).map_err(ApiError::internal)?;
    let result=sqlx::query(
        "INSERT INTO social_preferences (username,uid,preferences,updated_at) VALUES ($1,$2,$3,$4)
        ON CONFLICT(username) DO UPDATE SET preferences=excluded.preferences,updated_at=excluded.updated_at
        WHERE social_preferences.uid=excluded.uid")
        .bind(name).bind(uid).bind(json).bind(state.clock.unix()).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Err(not_found());
    }
    let after = account(&mut tx, name, Some(uid)).await?;
    tx.commit().await?;
    state
        .hub
        .broadcast(access_profiles::events::account(uid, name));
    Ok(Json(after))
}
