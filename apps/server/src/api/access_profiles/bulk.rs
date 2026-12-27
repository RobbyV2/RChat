//! Select the members of a move once, by stable UID. Jobs advance under the same
//! lock as single-account changes, so later assignments take precedence.
use super::*;
use crate::api::{cursor_int, decode_cursor, encode_cursor, error::Cap, instance_audit};

/// A committed chunk has at most one change per account per server. Only
/// replicas need the names to update voice and presence. Clients get the key.
pub(super) fn members_changed(
    server: String,
    joined: Vec<String>,
    left: Vec<String>,
) -> crate::ws::WsEvent {
    const _: () = assert!(rchat_access_policy::decide::CHUNK <= 200);
    crate::ws::WsEvent::MembersChanged {
        server,
        joined: joined.try_into().expect("one join per account in a chunk"),
        left: left.try_into().expect("one leave per account in a chunk"),
    }
}

#[derive(Deserialize, IntoParams)]
pub struct ProfileMemberQuery {
    /// Omit for the first page. Use the previous page's `next` value to continue.
    cursor: Option<String>,
}

/// An account currently assigned to the requested profile.
#[derive(Serialize, ToSchema)]
pub struct AccessProfileMember {
    /// Stable account identifier. A new account that reuses this name gets a new ID.
    uid: i64,
    /// Current local username, suitable for selecting the account in a move.
    username: String,
}

/// A page of accounts assigned to one access profile.
#[derive(Serialize, ToSchema)]
pub struct AccessProfileMembers {
    /// Up to 50 accounts, in ascending order of account ID.
    items: Vec<AccessProfileMember>,
    /// Opaque cursor for the next page, or null at the end of the list.
    next: Option<String>,
}

/// List up to 50 accounts assigned to the profile.
///
/// The Default profile includes accounts without an explicit assignment.
/// Supply the returned `next` cursor to continue through the same profile.
#[utoipa::path(get,path="/api/v1/admin/profiles/{id}/members",tag="Admin",params(("id"=i64,Path,description="Profile identifier"),ProfileMemberQuery),responses((status=200,description="Profile members",body=AccessProfileMembers),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_members(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Query(query): Query<ProfileMemberQuery>,
) -> Result<Json<AccessProfileMembers>, ApiError> {
    SiteAdmin::of(user)?;
    let after = match query.cursor {
        Some(raw) => cursor_int(&decode_cursor(&raw, 1)?[0])?,
        None => 0,
    };
    let default = sqlx::query_scalar::<_, i64>("SELECT is_default FROM profiles WHERE id=$1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or_else(not_found)?;
    let rows = sqlx::query_as::<_, (i64, String)>(
        "SELECT uid,username FROM users WHERE uid>$1 AND password_hash<>'!purging'
         AND (profile_id=$2 OR ($3=1 AND profile_id IS NULL)) ORDER BY uid LIMIT 51",
    )
    .bind(after)
    .bind(id)
    .bind(default)
    .fetch_all(&state.db)
    .await?;
    let next = (rows.len() > 50).then(|| encode_cursor(&[&rows[49].0.to_string()]));
    let items = rows
        .into_iter()
        .take(50)
        .map(|(uid, username)| AccessProfileMember { uid, username })
        .collect();
    Ok(Json(AccessProfileMembers { items, next }))
}

/// A bulk move to the profile in the request path. Choose exactly one of
/// `usernames`, `from_profile` or `from_code`.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct AccessProfileMove {
    /// Select 1 to 500 local usernames. All names must exist. Repeated names count once.
    usernames: Option<Vec<String>>,
    /// Select accounts assigned to this profile ID when the move is queued.
    from_profile: Option<i64>,
    /// Select accounts that registered with this registration code ID.
    from_code: Option<i64>,
    /// Keep existing memberships outside the new allowlist. Defaults to false.
    /// Automatic joins still apply when this is true.
    #[serde(default)]
    keep_current: bool,
}

/// Progress of a background profile move or membership update.
#[derive(Serialize, ToSchema)]
pub struct AccessProfileJob {
    /// Job ID for progress, pause and resume requests.
    id: i64,
    /// Current state, one of `running`, `paused`, `done` or `failed`.
    status: String,
    /// Number of accounts selected when the job was queued.
    total: i64,
    /// Accounts processed in committed batches, including skipped assignments.
    done: i64,
    /// Skipped assignments and membership changes. One account can contribute several skips.
    skipped: i64,
    /// Summary of skipped changes by reason, a failure explanation, or null.
    note: Option<String>,
}

impl AccessProfileJob {
    fn read(row: sqlx::any::AnyRow) -> sqlx::Result<Self> {
        Ok(Self {
            id: row.try_get(0)?,
            status: row.try_get(1)?,
            total: row.try_get(2)?,
            done: row.try_get(3)?,
            skipped: row.try_get(4)?,
            note: row
                .try_get::<Option<String>, _>(5)?
                .map(jobs::Skips::summary),
        })
    }
}

async fn job(conn: &mut AnyConnection, id: i64) -> Result<AccessProfileJob, ApiError> {
    let row = sqlx::query("SELECT id,status,total,done,skipped,note FROM profile_jobs WHERE id=$1")
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?
        .ok_or_else(not_found)?;
    Ok(AccessProfileJob::read(row)?)
}

pub(super) async fn check_capacity(conn: &mut AnyConnection) -> Result<(), ApiError> {
    let running =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM profile_jobs WHERE status='running'")
            .fetch_one(&mut *conn)
            .await?;
    if running >= 10 {
        return Err(ApiError::capacity(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many moves are running. Try again when one finishes.",
            Cap::ProfileJobs,
            Some(10),
        ));
    }
    Ok(())
}

/// Move accounts selected by username, current profile or registration code.
///
/// The job records account IDs and policy revisions when queued. It skips site
/// administrators, file-managed accounts and accounts with newer assignments.
/// An empty selection is rejected. At most ten profile jobs can run at once.
#[utoipa::path(post,path="/api/v1/admin/profiles/{id}/members",tag="Admin",params(("id"=i64,Path,description="Destination profile")),request_body=AccessProfileMove,responses((status=200,description="Queued move",body=AccessProfileJob),(status=400,description="Invalid selection",body=ApiErrorBody),(status=429,description="Too many moves",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_move(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
    Json(req): Json<AccessProfileMove>,
) -> Result<Json<AccessProfileJob>, ApiError> {
    SiteAdmin::of(user.clone())?;
    let mut tx = editor::begin(&state, &user).await?;
    assignable(&mut tx, Some(id)).await?;
    check_capacity(&mut tx).await?;
    let now = state.clock.unix();
    let job_id = sqlx::query_scalar::<_, i64>(
        "INSERT INTO profile_jobs(target_profile,kind,keep_current,actor,created_at)
        VALUES($1,'move',$2,$3,$4) RETURNING id",
    )
    .bind(id)
    .bind(i64::from(req.keep_current))
    .bind(&user.username)
    .bind(now)
    .fetch_one(&mut *tx)
    .await?;

    const SELECT: &str = "INSERT INTO profile_job_targets(job_id,uid,policy_rev)
        SELECT $1,uid,policy_rev FROM users WHERE password_hash<>'!purging' AND ";
    let total = match (req.usernames, req.from_profile, req.from_code) {
        (Some(raw), None, None) if (1..=500).contains(&raw.len()) => {
            let names = raw
                .into_iter()
                .map(|s| s.trim().to_lowercase())
                .collect::<BTreeSet<_>>();
            let sql = format!(
                "{SELECT}username IN ({})",
                crate::api::placeholders(2, names.len())
            );
            let mut query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(job_id);
            for name in &names {
                query = query.bind(name);
            }
            let count = query.execute(&mut *tx).await?.rows_affected();
            if count != names.len() as u64 {
                return Err(ApiError::invalid(
                    "One or more usernames could not be found.",
                    "usernames",
                ));
            }
            count
        }
        (None, Some(source), None) => {
            let sql = format!(
                "{SELECT}(profile_id=$2 OR (profile_id IS NULL AND EXISTS(
                SELECT 1 FROM profiles p WHERE p.id=$2 AND p.is_default=1)))"
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(job_id)
                .bind(source)
                .execute(&mut *tx)
                .await?
                .rows_affected()
        }
        (None, None, Some(code)) => {
            let sql = format!("{SELECT}registered_with=$2");
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(job_id)
                .bind(code)
                .execute(&mut *tx)
                .await?
                .rows_affected()
        }
        _ => {
            return Err(ApiError::invalid(
                "Choose 1 to 500 usernames, one profile or one registration code.",
                "usernames",
            ));
        }
    };
    if total == 0 {
        return Err(ApiError::invalid(
            "No accounts match this selection.",
            "usernames",
        ));
    }
    sqlx::query("UPDATE profile_jobs SET total=$2 WHERE id=$1")
        .bind(job_id)
        .bind(total as i64)
        .execute(&mut *tx)
        .await?;
    instance_audit::record_in(
        &mut tx,
        &user.username,
        "profile.move",
        None,
        json!({"job":job_id,"to":id,"total":total,"keep_current":req.keep_current}),
        now,
    )
    .await?;
    let out = job(&mut tx, job_id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Read the most recent moves and profile applications, active jobs first.
///
/// Returns up to 50 jobs. Running and paused jobs come before completed and failed
/// jobs. Each group is ordered by descending job ID.
#[utoipa::path(get,path="/api/v1/admin/profiles/jobs",tag="Admin",responses((status=200,description="Recent jobs",body=[AccessProfileJob]),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_jobs(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Json<Vec<AccessProfileJob>>, ApiError> {
    SiteAdmin::of(user)?;
    let rows = sqlx::query(
        "SELECT id,status,total,done,skipped,note FROM profile_jobs
        ORDER BY CASE WHEN status IN ('paused','running') THEN 0 ELSE 1 END,id DESC LIMIT 50",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(AccessProfileJob::read)
            .collect::<sqlx::Result<_>>()?,
    ))
}

/// Read progress of a profile job.
///
/// Poll this endpoint with the ID returned when the job was queued. Check `status`
/// for completion and `note` for any skipped changes or a failure explanation.
#[utoipa::path(get,path="/api/v1/admin/profiles/jobs/{id}",tag="Admin",params(("id"=i64,Path,description="Job identifier")),responses((status=200,description="Job progress",body=AccessProfileJob),(status=404,description="Not found",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_job(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfileJob>, ApiError> {
    SiteAdmin::of(user)?;
    Ok(Json(job(&mut *state.db.acquire().await?, id).await?))
}

async fn pause(
    state: AppState,
    user: db::User,
    id: i64,
    paused: bool,
) -> Result<Json<AccessProfileJob>, ApiError> {
    SiteAdmin::of(user.clone())?;
    let mut tx = editor::begin(&state, &user).await?;
    let current = job(&mut tx, id).await?;
    if !matches!(current.status.as_str(), "paused" | "running") {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "This job has finished.",
        ));
    }
    if (current.status == "paused") == paused {
        return Ok(Json(current));
    }
    if !paused {
        check_capacity(&mut tx).await?;
    }
    sqlx::query("UPDATE profile_jobs SET status=$2 WHERE id=$1")
        .bind(id)
        .bind(if paused { "paused" } else { "running" })
        .execute(&mut *tx)
        .await?;
    instance_audit::record_in(
        &mut tx,
        &user.username,
        if paused {
            "profile.pause"
        } else {
            "profile.resume"
        },
        None,
        json!({"job":id}),
        state.clock.unix(),
    )
    .await?;
    let out = job(&mut tx, id).await?;
    tx.commit().await?;
    Ok(Json(out))
}

/// Pause before the next chunk.
///
/// Already committed assignments and memberships remain in effect. Pausing a
/// paused job returns its current state. A finished job returns a conflict.
#[utoipa::path(post,path="/api/v1/admin/profiles/jobs/{id}/pause",tag="Admin",params(("id"=i64,Path,description="Job identifier")),responses((status=200,description="Paused",body=AccessProfileJob),(status=409,description="Already finished",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_pause(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfileJob>, ApiError> {
    pause(state, user, id, true).await
}

/// Resume a paused job at the last committed cursor.
///
/// Committed batches are preserved. A running job returns its current state.
/// If ten jobs are already running, wait for a slot before trying again.
#[utoipa::path(post,path="/api/v1/admin/profiles/jobs/{id}/resume",tag="Admin",params(("id"=i64,Path,description="Job identifier")),responses((status=200,description="Running",body=AccessProfileJob),(status=409,description="Already finished",body=ApiErrorBody),(status=429,description="Too many moves",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_profile_resume(
    State(state): State<AppState>,
    Authed(user): Authed,
    Path(id): Path<i64>,
) -> Result<Json<AccessProfileJob>, ApiError> {
    pause(state, user, id, false).await
}
