//! The account alone can inspect what a connected application did on its behalf.
//! Reads are counts. Writes retain a bounded detail history and daily totals.
use super::*;
use axum::extract::Query;

const KEEP: i64 = 90 * 86400;

/// A write performed for the account.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct GrantWrite {
    /// Activity number used to request older writes.
    id: i64,
    /// Unix seconds of the action.
    at: i64,
    /// API action performed.
    action: String,
    /// Server, channel or conversation when applicable.
    place: Option<String>,
    /// The object acted on, when one can be linked.
    target: Option<String>,
}

/// A day's reads with one permission.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct GrantReadCount {
    /// UTC day as days since the Unix epoch.
    day: i64,
    /// Permission that allowed the reads.
    scope: String,
    /// Number of requests.
    count: i64,
}

/// Writes retained as a count after reaching a history limit.
#[derive(Serialize, ToSchema, sqlx::FromRow)]
pub struct GrantWriteCount {
    /// UTC day as days since the Unix epoch.
    day: i64,
    /// API action performed.
    action: String,
    /// Server, channel or conversation, or empty when inapplicable.
    place: String,
    /// Number of writes.
    count: i64,
}

/// Up to 90 days of activity under one application grant.
#[derive(Serialize, ToSchema)]
pub struct GrantActivity {
    /// Most recent writes first.
    writes: Vec<GrantWrite>,
    /// Request older writes with this number, when more exist.
    before: Option<i64>,
    /// Daily reads by permission, newest day first.
    reads: Vec<GrantReadCount>,
    /// Older writes grouped by day, action and place.
    write_counts: Vec<GrantWriteCount>,
    /// Start of the next page of grouped writes, if any.
    next_offset: Option<i64>,
    /// Whether the application has reached its detail limit.
    counts_only: bool,
}

#[derive(Deserialize)]
pub(crate) struct Page {
    before: Option<i64>,
    offset: Option<i64>,
}

/// See what an application did on your behalf
///
/// Returns up to 100 writes and 100 daily write counts. Use before to read
/// older writes and offset to page through counts. Only a session of the
/// person who granted access can read this history.
#[utoipa::path(get,path="/api/v1/me/grants/{id}/activity",tag="Account",params(
    ("id"=i64,Path,description="Grant number"),
    ("before"=Option<i64>,Query,description="Only writes older than this activity number"),
    ("offset"=Option<i64>,Query,description="Skip this many daily write counts")
),responses(
    (status=200,body=GrantActivity,description="Application activity"),
    (status=400,body=ApiErrorBody,description="Invalid page"),
    (status=401,body=ApiErrorBody,description="Sign in first"),
    (status=403,body=ApiErrorBody,description="A signed-in session is required"),
    (status=404,body=ApiErrorBody,description="No such grant of this account")
),security(("bearer"=[])))]
pub(crate) async fn application_activity(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    Query(page): Query<Page>,
) -> Result<Private<GrantActivity>, ApiError> {
    let offset = page.offset.unwrap_or(0);
    if offset < 0 || page.before.is_some_and(|n| n <= 0) {
        return Err(ApiError::invalid("Choose a valid activity page", "page"));
    }
    let now = state.clock.unix();
    let mut conn = state.db.acquire().await?;
    let total:i64=sqlx::query_scalar("SELECT a.activity_rows FROM grants g JOIN applications a ON a.id=g.app_id
        WHERE g.id=$1 AND g.kind='application' AND g.uid=$2 AND g.revoked_at IS NULL AND (g.expires_at IS NULL OR g.expires_at>$3) AND a.deleted_at IS NULL")
        .bind(id).bind(session.user.uid).bind(now).fetch_optional(&mut *conn).await?.ok_or_else(not_found)?;
    let mut writes:Vec<GrantWrite>=sqlx::query_as("SELECT id,at,action,place,target FROM grant_activity WHERE grant_id=$1 AND at>$2 AND id<$3 ORDER BY id DESC LIMIT 101")
        .bind(id).bind(now-KEEP).bind(page.before.unwrap_or(i64::MAX)).fetch_all(&mut *conn).await?;
    let before = if writes.len() > 100 {
        writes.truncate(100);
        writes.last().map(|entry| entry.id)
    } else {
        None
    };
    let since = (now - KEEP).div_euclid(86400);
    let reads=sqlx::query_as("SELECT day,scope,count FROM grant_reads WHERE grant_id=$1 AND day>=$2 ORDER BY day DESC,scope")
        .bind(id).bind(since).fetch_all(&mut *conn).await?;
    let mut write_counts: Vec<GrantWriteCount> = sqlx::query_as(
        "SELECT day,action,place,count FROM grant_activity_days WHERE grant_id=$1 AND day>=$2
        ORDER BY day DESC,action,place LIMIT 101 OFFSET $3",
    )
    .bind(id)
    .bind(since)
    .bind(offset)
    .fetch_all(&mut *conn)
    .await?;
    let next_offset = (write_counts.len() > 100).then(|| offset.saturating_add(100));
    write_counts.truncate(100);
    let counts_only = total.max(0) as u64 >= scopes::ACTIVITY_PER_APPLICATION;
    Ok(private(GrantActivity {
        writes,
        before,
        reads,
        write_counts,
        next_offset,
        counts_only,
    }))
}
