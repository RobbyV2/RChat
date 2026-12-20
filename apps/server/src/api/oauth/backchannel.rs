//! A watch points at the provider session's token row. Deleting it sets the
//! reference to null, regardless of the session-ending path or API process.
//! Only the pairwise subject and sid survive into a delivery. A retry gets a
//! fresh signature and lifetime, so the queue never stores usable tokens.

use super::keys;
use crate::{
    api::ApiError,
    db::{self, job_queue::LOGOUT},
    net_guard::{self, Policy},
    outbound::Value,
    state::AppState,
};
use rchat_identity::{
    jose::{self, Alg, LogoutToken},
    redirect::{ClientType, RedirectKind, check_redirect},
};
use sqlx::{AnyConnection, Row};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use url::Url;

static ALLOW_LOOPBACK: AtomicBool = AtomicBool::new(false);

pub(crate) fn configure(allow: bool) {
    ALLOW_LOOPBACK.store(allow, Ordering::Relaxed);
}

pub(crate) fn test_address(raw: &str) -> bool {
    ALLOW_LOOPBACK.load(Ordering::Relaxed)
        && matches!(
            check_redirect(raw, ClientType::Public),
            Ok(RedirectKind::Loopback)
        )
}

pub(super) async fn watch(
    conn: &mut AnyConnection,
    app: &str,
    grant: i64,
    sub: &str,
    sid: &str,
    session: &str,
) -> sqlx::Result<()> {
    sqlx::query(
        "INSERT INTO logout_destinations(app_id) VALUES($1) ON CONFLICT(app_id) DO NOTHING",
    )
    .bind(app)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO logout_grants(grant_id,hook_id,subject)
        SELECT $1,id,$3 FROM logout_destinations WHERE app_id=$2
        ON CONFLICT(grant_id) DO UPDATE SET subject=excluded.subject",
    )
    .bind(grant)
    .bind(app)
    .bind(sub)
    .execute(&mut *conn)
    .await?;
    sqlx::query(
        "INSERT INTO logout_watches(sid,grant_id,provider) VALUES($1,$2,
        (SELECT token FROM tokens WHERE COALESCE(session_id,token)=$3))",
    )
    .bind(sid)
    .bind(grant)
    .bind(session)
    .execute(conn)
    .await?;
    Ok(())
}

async fn lock(conn: &mut AnyConnection) -> sqlx::Result<()> {
    if conn.backend_name() == "PostgreSQL" {
        sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind("oauth-logout-deliveries")
            .execute(conn)
            .await?;
    }
    Ok(())
}

async fn enforce_limits(conn: &mut AnyConnection, hook: i64, now: i64) -> sqlx::Result<()> {
    for (id, max) in [(Some(hook), 1000_i64), (None, 10000)] {
        sqlx::query(
            "UPDATE logout_deliveries SET status='failed',last_error='Queue full',
            target=NULL,subject=NULL,sid=NULL,finished_at=$1,claimed_at=0 WHERE id IN (
                SELECT id FROM logout_deliveries WHERE status='pending' AND
                    (hook_id=$2 OR CAST($2 AS BIGINT) IS NULL)
                ORDER BY id DESC LIMIT 2147483647 OFFSET $3)",
        )
        .bind(now)
        .bind(id)
        .bind(max)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

// Serialized with other workers and writers. Taking the watch exactly once keeps
// a concurrent local sign-out and provider sign-out from sending two notices.
pub(crate) async fn end(
    conn: &mut AnyConnection,
    grant: i64,
    sid: Option<&str>,
    revoke: bool,
    now: i64,
) -> sqlx::Result<()> {
    let Some((hook,)) =
        sqlx::query_as::<_, (i64,)>("SELECT hook_id FROM logout_grants WHERE grant_id=$1")
            .bind(grant)
            .fetch_optional(&mut *conn)
            .await?
    else {
        return Ok(());
    };
    lock(conn).await?;
    sqlx::query("INSERT INTO logout_deliveries(hook_id,target,subject,sid,next_at,created_at)
      SELECT d.id,a.backchannel_uri,g.subject,w.sid,$3,$3 FROM logout_grants g
      JOIN logout_destinations d ON d.id=g.hook_id JOIN applications a ON a.id=d.app_id
      JOIN logout_watches w ON w.grant_id=g.grant_id
      WHERE g.grant_id=$1 AND (w.sid=$2 OR CAST($2 AS TEXT) IS NULL) AND a.backchannel_uri IS NOT NULL")
        .bind(grant).bind(sid).bind(now).execute(&mut *conn).await?;
    sqlx::query(
        "DELETE FROM logout_watches WHERE grant_id=$1 AND (sid=$2 OR CAST($2 AS TEXT) IS NULL)",
    )
    .bind(grant)
    .bind(sid)
    .execute(&mut *conn)
    .await?;
    if revoke {
        sqlx::query(
            "INSERT INTO logout_deliveries(hook_id,target,subject,next_at,created_at)
            SELECT d.id,a.backchannel_uri,g.subject,$2,$2 FROM logout_grants g
            JOIN logout_destinations d ON d.id=g.hook_id JOIN applications a ON a.id=d.app_id
            WHERE g.grant_id=$1 AND a.backchannel_uri IS NOT NULL AND a.backchannel_session=0",
        )
        .bind(grant)
        .bind(now)
        .execute(&mut *conn)
        .await?;
        sqlx::query("DELETE FROM logout_grants WHERE grant_id=$1")
            .bind(grant)
            .execute(&mut *conn)
            .await?;
    }
    enforce_limits(conn, hook, now).await?;
    LOGOUT.wake();
    Ok(())
}

pub(crate) async fn remove_app(conn: &mut AnyConnection, app: &str, now: i64) -> sqlx::Result<()> {
    let grants=sqlx::query_scalar::<_,i64>("SELECT g.grant_id FROM logout_grants g JOIN logout_destinations d ON g.hook_id=d.id WHERE d.app_id=$1")
        .bind(app).fetch_all(&mut *conn).await?;
    for grant in grants {
        end(conn, grant, None, true, now).await?;
    }
    Ok(())
}

pub(crate) async fn remove_account(
    conn: &mut AnyConnection,
    username: &str,
    now: i64,
) -> sqlx::Result<()> {
    let grants = sqlx::query_scalar::<_, i64>(
        "SELECT l.grant_id FROM logout_grants l JOIN grants g ON g.id=l.grant_id
        JOIN users u ON g.uid=u.uid WHERE u.username=$1",
    )
    .bind(username)
    .fetch_all(&mut *conn)
    .await?;
    for grant in grants {
        end(conn, grant, None, true, now).await?;
    }
    Ok(())
}

pub(crate) async fn collect(state: &AppState, now: i64) -> Result<(), ApiError> {
    let watches = sqlx::query_as::<_, (i64, String)>(
        "SELECT grant_id,sid FROM logout_watches WHERE provider IS NULL LIMIT 100",
    )
    .fetch_all(&state.db)
    .await?;
    if !watches.is_empty() {
        let mut tx = db::begin_write(&state.db).await?;
        for (grant, sid) in watches {
            end(&mut tx, grant, Some(&sid), false, now).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}

const DEADLINE: Duration = Duration::from_secs(5);
async fn post(policy: &Policy, target: &str, token: &str) -> Result<i64, &'static str> {
    let url = Url::parse(target).map_err(|_| "Address unavailable")?;
    let mut policy = policy.clone();
    if url.scheme() == "http" {
        if !test_address(target) {
            return Err("HTTPS required");
        }
        policy.http = net_guard::Http::AllowedHostsOnly;
    }
    let checked = net_guard::check(&url, &policy)
        .await
        .map_err(|_| "Address unavailable")?;
    let response = checked
        .client(DEADLINE, Duration::from_secs(3))
        .map_err(|_| "Request failed")?
        .post(url)
        .header(axum::http::header::USER_AGENT, Value::Fixed("RChat"))
        .form(&[("logout_token", token)])
        .send()
        .await
        .map_err(|_| "Request failed")?;
    Ok(i64::from(response.status().as_u16()))
}

pub(crate) async fn deliver(
    state: &AppState,
    policy: &Policy,
    id: i64,
    at: i64,
) -> Result<bool, ApiError> {
    let Some(row)=sqlx::query("SELECT a.id,a.id_token_alg,a.backchannel_uri,l.target,l.subject,l.sid,l.attempts
        FROM logout_deliveries l JOIN logout_destinations d ON l.hook_id=d.id
        JOIN applications a ON d.app_id=a.id WHERE l.id=$1 AND l.status='pending' AND l.claimed_at=$2")
        .bind(id).bind(at.max(1)).fetch_optional(&state.db).await? else {return Ok(false)};
    let target: String = row.try_get("target")?;
    let attempts: i64 = row.try_get("attempts")?;
    let mut sent = false;
    let result = if row
        .try_get::<Option<String>, _>("backchannel_uri")?
        .as_deref()
        != Some(&target)
    {
        Err("Sign-out address changed")
    } else if let Some(url) = state.instance.public_url.as_ref() {
        let alg = Alg::parse(&row.try_get::<String, _>("id_token_alg")?)
            .ok_or_else(|| ApiError::internal("No signing algorithm"))?;
        let snapshot = keys::current(state).await.map_err(ApiError::internal)?;
        let signer = snapshot
            .signing(alg)
            .ok_or_else(|| ApiError::internal("No signing key"))?;
        let claims = LogoutToken {
            iss: url.origin().ascii_serialization(),
            aud: row.try_get("id")?,
            sub: row.try_get("subject")?,
            sid: row.try_get("sid")?,
            iat: state.clock.unix(),
            jti: format!("{:032x}", rand::random::<u128>()),
        };
        let token = jose::logout_token(signer, &claims).map_err(ApiError::internal)?;
        sent = true;
        tokio::time::timeout(DEADLINE, post(policy, &target, &token))
            .await
            .unwrap_or(Err("Timed out"))
    } else {
        Err("No public address")
    };
    let code = result.ok();
    let done = matches!(code, Some(200 | 204));
    let retry = match attempts {
        0 => 10,
        1 => 60,
        2 => 300,
        _ => 0,
    };
    let status = if done {
        "delivered"
    } else if retry == 0 || !sent {
        "failed"
    } else {
        "pending"
    };
    let finished = (status != "pending").then_some(at);
    sqlx::query("UPDATE logout_deliveries SET attempts=attempts+1,status=$1,last_code=$2,last_error=$3,
        next_at=$4,claimed_at=0,finished_at=$5,
        target=CASE WHEN $1='pending' THEN target END,subject=CASE WHEN $1='pending' THEN subject END,
        sid=CASE WHEN $1='pending' THEN sid END WHERE id=$6 AND status='pending' AND claimed_at=$7")
        .bind(status).bind(code).bind(result.err()).bind(at+retry).bind(finished).bind(id).bind(at.max(1)).execute(&state.db).await?;
    Ok(sent)
}
