//! Restore exactly what an owner removed for 14 days. Restoring a secret
//! always issues a replacement. The old secret and its hash stay revoked.
use super::changes::ApplicationEdit;
use super::proposals::{Effects, revise};
use super::*;
use crate::api::reauth::ReAuthBody;
use rchat_identity::owners::{self, Application, Change, Removal};

/// A reversible change made by an owner.
#[derive(Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RemovedSetting {
    Pause,
    Scope {
        /// Permission name in the site catalog.
        scope: String,
        /// Whether the person may leave the permission unticked.
        optional: bool,
    },
    Redirect {
        /// Exact sign-in callback address.
        uri: String,
    },
    Secret {
        /// Revoked secret handle. Only a new secret can replace it.
        id: String,
    },
}

impl RemovedSetting {
    fn kind(&self) -> (Change, &'static str) {
        match self {
            Self::Pause => (Change::Pause, "pause"),
            Self::Scope { .. } => (Change::ScopeRemove, "scope"),
            Self::Redirect { .. } => (Change::RedirectRemove, "redirect"),
            Self::Secret { .. } => (Change::SecretRevoke, "secret"),
        }
    }
}

pub(super) async fn record(
    conn: &mut AnyConnection,
    id: &str,
    actor: i64,
    now: i64,
    setting: RemovedSetting,
) -> Result<(), ApiError> {
    sqlx::query(
        "INSERT INTO application_removals(app_id,change,payload,by_uid,at) VALUES($1,$2,$3,$4,$5)",
    )
    .bind(id)
    .bind(setting.kind().1)
    .bind(serde_json::to_string(&setting).map_err(ApiError::internal)?)
    .bind(actor)
    .bind(now)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) async fn retire(
    conn: &mut AnyConnection,
    id: &str,
    now: i64,
    setting: &RemovedSetting,
) -> Result<(), ApiError> {
    sqlx::query("UPDATE application_removals SET restored_at=$1 WHERE app_id=$2 AND payload=$3 AND restored_at IS NULL")
        .bind(now).bind(id).bind(serde_json::to_string(setting).map_err(ApiError::internal)?).execute(conn).await?;
    Ok(())
}

/// A rollback available to an active owner.
#[derive(Serialize, ToSchema)]
pub struct ApplicationRemoval {
    /// Removal id to use for a single restoration.
    id: i64,
    /// The exact setting that can be restored.
    removed: RemovedSetting,
    /// Account id of the owner who removed this setting.
    by_uid: i64,
    /// Unix seconds when this change was made.
    at: i64,
    /// Unix seconds after which this change cannot be reversed directly.
    expires_at: i64,
}

/// List settings an owner can still restore
///
/// An owner can restore each removal once for up to 14 days. The original secret value is never available.
#[utoipa::path(get,path="/api/v1/applications/{id}/removals",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=Vec<ApplicationRemoval>,description="Recently removed settings"),
    (status=403,body=ApiErrorBody,description="Only owners may restore settings"),
    (status=404,body=ApiErrorBody,description="No such application for this account")
),security(("bearer"=[])))]
pub(crate) async fn application_removals(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<Vec<ApplicationRemoval>>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    owner(&member(&mut conn, &id, session.user.uid).await?)?;
    let rows=sqlx::query("SELECT id,payload,by_uid,at FROM application_removals WHERE app_id=$1 AND restored_at IS NULL AND at>$2 ORDER BY id DESC")
        .bind(&id).bind(state.clock.unix()-owners::RESTORE_SECS).fetch_all(&mut *conn).await?;
    let mut removals = Vec::new();
    for row in rows {
        let at: i64 = row.try_get("at")?;
        removals.push(ApplicationRemoval {
            id: row.try_get("id")?,
            removed: serde_json::from_str(&row.try_get::<String, _>("payload")?)
                .map_err(ApiError::internal)?,
            by_uid: row.try_get("by_uid")?,
            at,
            expires_at: at + owners::RESTORE_SECS,
        });
    }
    Ok(private(removals))
}

/// A restoration request. Only replacement secrets need new proof.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct RestoreApplication {
    /// Required only to issue a replacement secret.
    reauth: Option<ReAuthBody>,
}

/// Result of restoring a removed setting or replacing a secret.
#[derive(Serialize, ToSchema)]
pub struct RestoredApplication {
    /// The new credential, shown only once, only when replacing a secret.
    replacement: Option<secrets::IssuedApplicationSecret>,
}

/// Restore a setting removed in the last 14 days
///
/// Restoring a secret requires a fresh sign-in proof and returns a replacement credential once.
#[utoipa::path(post,path="/api/v1/applications/{id}/removals/{key}/restore",tag="Applications",request_body=RestoreApplication,params(("id"=String,Path,description="Client identifier"),("key"=i64,Path,description="Removal id")),responses(
    (status=200,body=RestoredApplication,description="Restored, with a new credential if requested"),
    (status=401,body=ApiErrorBody,description="Confirm your sign-in to issue a replacement secret"),
    (status=403,body=ApiErrorBody,description="Only owners may restore settings"),
    (status=404,body=ApiErrorBody,description="No such recent removal"),
    (status=409,body=ApiErrorBody,description="The setting can no longer be restored")
),security(("bearer"=[])))]
pub(crate) async fn restore_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path((id, key)): Path<(String, i64)>,
    Json(request): Json<RestoreApplication>,
) -> Result<Private<RestoredApplication>, ApiError> {
    enabled(&state).await?;
    let uid = session.user.uid;
    let now = state.clock.unix();
    let confirmed = request.reauth.is_some();
    let mut tx = match request.reauth {
        Some(proof) => secrets::confirm(&state, &session, &id, proof).await?,
        None => transaction(&state, &session).await?,
    };
    let row = acquire(&mut tx, &id, uid).await?;
    owner(&row)?;
    let removed=sqlx::query("UPDATE application_removals SET restored_at=$1 WHERE app_id=$2 AND id=$3 AND restored_at IS NULL AND at>$4 RETURNING payload,by_uid,at")
        .bind(now).bind(&id).bind(key).bind(now-owners::RESTORE_SECS).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let setting: RemovedSetting = serde_json::from_str(&removed.try_get::<String, _>("payload")?)
        .map_err(ApiError::internal)?;
    let info = Removal {
        change: setting.kind().0,
        by: removed.try_get("by_uid")?,
        at: removed.try_get("at")?,
    };
    let people = members::roster(&mut tx, &id).await?;
    Application::new(&people)
        .can_restore(uid, &info, now)
        .map_err(|e| conflict(e.text()))?;
    let edit = match setting {
        RemovedSetting::Redirect { uri } => Some(ApplicationEdit::AddRedirect { uri }),
        RemovedSetting::Scope { scope, optional } => {
            Some(ApplicationEdit::AddScope { scope, optional })
        }
        RemovedSetting::Pause => Some(ApplicationEdit::Resume),
        RemovedSetting::Secret { .. } if !confirmed => return Err(crate::api::unauthorized()),
        RemovedSetting::Secret { .. } => None,
    };
    let replacement = if let Some(edit) = edit {
        edit.apply(&mut tx, &row, uid, now).await?;
        revise(&mut tx, &id, edit.kind(), now).await?;
        None
    } else {
        revise(&mut tx, &id, Change::SecretIssue, now).await?;
        Some(secrets::issue(&mut tx, &id, uid, now).await?)
    };
    audit(&mut tx, &id, uid, "restore", json!({"id":key}), now).await?;
    let mut effects = Effects::default();
    effects.tell(&mut tx, &id, uid, Change::Restore).await?;
    effects.finish(tx, &state, &id).await?;
    Ok(private(RestoredApplication { replacement }))
}
