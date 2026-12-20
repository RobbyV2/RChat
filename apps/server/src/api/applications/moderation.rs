//! Only signed-in site administrators may moderate applications. Owners see
//! decisions made by the site. Staff identities stay in the instance audit.
use super::*;
use crate::api::{
    admin::SiteAdmin,
    instance_audit,
    notices::{self, NewNotice, NoticeKind},
    oauth::admin_scope,
};

#[cfg(test)]
mod tests;

/// Status of this application's request for administrative access.
#[derive(Serialize, ToSchema)]
pub struct ApplicationAdminRequest {
    /// One of none, pending, approved, declined or withdrawn.
    status: String,
}

async fn request_status(
    conn: &mut AnyConnection,
    app: &AnyRow,
) -> Result<ApplicationAdminRequest, ApiError> {
    let status = if app.try_get::<i64, _>("may_ask_admin")? == 1 {
        "approved".to_owned()
    } else {
        sqlx::query_scalar(
            "SELECT status FROM application_admin_requests WHERE app_id=$1 AND identity_rev=$2",
        )
        .bind(app.try_get::<String, _>("id")?)
        .bind(app.try_get::<i64, _>("identity_rev")?)
        .fetch_optional(conn)
        .await?
        .unwrap_or_else(|| "none".to_owned())
    };
    Ok(ApplicationAdminRequest { status })
}

/// Check the site's answer to an administration request
///
/// The answer is shared by all active owners. It contains no reviewer or timestamps.
#[utoipa::path(get,path="/api/v1/applications/{id}/admin_request",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationAdminRequest,description="Current request status"),
    (status=403,body=ApiErrorBody,description="Only owners may check this request"),
    (status=404,body=ApiErrorBody,description="Application unavailable")
),security(("bearer"=[])))]
pub(crate) async fn application_admin_request(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationAdminRequest>, ApiError> {
    enabled(&state).await?;
    let mut conn = state.db.acquire().await?;
    let row = member(&mut conn, &id, session.user.uid).await?;
    owner(&row)?;
    Ok(private(request_status(&mut conn, &row).await?))
}

/// Ask the site to review a request for administration
///
/// An owner may submit one request for the current application identity.
/// An approval only allows the application to ask for this optional permission.
#[utoipa::path(post,path="/api/v1/applications/{id}/admin_request",tag="Applications",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationAdminRequest,description="Current request status"),
    (status=403,body=ApiErrorBody,description="Only owners may request review"),
    (status=404,body=ApiErrorBody,description="Application unavailable"),
    (status=409,body=ApiErrorBody,description="Application paused"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn request_application_admin(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationAdminRequest>, ApiError> {
    enabled(&state).await?;
    let mut tx = transaction(&state, &session).await?;
    let row = acquire(&mut tx, &id, session.user.uid).await?;
    owner(&row)?;
    if row.try_get::<Option<i64>, _>("paused_at")?.is_some() {
        return Err(conflict("Resume the application before requesting review"));
    }
    let current = request_status(&mut tx, &row).await?;
    if matches!(current.status.as_str(), "pending" | "approved") {
        return Ok(private(current));
    }
    let now = state.clock.unix();
    sqlx::query("INSERT INTO application_admin_requests(app_id,status,requested_at,identity_rev)
        VALUES($1,'pending',$2,$3) ON CONFLICT(app_id) DO UPDATE SET status='pending',requested_at=$2,identity_rev=$3,answered_at=NULL")
        .bind(&id).bind(now).bind(row.try_get::<i64,_>("identity_rev")?).execute(&mut *tx).await?;
    audit(
        &mut tx,
        &id,
        session.user.uid,
        "admin.request",
        json!({}),
        now,
    )
    .await?;
    proposals::Effects::default()
        .finish(tx, &state, &id)
        .await?;
    Ok(private(ApplicationAdminRequest {
        status: "pending".into(),
    }))
}

/// One person or server with ownership of an application.
#[derive(Serialize, ToSchema)]
pub struct ApplicationOwner {
    /// Stable account number.
    uid: i64,
    /// Current account name, absent after deletion.
    username: Option<String>,
    /// Server key for a seat, otherwise empty.
    seat: String,
    /// Active, inactive, invited or lapsed.
    state: String,
}

/// Review details without exposing credentials or individual grants.
#[derive(Serialize, ToSchema)]
pub struct ApplicationReview {
    /// Application identity, verification and current administration request.
    application: admin_scope::AdminApplication,
    /// Current owners, including inactive and lapsed people.
    owners: Vec<ApplicationOwner>,
    /// How the application was registered.
    source: String,
    /// OAuth or proxy.
    kind: String,
    /// Source of a pause, if any.
    paused_by: Option<String>,
    /// Permissions the application may request.
    scopes: Vec<String>,
    /// Permissions turned off by this site.
    scopes_off: Vec<String>,
    /// Registered destinations for sign-in.
    redirect_uris: Vec<String>,
    /// Most recent use of a live grant, in Unix seconds.
    last_used_at: Option<i64>,
    /// Number of reports in the instance queue about this application.
    reports: i64,
    /// Recent application changes without secrets.
    audit: Vec<ApplicationAuditEntry>,
}

/// Review a registered application
///
/// Site administrators can see owners, permissions, usage and recent changes.
#[utoipa::path(get,path="/api/v1/admin/applications/{id}",tag="Admin",params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=ApplicationReview,description="Current details of this application"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=404,body=ApiErrorBody,description="Application unavailable")
),security(("bearer"=[])))]
pub(crate) async fn admin_review_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
) -> Result<Private<ApplicationReview>, ApiError> {
    SiteAdmin::of(session.user)?;
    let mut conn = state.db.acquire().await?;
    let row=sqlx::query("SELECT a.kind,a.source,a.paused_by,a.scopes,a.scopes_off,a.redirect_uris,
      a.id,a.name,a.may_ask_admin,a.paused_at,a.verified_at,
      CAST(CASE WHEN EXISTS (SELECT 1 FROM application_admin_requests r WHERE r.app_id=a.id AND r.identity_rev=a.identity_rev AND r.status='pending') THEN 1 ELSE 0 END AS BIGINT) AS admin_requested,
      (SELECT COUNT(*) FROM grants WHERE app_id=a.id AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$2)) AS grants,
      (SELECT MAX(last_used_at) FROM grants WHERE app_id=a.id AND revoked_at IS NULL AND (expires_at IS NULL OR expires_at>$2)) AS last_used_at,
      (SELECT COUNT(*) FROM reports WHERE kind='instance' AND application_id=a.id) AS reports
      FROM applications a WHERE a.id=$1 AND a.deleted_at IS NULL")
      .bind(&id).bind(state.clock.unix()).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    let rows=sqlx::query("SELECT m.uid,m.state,m.seat,u.username FROM application_members m LEFT JOIN users u ON u.uid=m.uid
      WHERE m.app_id=$1 AND m.role='owner' ORDER BY m.seat,m.uid").bind(&id).fetch_all(&mut *conn).await?;
    let mut owners = Vec::with_capacity(rows.len());
    for r in rows {
        owners.push(ApplicationOwner {
            uid: r.try_get("uid")?,
            username: r.try_get("username")?,
            seat: r.try_get("seat")?,
            state: r.try_get("state")?,
        });
    }
    if let Some(seat) = sqlx::query_scalar::<_, String>(
        "SELECT server FROM application_seats WHERE app_id=$1 AND accepted_at IS NOT NULL",
    )
    .bind(&id)
    .fetch_optional(&mut *conn)
    .await?
    {
        owners.push(ApplicationOwner {
            uid: 0,
            seat,
            username: None,
            state: "active".into(),
        });
    }
    Ok(private(ApplicationReview {
        application: admin_scope::summary(&row)?,
        owners,
        source: row.try_get("source")?,
        kind: row.try_get("kind")?,
        paused_by: row.try_get("paused_by")?,
        scopes: serde_json::from_str(&row.try_get::<String, _>("scopes")?)
            .map_err(ApiError::internal)?,
        scopes_off: serde_json::from_str(&row.try_get::<String, _>("scopes_off")?)
            .map_err(ApiError::internal)?,
        redirect_uris: serde_json::from_str(&row.try_get::<String, _>("redirect_uris")?)
            .map_err(ApiError::internal)?,
        last_used_at: row.try_get("last_used_at")?,
        reports: row.try_get("reports")?,
        audit: audit_entries(&mut conn, &id).await?,
    }))
}

/// One decision by a site administrator.
#[derive(Deserialize, Serialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ModerateApplication {
    Pause,
    Resume,
    Verify,
    Unverify,
    AssignOwner {
        /// Existing account name.
        username: String,
    },
    RemoveLapsedOwner {
        /// Account number from the current list of lapsed owners.
        uid: i64,
    },
    Permission {
        /// Permission in the application catalog.
        scope: String,
        /// False removes this permission from all current grants.
        enabled: bool,
    },
    Delete,
}

async fn ownership_changed(conn: &mut AnyConnection, id: &str, now: i64) -> Result<(), ApiError> {
    sqlx::query("UPDATE applications SET verified_at=NULL,owners_active_since=$2,identity_rev=identity_rev+1,
        orphaned_at=CASE WHEN EXISTS (SELECT 1 FROM application_members WHERE app_id=$1 AND role='owner' AND state='active' AND seat='')
          THEN NULL ELSE COALESCE(orphaned_at,$2) END WHERE id=$1")
        .bind(id).bind(now).execute(&mut *conn).await?;
    sqlx::query("UPDATE applications SET paused_at=NULL,paused_by=NULL WHERE id=$1 AND paused_by='orphan' AND orphaned_at IS NULL")
        .bind(id).execute(&mut *conn).await?;
    sqlx::query("UPDATE application_proposals SET status='stale',closed_at=$2 WHERE app_id=$1 AND status='open'")
        .bind(id).bind(now).execute(conn).await?;
    Ok(())
}

async fn assign(
    conn: &mut AnyConnection,
    state: &AppState,
    id: &str,
    username: &str,
    now: i64,
) -> Result<(), ApiError> {
    let uid:i64=sqlx::query_scalar("UPDATE users SET username=username WHERE username=$1 AND suspended_at IS NULL AND password_hash<>'!purging' RETURNING uid")
        .bind(username.trim().to_lowercase()).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    members::ownership_limit(conn, uid, state.limits.applications_per_account).await?;
    let count:i64=sqlx::query_scalar("SELECT COUNT(*) FROM application_members WHERE app_id=$1 AND seat='' AND role='owner' AND uid<>$2")
        .bind(id).bind(uid).fetch_one(&mut *conn).await?;
    if count >= rchat_identity::owners::OWNERS_MAX as i64 {
        return Err(conflict("There are no more places for owners"));
    }
    let result = sqlx::query(
        "INSERT INTO application_members(app_id,uid,role,state,added_at)
         VALUES($1,$2,'owner','active',$3)
         ON CONFLICT(app_id,uid,seat) DO UPDATE SET role='owner', state='active', added_at=$3,
         added_by=NULL, expires_at=NULL, inactive_since=NULL
         WHERE application_members.role<>'owner' OR application_members.state='invited'",
    )
    .bind(id)
    .bind(uid)
    .bind(now)
    .execute(&mut *conn)
    .await?;
    if result.rows_affected() != 1 {
        return Err(conflict("This account is already an owner"));
    }
    ownership_changed(conn, id, now).await
}

async fn permission(
    conn: &mut AnyConnection,
    id: &str,
    scope: &str,
    enabled: bool,
    now: i64,
) -> Result<(), ApiError> {
    if rchat_identity::scopes::scope_def(scope).is_none() || matches!(scope, "openid" | "profile") {
        return Err(ApiError::invalid(
            "Choose a permission that can be turned off",
            "scope",
        ));
    }
    let raw: String = sqlx::query_scalar("SELECT scopes_off FROM applications WHERE id=$1")
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
    let mut disabled = settings::list(raw)?;
    disabled.retain(|s| s != scope);
    if !enabled {
        disabled.push(scope.into());
        disabled.sort();
        changes::narrow_grants(conn, id, scope, now).await?;
    }
    sqlx::query("UPDATE applications SET scopes_off=$1 WHERE id=$2")
        .bind(json!(disabled).to_string())
        .bind(id)
        .execute(conn)
        .await?;
    Ok(())
}

/// Moderate an application
///
/// Only a site administrator can lift a site pause or turn permissions back on.
/// Restoring a permission never changes any existing grant.
#[utoipa::path(post,path="/api/v1/admin/applications/{id}/moderate",tag="Admin",request_body=ModerateApplication,params(("id"=String,Path,description="Client identifier")),responses(
    (status=200,body=OkResp,description="Decision applied"),
    (status=400,body=ApiErrorBody,description="Invalid permission or account"),
    (status=401,body=ApiErrorBody,description="Sign in with a session"),
    (status=403,body=ApiErrorBody,description="Account ownership limit reached"),
    (status=404,body=ApiErrorBody,description="Application or account unavailable"),
    (status=409,body=ApiErrorBody,description="Review the current state first"),
    (status=429,body=ApiErrorBody,description="Too many requests")
),security(("bearer"=[])))]
pub(crate) async fn admin_moderate_application(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<String>,
    Json(decision): Json<ModerateApplication>,
) -> Result<Json<OkResp>, ApiError> {
    SiteAdmin::of(session.user.clone())?;
    let mut tx = transaction(&state, &session).await?;
    if !admin_scope::is_admin(&mut tx, session.user.uid).await? {
        return Err(not_found());
    }
    lock(&mut tx, &id).await?;
    let now = state.clock.unix();
    let mut effects = proposals::Effects::default();
    if matches!(
        decision,
        ModerateApplication::Pause
            | ModerateApplication::Delete
            | ModerateApplication::Permission { enabled: false, .. }
    ) {
        effects.recheck(&mut tx, &id).await?;
    }
    let mut notice = None;
    match &decision {
        ModerateApplication::Pause => {
            crate::e2ee::application::disable(&mut tx, Some(&id), None, now).await?;
            sqlx::query("UPDATE applications SET paused_at=$1,paused_by='site' WHERE id=$2")
                .bind(now)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
        }
        ModerateApplication::Resume => {
            let result=sqlx::query("UPDATE applications SET paused_at=NULL,paused_by=NULL WHERE id=$1 AND paused_by='site' AND orphaned_at IS NULL")
                .bind(&id).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(conflict(
                    "Only a site pause on an application with owners can be lifted here",
                ));
            }
        }
        ModerateApplication::Verify | ModerateApplication::Unverify => {
            let at = matches!(decision, ModerateApplication::Verify).then_some(now);
            sqlx::query("UPDATE applications SET verified_at=$1 WHERE id=$2")
                .bind(at)
                .bind(&id)
                .execute(&mut *tx)
                .await?;
        }
        ModerateApplication::AssignOwner { username } => {
            assign(&mut tx, &state, &id, username, now).await?;
        }
        ModerateApplication::RemoveLapsedOwner { uid } => {
            let changed=sqlx::query("DELETE FROM application_members WHERE app_id=$1 AND uid=$2 AND role='owner' AND seat='' AND state='lapsed'")
                .bind(&id).bind(uid).execute(&mut *tx).await?;
            if changed.rows_affected() != 1 {
                return Err(conflict("Only a lapsed owner can be removed here"));
            }
            ownership_changed(&mut tx, &id, now).await?;
            let account:Option<(String,String)>=sqlx::query_as("SELECT u.username,a.name FROM users u JOIN applications a ON a.id=$1 WHERE u.uid=$2")
                .bind(&id).bind(uid).fetch_optional(&mut *tx).await?;
            if let Some((username, name)) = account {
                let message=notices::insert(&mut tx,&NewNotice{username:&username,server:None,channel_id:None,kind:NoticeKind::Security,
                    text:&format!("The site removed you as an inactive owner of the application \"{name}\"."),jump:None}).await?;
                notice = Some((username, message));
            }
        }
        ModerateApplication::Permission { scope, enabled } => {
            permission(&mut tx, &id, scope, *enabled, now).await?;
        }
        ModerateApplication::Delete => changes::delete(&mut tx, &id, now).await?,
    }
    sqlx::query("UPDATE applications SET rev=rev+1,updated_at=$2 WHERE id=$1")
        .bind(&id)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    let detail = json!(decision);
    let action = detail["action"].as_str().ok_or_else(not_found)?;
    sqlx::query("INSERT INTO application_audit(app_id,at,action,detail) VALUES($1,$2,$3,$4)")
        .bind(&id)
        .bind(now)
        .bind(format!("site.{action}"))
        .bind(detail.to_string())
        .execute(&mut *tx)
        .await?;
    instance_audit::record_in(
        &mut tx,
        &session.user.username,
        "application.moderate",
        Some(&id),
        detail,
        now,
    )
    .await?;
    effects.finish(tx, &state, &id).await?;
    if let Some((username, message)) = notice {
        notices::announce(&state, &username, message);
    }
    Ok(ok())
}
