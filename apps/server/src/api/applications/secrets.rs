//! Confidential client secrets. Only a successful issue returns a credential.
use rchat_identity::codes::{SecretKind, new_secret};

use super::*;
use crate::api::reauth::{self, Purpose, ReAuthBody};

/// A handle for an active client secret. Its value cannot be read again.
#[derive(Serialize, ToSchema)]
pub struct SecretSummary {
    /// Handle for revocation. It carries no credential.
    id: String,
    /// Unix seconds when this secret was issued.
    created_at: i64,
    /// Unix seconds of the latest successful use, absent until first use.
    last_used_at: Option<i64>,
}

/// New client secret. The response is the only copy returned by the site.
#[derive(Serialize, ToSchema)]
pub struct IssuedApplicationSecret {
    /// Handle to use for revocation.
    id: String,
    /// Confidential credential. Copy it before closing this response.
    pub(super) secret: String,
}

/// Fresh proof of the owner account for issuing or revoking a secret.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct ConfirmSecret {
    /// For a backup phrase, sign application_secret with the client id as context.
    reauth: ReAuthBody,
}

pub(super) async fn list(
    conn: &mut AnyConnection,
    id: &str,
) -> Result<Vec<SecretSummary>, ApiError> {
    let rows=sqlx::query("SELECT id,created_at,last_used_at FROM application_secrets WHERE app_id=$1 AND revoked_at IS NULL ORDER BY created_at DESC,id")
        .bind(id).fetch_all(conn).await?;
    rows.into_iter()
        .map(|r| {
            Ok(SecretSummary {
                id: r.try_get("id")?,
                created_at: r.try_get("created_at")?,
                last_used_at: r.try_get("last_used_at")?,
            })
        })
        .collect()
}

pub(super) async fn issue(
    conn: &mut AnyConnection,
    app: &str,
    uid: i64,
    now: i64,
) -> Result<IssuedApplicationSecret, ApiError> {
    if list(conn, app).await?.len() >= 2 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Revoke a secret before adding another",
        ));
    }
    let issued: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM application_secrets WHERE created_by=$1 AND created_at>$2",
    )
    .bind(uid)
    .bind(now - 86400)
    .fetch_one(&mut *conn)
    .await?;
    if issued >= 10 {
        return Err(ApiError::rate(
            "You can issue ten application secrets per day",
            None,
        ));
    }
    let id = identifier("key");
    let secret = new_secret(SecretKind::ClientSecret);
    sqlx::query("INSERT INTO application_secrets(id,app_id,key,created_by,created_at) VALUES($1,$2,$3,$4,$5)")
        .bind(&id).bind(app).bind(db::secret_key(&secret)).bind(uid).bind(now).execute(&mut *conn).await?;
    audit(conn, app, uid, "secret.issued", json!({"id":id}), now).await?;
    Ok(IssuedApplicationSecret { id, secret })
}

pub(super) async fn confirm(
    state: &AppState,
    session: &Session,
    id: &str,
    proof: ReAuthBody,
) -> Result<sqlx::Transaction<'static, sqlx::Any>, ApiError> {
    enabled(state).await?;
    {
        let mut conn = state.db.acquire().await?;
        let row = member(&mut conn, id, session.user.uid).await?;
        owner(&row)?;
    }
    reauth::check(
        state,
        session,
        proof.try_into()?,
        Purpose::ApplicationSecret { id: id.to_owned() },
    )
    .await?;
    let mut tx = transaction(state, session).await?;
    let row = acquire(&mut tx, id, session.user.uid).await?;
    owner(&row)?;
    if row.try_get::<String, _>("source")? == "cimd" {
        return Err(super::conflict(
            "Applications using a metadata document do not use shared secrets",
        ));
    }
    if row.try_get::<String, _>("client_type")? != "confidential" {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "Public applications do not use secrets",
        ));
    }
    Ok(tx)
}

async fn finish(
    mut tx: sqlx::Transaction<'static, sqlx::Any>,
    state: &AppState,
    id: &str,
    uid: i64,
    change: rchat_identity::owners::Change,
) -> Result<(), ApiError> {
    proposals::revise(&mut tx, id, change, state.clock.unix()).await?;
    let mut effects = proposals::Effects::default();
    effects.tell(&mut tx, id, uid, change).await?;
    effects.finish(tx, state, id).await
}

/// Issue a new application secret
///
/// An owner may keep two active secrets during a rotation. Save the new one now.
#[utoipa::path(post,path="/api/v1/applications/{id}/secrets",tag="Applications",request_body=ConfirmSecret,params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=IssuedApplicationSecret,description="New secret, shown once"),
    (status=401,body=ApiErrorBody,description="Confirm your sign-in again"),
    (status=403,body=ApiErrorBody,description="Only an owner may issue secrets"),
    (status=404,body=ApiErrorBody,description="No such application for this account"),
    (status=409,body=ApiErrorBody,description="Two active secrets or a public application"),
    (status=429,body=ApiErrorBody,description="Daily limit reached")
),security(("bearer"=[])))]
pub(crate) async fn issue_application_secret(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(req): Json<ConfirmSecret>,
) -> Result<Private<IssuedApplicationSecret>, ApiError> {
    let mut tx = confirm(&state, &session, &id, req.reauth).await?;
    let issued = issue(&mut tx, &id, session.user.uid, state.clock.unix()).await?;
    finish(
        tx,
        &state,
        &id,
        session.user.uid,
        rchat_identity::owners::Change::SecretIssue,
    )
    .await?;
    Ok(private(issued))
}

/// Revoke an application secret
///
/// Confirm the owner account again. Revoking one secret leaves any other active secret in service.
#[utoipa::path(delete,path="/api/v1/applications/{id}/secrets/{key}",tag="Applications",request_body=ConfirmSecret,params(("id"=String,Path,description="Client identifier"),("key"=String,Path,description="Secret handle")),responses(
    (status=200,body=OkResp,description="Secret revoked"),
    (status=401,body=ApiErrorBody,description="Confirm your sign-in again"),
    (status=403,body=ApiErrorBody,description="Only an owner may revoke secrets"),
    (status=404,body=ApiErrorBody,description="No such secret")
),security(("bearer"=[])))]
pub(crate) async fn revoke_application_secret(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, key)): Path<(String, String)>,
    Json(req): Json<ConfirmSecret>,
) -> Result<Json<OkResp>, ApiError> {
    let mut tx = confirm(&state, &session, &id, req.reauth).await?;
    let now = state.clock.unix();
    let result=sqlx::query("UPDATE application_secrets SET revoked_at=$1 WHERE app_id=$2 AND id=$3 AND revoked_at IS NULL")
        .bind(now).bind(&id).bind(&key).execute(&mut *tx).await?;
    if result.rows_affected() != 1 {
        return Err(not_found());
    }
    audit(
        &mut tx,
        &id,
        session.user.uid,
        "secret.revoked",
        json!({"id":key}),
        now,
    )
    .await?;
    restores::record(
        &mut tx,
        &id,
        session.user.uid,
        now,
        restores::RemovedSetting::Secret { id: key },
    )
    .await?;
    finish(
        tx,
        &state,
        &id,
        session.user.uid,
        rchat_identity::owners::Change::SecretRevoke,
    )
    .await?;
    Ok(ok())
}
