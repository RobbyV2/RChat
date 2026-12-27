//! Active operator-configured addresses only. A check proves that HTTPS for
//! the selected name reaches this site's signer, and separately that every
//! pinned public answer is also a current public address of the primary.
//! Neither a browser-supplied URL nor a pending host can reach the client.

use std::collections::{BTreeSet, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use tokio::time::{Instant, timeout};
use url::Url;
use utoipa::ToSchema;

use super::{
    Address, CURRENT,
    manage::auth::{Approval, input},
};
use crate::api::{
    ApiError, ApiErrorBody,
    access::not_found,
    instance_audit,
    rare::{self, Rare},
    reauth::{AuthedSession, ReAuthBody},
};
use crate::{db, identity, net_guard, state::AppState};

const LIFE: Duration = Duration::from_secs(60);
const TOTAL: Duration = Duration::from_secs(8);
const MAX_BODY: usize = 8192;
const CHECKING: &str = "Checking address";
const BAD_ADDRESS: &str = "The address did not match this site's public addresses";
const BAD_PROOF: &str = "The address did not answer this site's HTTPS challenge";

/// Both successful observations have a hard two-hour lifetime. A clock
/// rollback cannot prolong a proof by making it appear to be in the future.
pub(super) fn fresh(verified: Option<i64>, addresses: Option<i64>, now: i64) -> bool {
    [verified, addresses]
        .into_iter()
        .all(|at| at.is_some_and(|at| at > 0 && (0..7200).contains(&now.saturating_sub(at))))
}

/// Fresh administrator confirmation of an existing active address.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct DomainCheckRequest {
    /// Confirm this address check. A phrase signs purpose "domains" and
    /// compact JSON `["check",id as a string]`.
    reauth: ReAuthBody,
}

/// Time of the two checks on the configured address, in Unix seconds.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DomainCheck {
    /// Stable identifier from the domain inventory.
    id: i64,
    /// When the challenge response was verified.
    verified_at: i64,
    /// When the pinned addresses matched the primary.
    addresses_at: i64,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    purpose: String,
    instance: String,
    domain: i64,
    origin: String,
    nonce: String,
}

impl Proof {
    fn new(state: &AppState, id: i64, origin: String, nonce: String) -> Self {
        Self {
            purpose: "rchat-site-domain1".into(),
            instance: state.instance.id.clone(),
            domain: id,
            origin,
            nonce,
        }
    }

    fn key(&self) -> String {
        // A site sharing a Redis prefix cannot consume another site's check.
        db::secret_key(&format!(
            "{}\0{}\0{}",
            self.instance, self.domain, self.origin
        ))
    }

    fn accepts(&self, state: &AppState, raw: &[u8]) -> bool {
        if raw.len() > MAX_BODY {
            return false;
        }
        std::str::from_utf8(raw)
            .ok()
            .and_then(|text| state.instance.keys.signed::<Proof>(text))
            .as_ref()
            == Some(self)
    }
}

type Pending = HashMap<String, (String, Instant)>;
static PENDING: LazyLock<Mutex<Pending>> = LazyLock::new(Default::default);

/// Keep only the nonce digest, transiently. Consume atomically to avoid a
/// second signature and never let a wrong nonce cancel the outstanding one.
async fn challenge(state: &AppState, proof: &Proof, issue: bool) -> Result<bool, ()> {
    let key = proof.key();
    let value = db::secret_key(&proof.nonce);
    let Some(bus) = &state.bus else {
        let mut pending = PENDING.lock().map_err(|_| ())?;
        let now = Instant::now();
        pending.retain(|_, (_, end)| *end > now);
        if issue {
            pending.insert(key, (value, now + LIFE));
            return Ok(true);
        }
        let matched = pending
            .get(&key)
            .is_some_and(|(stored, _)| *stored == value);
        if matched {
            pending.remove(&key);
        }
        return Ok(matched);
    };
    let shared = bus.shared();
    let mut conn = shared.conn();
    let key = format!("{}:domaincheck:{key}", shared.prefix());
    let mut cmd = redis::cmd("EVAL");
    let script = if issue {
        "redis.call('SET',KEYS[1],ARGV[1],'EX',ARGV[2]); return 1"
    } else {
        "if redis.call('GET',KEYS[1])==ARGV[1] then return redis.call('DEL',KEYS[1]) end; return 0"
    };
    cmd.arg(script)
        .arg(1)
        .arg(key)
        .arg(value)
        .arg(LIFE.as_secs());
    timeout(
        Duration::from_millis(500),
        cmd.query_async::<i64>(&mut conn),
    )
    .await
    .map_err(|_| ())?
    .map(|v| v == 1)
    .map_err(|_| ())
}

/// Answer an outstanding site address challenge
///
/// Only the active HTTPS host named by the check can answer it. The one-use
/// challenge expires in 60 seconds. An unknown host, unmatched request or
/// invalid nonce receives the same 404. No account or database lookup.
/// Counts against RARE_REQUESTS_PER_HOUR and RARE_REQUESTS_PER_DAY per client address.
#[utoipa::path(get,path="/.well-known/rchat-domain/{nonce}",tag="Instance",
    params(("nonce"=String,Path,description="One-time challenge for the request address.")),
    responses((status=200,description="Signed address challenge",body=String,content_type="text/plain"),
        (status=404,description="No outstanding challenge",body=ApiErrorBody),
        (status=429,description="You've done this too often. Try again later. The wait is in Retry-After.",body=ApiErrorBody)),security(()))]
pub(crate) async fn domain_challenge(
    State(state): State<AppState>,
    Path(nonce): Path<String>,
) -> Result<Response, ApiError> {
    rare::take(&state, Rare::DomainCheck, None)?;
    if nonce.len() != 32 || !nonce.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(not_found());
    }
    let domain = CURRENT
        .try_with(|request| request.exact.then(|| request.domain.clone()))
        .ok()
        .flatten()
        .ok_or_else(not_found)?;
    if domain.origin != domain.addr.origin() {
        return Err(not_found());
    }
    let proof = Proof::new(&state, domain.id, domain.origin.clone(), nonce);
    if challenge(&state, &proof, false).await != Ok(true) {
        return Err(not_found());
    }
    let signed = state
        .instance
        .keys
        .sign(&proof)
        .map_err(ApiError::internal)?;
    Ok((
        [
            (header::CACHE_CONTROL, "private, no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        signed,
    )
        .into_response())
}

struct Target {
    id: i64,
    addr: Address,
    primary: Address,
    started: i64,
    marker: String,
}

/// Clear previous evidence at the beginning, including when the caller
/// disconnects or storage fails midway. Never hold the writer during DNS/TLS.
async fn begin(state: &AppState, approval: &Approval, id: i64) -> Result<Target, ApiError> {
    let mut tx = approval.writer(state).await?;
    let row = sqlx::query("SELECT host,port,is_primary,checked_at,check_error FROM site_domains WHERE id=$1 AND state='active'
            AND ((is_primary=1 AND source='primary') OR (is_primary=0 AND source IN ('env','file')))")
        .bind(id).fetch_optional(&mut *tx).await?.ok_or_else(not_found)?;
    let addr = Address {
        host: row.try_get("host")?,
        port: u16::try_from(row.try_get::<i64, _>("port")?).map_err(ApiError::internal)?,
    };
    let primary = state
        .instance
        .public_url
        .as_ref()
        .and_then(Address::from_url)
        .ok_or_else(not_found)?;
    if Address::parse(&addr.authority()).as_ref() != Some(&addr)
        || (row.try_get::<i64, _>("is_primary")? == 1) != (addr == primary)
    {
        return Err(not_found());
    }
    let started = state.clock.unix();
    if row
        .try_get::<Option<String>, _>("check_error")?
        .is_some_and(|e| e.starts_with(CHECKING))
        && row
            .try_get::<Option<i64>, _>("checked_at")?
            .is_some_and(|at| (0..LIFE.as_secs() as i64).contains(&started.saturating_sub(at)))
    {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "A check is already in progress",
        ));
    }
    // Independent of the challenge nonce. If an address is retired,
    // restored and checked again in one second, the older completion loses.
    let marker = format!("{CHECKING} ({})", identity::random_id());
    sqlx::query(
        "UPDATE site_domains SET verified_at=NULL,addresses_at=NULL,address_answers='[]',
        address_error=NULL,check_error=$1,checked_at=$2 WHERE id=$3 AND state='active'",
    )
    .bind(&marker)
    .bind(started)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    instance_audit::record_in(
        &mut tx,
        approval.actor(),
        "domain.check",
        None,
        json!({"domain_id":id}),
        started,
    )
    .await?;
    tx.commit().await?;
    Ok(Target {
        id,
        addr,
        primary,
        started,
        marker,
    })
}

fn addresses(pins: &[SocketAddr]) -> Option<BTreeSet<IpAddr>> {
    // Empty pins mean a connector or proxy would choose the destination.
    if pins.is_empty() || pins.iter().any(|pin| net_guard::blocked(pin.ip())) {
        return None;
    }
    Some(pins.iter().map(|p| p.ip().to_canonical()).collect())
}

struct Observation {
    addresses: BTreeSet<IpAddr>,
    at: i64,
    verified: bool,
}

async fn probe(state: &AppState, target: &Target) -> Result<Observation, ()> {
    let proof = Proof::new(
        state,
        target.id,
        target.addr.origin(),
        identity::random_id(),
    );
    let url = Url::parse(&format!(
        "{}/.well-known/rchat-domain/{}",
        proof.origin, proof.nonce
    ))
    .map_err(|_| ())?;
    let policy = net_guard::Policy::issuers();
    let checked = net_guard::check(&url, &policy).await.map_err(|_| ())?;
    let answers = addresses(checked.public_pins()).ok_or(())?;
    if target.addr != target.primary {
        let origin = Url::parse(&target.primary.origin()).map_err(|_| ())?;
        let own = net_guard::check(&origin, &policy).await.map_err(|_| ())?;
        if !answers.is_subset(&addresses(own.public_pins()).ok_or(())?) {
            return Err(());
        }
    }
    let at = state.clock.unix();
    let verified = answer(state, &checked, &proof, url).await.unwrap_or(false);
    Ok(Observation {
        addresses: answers,
        at,
        verified,
    })
}

async fn answer(
    state: &AppState,
    checked: &net_guard::Checked,
    proof: &Proof,
    url: Url,
) -> Result<bool, ()> {
    // The client is pinned to the exact answers compared above, ignores
    // ambient proxies, validates the HTTPS name and never follows redirects.
    let client = checked
        .client(TOTAL, Duration::from_secs(3))
        .map_err(|_| ())?;
    if !challenge(state, proof, true).await? {
        return Err(());
    }
    let mut response = client.get(url).send().await.map_err(|_| ())?;
    if response.status() != StatusCode::OK
        || response
            .content_length()
            .is_some_and(|len| len > MAX_BODY as u64)
    {
        return Err(());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| ())? {
        if body.len().saturating_add(chunk.len()) > MAX_BODY {
            return Err(());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(proof.accepts(state, &body))
}

async fn finish(
    state: &AppState,
    approval: &Approval,
    target: &Target,
    observation: Option<Observation>,
) -> Result<Json<DomainCheck>, ApiError> {
    let mut tx = approval.writer(state).await?;
    let now = state.clock.unix();
    let verified = observation.as_ref().is_some_and(|o| {
        o.verified
            && o.at >= target.started
            && fresh(Some(now), Some(o.at), now)
            && now.saturating_sub(target.started) < LIFE.as_secs() as i64
    });
    let address_error = observation.is_none().then_some(BAD_ADDRESS);
    let error = (!verified).then_some(address_error.unwrap_or(BAD_PROOF));
    let answers = observation
        .as_ref()
        .map_or_else(|| "[]".to_owned(), |o| json!(o.addresses).to_string());
    let at = observation.as_ref().map(|o| o.at);
    let updated = sqlx::query(
        "UPDATE site_domains SET verified_at=$1,addresses_at=$2,address_answers=$3,
         check_error=$4,address_error=$5,checked_at=$6
         WHERE id=$7 AND host=$8 AND port=$9 AND state='active' AND checked_at=$10 AND check_error=$11
         AND ((is_primary=1 AND source='primary') OR (is_primary=0 AND source IN ('env','file')))",
    )
    .bind(verified.then_some(now))
    .bind(at)
    .bind(answers)
    .bind(error)
    .bind(address_error)
    .bind(now)
    .bind(target.id)
    .bind(&target.addr.host)
    .bind(i64::from(target.addr.port))
    .bind(target.started)
    .bind(&target.marker)
    .execute(&mut *tx)
    .await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::conflict(
            StatusCode::CONFLICT,
            "The address changed during verification",
        ));
    }
    instance_audit::record_in(
        &mut tx,
        approval.actor(),
        if verified {
            "domain.verify"
        } else {
            "domain.check_failed"
        },
        None,
        json!({"domain_id":target.id}),
        now,
    )
    .await?;
    tx.commit().await?;
    if let Some(error) = error {
        return Err(ApiError::unavailable_at(StatusCode::BAD_GATEWAY, error));
    }
    Ok(Json(DomainCheck {
        id: target.id,
        verified_at: now,
        addresses_at: at.unwrap_or(now),
    }))
}

/// Verify an active site address
///
/// Requires a direct administrator session and fresh confirmation. Only
/// operator-configured active HTTPS addresses are eligible. Both checks
/// must succeed within two hours for the address to receive sign-ins.
#[utoipa::path(post,path="/api/v1/admin/domains/{id}/check",tag="Admin",request_body=DomainCheckRequest,
    params(("id"=i64,Path,description="An active address from the site inventory.")),
    responses((status=200,description="Site and address checks succeeded",body=DomainCheck),
        (status=400,description="Invalid request or public origin",body=ApiErrorBody),
        (status=401,description="Confirm this change",body=ApiErrorBody),
        (status=404,description="No such active address or not an administrator",body=ApiErrorBody),
        (status=409,description="Check in progress or target changed",body=ApiErrorBody),
        (status=429,description="Too many attempts",body=ApiErrorBody),
        (status=502,description="Address verification failed",body=ApiErrorBody),
        (status=503,description="Site settings unavailable",body=ApiErrorBody)),security(("bearer"=[])))]
pub(crate) async fn admin_check_domain(
    State(state): State<AppState>,
    AuthedSession(session): AuthedSession,
    Path(id): Path<i64>,
    body: Result<Json<DomainCheckRequest>, JsonRejection>,
) -> Result<Json<DomainCheck>, ApiError> {
    let request = input(&state, &session, body).await?;
    let approval =
        Approval::confirm(&state, session, request.reauth, ("check", id.to_string())).await?;
    let target = begin(&state, &approval, id).await?;
    let observation = timeout(TOTAL, probe(&state, &target))
        .await
        .ok()
        .and_then(Result::ok);
    finish(&state, &approval, &target, observation).await
}

#[cfg(test)]
mod tests {
    use super::super::{Domains, bind, manage::tests::fixture};
    use super::*;
    use crate::api::test_util::done;
    use axum::{
        Router,
        body::{Body, to_bytes},
        http::Request,
        routing::get,
    };
    use tower::ServiceExt;

    #[test]
    fn checks_require_both_recent_observations_and_public_direct_answers() {
        assert!(fresh(Some(10_000), Some(2_801), 10_000));
        assert!(!fresh(Some(2_800), Some(10_000), 10_000));
        assert!(!fresh(Some(10_001), Some(10_000), 10_000));
        assert!(!fresh(None, Some(10_000), 10_000));
        assert!(!fresh(Some(10_000), None, 10_000));
        assert!(addresses(&[]).is_none());
        let public = "93.184.216.34:443".parse().unwrap();
        assert!(addresses(&[public]).is_some());
        for addr in [
            "127.0.0.1:443",
            "10.1.2.3:443",
            "169.254.169.254:443",
            "[::1]:443",
            "[::ffff:192.168.0.1]:443",
        ] {
            assert!(addresses(&[public, addr.parse().unwrap()]).is_none());
        }
    }

    #[tokio::test]
    async fn only_the_matching_active_host_can_answer_once_and_a_signature_is_required() {
        let (mut state, path) = crate::api::test_util::temp_state("domain_challenge").await;
        state.instance = crate::instance::Instance::ephemeral_at("https://chat.example");
        state.domains = Domains::load(&state, Some("alias.example")).await.unwrap();
        let site = state.domains.snapshot().primary.clone().unwrap();
        let proof = Proof::new(&state, site.id, site.origin.clone(), identity::random_id());
        assert!(challenge(&state, &proof, true).await.unwrap());
        let app = Router::new()
            .route("/.well-known/rchat-domain/{nonce}", get(domain_challenge))
            .with_state(state.clone())
            .layer(axum::middleware::from_fn_with_state(state.clone(), bind));
        let call = |host: &str| {
            app.clone().oneshot(
                Request::builder()
                    .uri(format!("/.well-known/rchat-domain/{}", proof.nonce))
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        for host in ["alias.example", "unknown.example", "chat.example:9999"] {
            assert_eq!(call(host).await.unwrap().status(), StatusCode::NOT_FOUND);
        }
        let response = call("chat.example").await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        let signed = to_bytes(response.into_body(), MAX_BODY).await.unwrap();
        assert!(proof.accepts(&state, &signed));
        assert!(!proof.accepts(&state, proof.nonce.as_bytes()));
        let wrong = Proof::new(&state, site.id, site.origin.clone(), identity::random_id());
        assert!(!wrong.accepts(&state, &signed));
        assert_eq!(
            call("chat.example").await.unwrap().status(),
            StatusCode::NOT_FOUND
        );
        drop(app);
        done(state, path).await;
    }

    #[tokio::test]
    async fn checking_clears_old_evidence_and_retirement_wins_over_a_late_reply() {
        let (state, session, path) = fixture("domain_verify_recheck").await;
        let id =
            sqlx::query_scalar::<_, i64>("SELECT id FROM site_domains WHERE host='school.example'")
                .fetch_one(&state.db)
                .await
                .unwrap();
        let approval = Approval::confirm(
            &state,
            session,
            serde_json::from_value(json!({"password":"test-password"})).unwrap(),
            ("check", id.to_string()),
        )
        .await
        .unwrap();
        sqlx::query("UPDATE site_domains SET verified_at=1,addresses_at=1 WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        let target = begin(&state, &approval, id).await.unwrap();
        let record: (Option<i64>, Option<i64>) =
            sqlx::query_as("SELECT verified_at,addresses_at FROM site_domains WHERE id=$1")
                .bind(id)
                .fetch_one(&state.db)
                .await
                .unwrap();
        assert_eq!(record, (None, None));
        assert!(begin(&state, &approval, id).await.is_err());
        assert_eq!(
            finish(&state, &approval, &target, None)
                .await
                .unwrap_err()
                .status(),
            StatusCode::BAD_GATEWAY
        );
        state.clock.advance(4);
        let target = begin(&state, &approval, id).await.unwrap();
        sqlx::query(
            "UPDATE site_domains SET state='disabled',checked_at=NULL,check_error=NULL WHERE id=$1",
        )
        .bind(id)
        .execute(&state.db)
        .await
        .unwrap();
        let observed = Observation {
            at: state.clock.unix(),
            verified: true,
            addresses: BTreeSet::from(["93.184.216.34".parse().unwrap()]),
        };
        assert_eq!(
            finish(&state, &approval, &target, Some(observed))
                .await
                .unwrap_err()
                .status(),
            StatusCode::CONFLICT
        );
        sqlx::query("UPDATE site_domains SET state='pending' WHERE id=$1")
            .bind(id)
            .execute(&state.db)
            .await
            .unwrap();
        assert_eq!(
            begin(&state, &approval, id).await.err().unwrap().status(),
            StatusCode::NOT_FOUND
        );
        done(state, path).await;
    }
}
