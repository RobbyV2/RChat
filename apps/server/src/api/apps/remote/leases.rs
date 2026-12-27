//! A session row is also the durable revocation job. Withdrawal erases the
//! lease immediately. No installation foreign key can discard an unacknowledged
//! callback when a server or app is removed.
use super::{
    Actor, AnyConnection, ApiError, App, AppState, Origin, Row, Settings, db, enabled, home,
    not_found, permit,
};
use crate::api::{SettingsExt as _, sealed};
use axum::http::StatusCode;
use futures_util::{StreamExt, stream};
use rchat_fed::call::Ports;

const LEASE_MS: i64 = 300_000;
// Longer than the signed call replay window. A subsequent authenticated
// request needs a fresh nonce, even after expiry or an acknowledged revoke.
const TOMBSTONE_MS: i64 = 86_400_000;
const MAX_APP: i64 = 256;
const MAX_MEMBER: i64 = 8;
const PURPOSE: &str = "app-remote-lease-v1";

pub(super) fn nonce(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn random() -> Result<String, ApiError> {
    Ok(hex::encode(
        rchat_crypto::random::array::<32>().map_err(ApiError::internal)?,
    ))
}

pub(super) async fn verify(
    conn: &mut AnyConnection,
    app: &App,
    peer: &Origin,
    instance: &str,
    actor: &Actor,
    session: &str,
    lease: Option<&str>,
) -> Result<(), ApiError> {
    if !actor.remote
        || actor.owner
        || actor.manager
        || actor.link.is_some()
        || actor.record.is_some()
        || !nonce(session)
        || !permit::qualified(&actor.name, peer)
        || !permit::instance_id(instance)
    {
        return Err(not_found());
    }
    let Some(lease) = lease else {
        // Open is read-only. The initial Subscribe inserts the nonce once.
        if sqlx::query("SELECT 1 FROM app_remote_sessions WHERE session=$1")
            .bind(session)
            .fetch_optional(conn)
            .await?
            .is_some()
        {
            return Err(not_found());
        }
        return Ok(());
    };
    if !nonce(lease) {
        return Err(not_found());
    }
    sqlx::query(
        "SELECT 1 FROM app_remote_sessions
         WHERE session=$1 AND app=$2 AND revision=$3 AND origin=$4 AND instance=$5 AND member=$6
           AND status='live' AND lease_key=$7 AND expires_at>$8 AND expires_at<=$9",
    )
    .bind(session)
    .bind(app.id)
    .bind(app.revision)
    .bind(peer.as_str())
    .bind(instance)
    .bind(&actor.name)
    .bind(db::secret_key(lease))
    .bind(actor.now)
    .bind(actor.now.saturating_add(LEASE_MS))
    .fetch_optional(conn)
    .await?
    .ok_or_else(not_found)?;
    Ok(())
}

// admit and subscribe share the server lock. The conditional UPDATE also
// prevents two concurrent renewals from both spending the old lease.
pub(in crate::api::apps) async fn subscribe(
    conn: &mut AnyConnection,
    peer: &Origin,
    instance: &str,
    actor: &Actor,
    app: &App,
    session: &str,
    previous: Option<&str>,
) -> Result<(String, i64), ApiError> {
    if permit::authorized(conn, app, peer, instance, &actor.name, actor.now).await? != actor.roles {
        return Err(not_found());
    }
    verify(conn, app, peer, instance, actor, session, previous).await?;
    let expires = actor.now.checked_add(LEASE_MS).ok_or_else(not_found)?;
    let token = random()?;
    let key = db::secret_key(&token);
    let envelope = sealed::seal(
        &actor.pepper,
        PURPOSE,
        &[
            peer.as_str(),
            instance,
            &actor.name,
            &app.id.to_string(),
            &app.revision.to_string(),
            session,
        ],
        &[&token],
    );
    let result = if let Some(old) = previous {
        sqlx::query(
            "UPDATE app_remote_sessions SET lease_key=$1,sealed_lease=$2,expires_at=$3,seq=0
             WHERE session=$4 AND app=$5 AND revision=$6 AND origin=$7 AND instance=$8 AND member=$9
               AND status='live' AND lease_key=$10 AND expires_at>$11",
        )
        .bind(&key)
        .bind(&envelope)
        .bind(expires)
        .bind(session)
        .bind(app.id)
        .bind(app.revision)
        .bind(peer.as_str())
        .bind(instance)
        .bind(&actor.name)
        .bind(db::secret_key(old))
        .bind(actor.now)
        .execute(conn)
        .await?
    } else {
        let (total, own): (i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),COUNT(CASE WHEN member=$1 THEN 1 END) FROM app_remote_sessions
             WHERE app=$2 AND status='live' AND expires_at>$3",
        )
        .bind(&actor.name)
        .bind(app.id)
        .bind(actor.now)
        .fetch_one(&mut *conn)
        .await?;
        if total >= MAX_APP || own >= MAX_MEMBER {
            return Err(ApiError::account_limit(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many active app sessions.",
                "app_remote_sessions",
                if total >= MAX_APP {
                    MAX_APP
                } else {
                    MAX_MEMBER
                } as u32,
            ));
        }
        sqlx::query(
            "INSERT INTO app_remote_sessions(session,app,revision,origin,instance,member,lease_key,sealed_lease,expires_at,status)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,'live') ON CONFLICT(session) DO NOTHING")
            .bind(session).bind(app.id).bind(app.revision).bind(peer.as_str()).bind(instance).bind(&actor.name)
            .bind(&key).bind(&envelope).bind(expires).execute(conn).await?
    };
    if result.rows_affected() != 1 {
        return Err(not_found());
    }
    Ok((token, expires))
}

pub(super) struct PushTarget {
    pub peer: Origin,
    pub instance: String,
    pub member: String,
    pub app: i64,
    pub session: String,
    pub lease: String,
    revision: i64,
    now: i64,
}

// These are candidates, never authorization to send. Home re-admits every
// target and checks visibility before allocating a visible sequence number.
pub(super) async fn push_targets(
    conn: &mut AnyConnection,
    app: i64,
    revision: i64,
    now: i64,
    pepper: &[u8],
) -> Result<Vec<PushTarget>, ApiError> {
    let rows = sqlx::query(
        "SELECT origin,instance,member,session,lease_key,sealed_lease FROM app_remote_sessions
         WHERE app=$1 AND revision=$2 AND status='live' AND expires_at>$3
         ORDER BY expires_at,session LIMIT $4",
    )
    .bind(app)
    .bind(revision)
    .bind(now)
    .bind(MAX_APP)
    .fetch_all(conn)
    .await?;
    let mut targets = Vec::with_capacity(rows.len());
    for row in rows {
        let origin: String = row.try_get("origin")?;
        let instance: String = row.try_get("instance")?;
        let member: String = row.try_get("member")?;
        let session: String = row.try_get("session")?;
        let envelope: String = row.try_get("sealed_lease")?;
        let key: String = row.try_get("lease_key")?;
        let Ok(peer) = Origin::accept(&origin, &Ports::Any) else {
            continue;
        };
        let Ok(mut parts) = sealed::open(
            pepper,
            PURPOSE,
            &[
                &origin,
                &instance,
                &member,
                &app.to_string(),
                &revision.to_string(),
                &session,
            ],
            &envelope,
            1,
        ) else {
            continue;
        };
        let Some(lease) = parts.pop() else { continue };
        if !nonce(&lease) || key != db::secret_key(&lease) {
            continue;
        }
        targets.push(PushTarget {
            peer,
            instance,
            member,
            app,
            session,
            lease,
            revision,
            now,
        });
    }
    Ok(targets)
}

pub(super) async fn next_push(
    conn: &mut AnyConnection,
    target: &PushTarget,
) -> Result<i64, ApiError> {
    let seq:Option<i64>=sqlx::query_scalar(
        "UPDATE app_remote_sessions SET seq=seq+1
         WHERE session=$1 AND app=$2 AND revision=$3 AND origin=$4 AND instance=$5 AND member=$6
           AND status='live' AND lease_key=$7 AND expires_at>$8 AND seq<9007199254740991 RETURNING seq")
        .bind(&target.session).bind(target.app).bind(target.revision).bind(target.peer.as_str())
        .bind(&target.instance).bind(&target.member).bind(db::secret_key(&target.lease)).bind(target.now)
        .fetch_optional(conn).await?;
    Ok(seq.unwrap_or(0))
}

macro_rules! retire {
    ($condition:literal) => {
        concat!(
            "UPDATE app_remote_sessions SET status='pending',lease_key=NULL,sealed_lease=NULL,next_at=0
             WHERE status='live' AND ",$condition
        )
    };
}

pub(in crate::api::apps) async fn invalidate(
    conn: &mut AnyConnection,
    app: i64,
) -> Result<(), ApiError> {
    sqlx::query(retire!("app=$1"))
        .bind(app)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn invalidate_member(
    conn: &mut AnyConnection,
    app: i64,
    member: &str,
) -> Result<(), ApiError> {
    sqlx::query(retire!("app=$1 AND member=$2"))
        .bind(app)
        .bind(member)
        .execute(conn)
        .await?;
    Ok(())
}

pub(super) async fn invalidate_server(
    conn: &mut AnyConnection,
    server: &str,
) -> Result<(), ApiError> {
    sqlx::query(retire!(
        "app IN (SELECT id FROM installed_apps WHERE server=$1)"
    ))
    .bind(server)
    .execute(conn)
    .await?;
    Ok(())
}

pub(super) struct Job {
    session: String,
    app: i64,
    origin: String,
    instance: String,
    member: String,
    attempts: i64,
    claim: String,
}

pub(super) async fn reserve(
    conn: &mut AnyConnection,
    session: String,
    now: i64,
) -> Result<Option<Job>, ApiError> {
    let claim = random()?;
    let Some(row) = sqlx::query(
        "UPDATE app_remote_sessions SET claim=$1,next_at=$2,
           attempts=CASE WHEN attempts<16 THEN attempts+1 ELSE attempts END
         WHERE session=$3 AND status='pending' AND next_at<=$4
         RETURNING app,origin,instance,member,attempts",
    )
    .bind(&claim)
    .bind(now.saturating_add(60_000))
    .bind(&session)
    .bind(now)
    .fetch_optional(conn)
    .await?
    else {
        return Ok(None);
    };
    Ok(Some(Job {
        session,
        claim,
        app: row.try_get("app")?,
        origin: row.try_get("origin")?,
        instance: row.try_get("instance")?,
        member: row.try_get("member")?,
        attempts: row.try_get("attempts")?,
    }))
}

pub(super) async fn finish(
    conn: &mut AnyConnection,
    job: &Job,
    now: i64,
    ack: bool,
) -> Result<(), ApiError> {
    let (status, delay) = if ack {
        ("ended", TOMBSTONE_MS)
    } else {
        (
            "pending",
            (5_000_i64 << (job.attempts - 1).clamp(0, 10)).min(3_600_000),
        )
    };
    sqlx::query(
        "UPDATE app_remote_sessions SET status=$1,next_at=$2,claim=NULL
         WHERE session=$3 AND status='pending' AND claim=$4",
    )
    .bind(status)
    .bind(now.saturating_add(delay))
    .bind(&job.session)
    .bind(&job.claim)
    .execute(conn)
    .await?;
    Ok(())
}

async fn deliver(state: &AppState, session: String) -> Result<(), ApiError> {
    let writer = db::writer(&state.db);
    let job = {
        let mut conn = writer.acquire().await?;
        reserve(&mut conn, session, state.clock.unix_ms()).await?
    };
    let Some(job) = job else { return Ok(()) };
    // No lock or connection is held over a network call. Only a verified
    // acknowledgement of this exact peer instance and session clears the bar.
    let ack = match Origin::accept(&job.origin, &Ports::Any) {
        Ok(peer) => home::revoked(
            state,
            &peer,
            &job.instance,
            &job.member,
            job.app,
            &job.session,
        )
        .await
        .is_ok(),
        Err(_) => false,
    };
    let mut conn = writer.acquire().await?;
    finish(&mut conn, &job, state.clock.unix_ms(), ack).await
}

pub(super) async fn sweep(conn: &mut AnyConnection, now: i64, on: bool) -> Result<(), ApiError> {
    // Retire sessions whose place or owner stopped being eligible even when
    // no more requests arrive. Pending jobs are independent of lease expiry.
    sqlx::query(retire!(
        "($1=0 OR NOT EXISTS (
          SELECT 1 FROM installed_apps a JOIN app_remote_policy p ON p.server=a.server
          JOIN servers s ON s.name=a.server JOIN users u ON u.username=s.creator AND u.uid=p.owner_uid
          JOIN members owner_member ON owner_member.username=u.username AND owner_member.server=s.name
          JOIN app_remote_members g ON g.app=a.id AND g.member=app_remote_sessions.member
          WHERE a.id=app_remote_sessions.app AND a.revision=app_remote_sessions.revision
            AND g.origin=app_remote_sessions.origin AND g.instance=app_remote_sessions.instance
            AND p.enabled=1 AND a.state='on' AND a.dm IS NULL AND a.removed_until IS NULL
            AND s.seal=0 AND s.seal_forced=0 AND COALESCE(s.password_hash,'')<>'!purging'
            AND owner_member.gate=0 AND u.suspended_at IS NULL AND u.password_hash<>'!purging'
            AND NOT EXISTS (SELECT 1 FROM users WHERE username=g.member)
            AND NOT EXISTS (SELECT 1 FROM e2ee_spaces WHERE server=s.name AND state='on')
            AND NOT EXISTS (SELECT 1 FROM members WHERE server=s.name AND username=g.member AND gate<>0)
            AND NOT EXISTS (SELECT 1 FROM server_bans WHERE server=s.name
                AND username IN (u.username,g.member) AND (expires_at IS NULL OR expires_at>$2))
            AND NOT EXISTS (SELECT 1 FROM member_timeouts WHERE server=s.name
                AND username IN (u.username,g.member) AND until>$2)
            AND NOT EXISTS (SELECT 1 FROM server_fed_hosts WHERE server=s.name
                AND list='ban' AND 'https://'||host=g.origin)
            AND NOT EXISTS (SELECT 1 FROM fed_people WHERE name=g.member AND
                (gone_at IS NOT NULL OR 'https://'||host<>g.origin))))"
    ))
    .bind(i64::from(on))
    .bind(now.div_euclid(1000))
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "UPDATE app_remote_sessions SET status='ended',lease_key=NULL,sealed_lease=NULL,next_at=$1
         WHERE status='live' AND expires_at<=$2",
    )
    .bind(now.saturating_add(TOMBSTONE_MS))
    .bind(now)
    .execute(&mut *conn)
    .await?;
    sqlx::query("DELETE FROM app_remote_sessions WHERE status='ended' AND next_at<=$1")
        .bind(now)
        .execute(conn)
        .await?;
    Ok(())
}

// An owner edit should not wait for a timer tick or keep the request open
// for a slow peer. Multiple edits coalesce and the durable timer retries
// after a crash, cancellation or timeout.
pub(super) fn wake(state: AppState) {
    use tokio::{
        sync::Semaphore,
        time::{Duration, timeout},
    };
    static ACTIVE: Semaphore = Semaphore::const_new(1);
    let Ok(permit) = ACTIVE.try_acquire() else {
        return;
    };
    tokio::spawn(async move {
        let _permit = permit;
        let _ = timeout(Duration::from_secs(20), drain(&state)).await;
    });
}

/// Called by the existing jobs timer. Suppress concurrent deliveries on other
/// workers and preserve retries across worker restarts and site outages.
pub(crate) async fn drain(state: &AppState) -> Result<(), ApiError> {
    let now = state.clock.unix_ms();
    if sqlx::query(
        "SELECT 1 FROM app_remote_sessions
        WHERE status='live' OR (status IN ('pending','ended') AND next_at<=$1) LIMIT 1",
    )
    .bind(now)
    .fetch_optional(&state.db)
    .await?
    .is_none()
    {
        return Ok(());
    }
    let settings = Settings::cached(&state.db).await;
    let on = enabled(&settings) && !db::ring(&state.db).required();
    let writer = db::writer(&state.db);
    {
        let mut conn = writer.acquire().await?;
        sweep(&mut conn, now, on).await?;
    }
    if !on {
        return Ok(());
    }
    let due: Vec<String> = sqlx::query_scalar(
        "SELECT session FROM app_remote_sessions WHERE status='pending' AND next_at<=$1
         ORDER BY next_at,session LIMIT 16",
    )
    .bind(now)
    .fetch_all(&writer)
    .await?;
    let mut deliveries = stream::iter(due)
        .map(|session| deliver(state, session))
        .buffer_unordered(4);
    while let Some(result) = deliveries.next().await {
        result?;
    }
    Ok(())
}
