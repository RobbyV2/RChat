use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use rchat_crypto::random;
use rchat_fed::{
    health::{self, Dir, Gate, TheirPolicy, Why},
    levels::Service,
    negotiate::service_use,
    reports::{ForwardChoice, HeldMessage, forward_body},
};
use sqlx::{AnyConnection, Row};

use super::*;
use crate::{
    api::{ApiError, access::not_found},
    db::Db,
    fed::outgoing,
};

const LEASE: i64 = 90;
const ACK_MAX: usize = 4096;

/// Constructed only after the local report target passes its normal access
/// checks. No client-supplied host, method or serialized forward is accepted.
pub(crate) enum Source {
    Letter {
        subject: String,
        cid: String,
        id: String,
        keys: Vec<pb::ShareKey>,
    },
    Profile(String),
    Badge {
        subject: String,
        binding: String,
        events: Vec<Vec<u8>>,
    },
}

pub(crate) struct Forward {
    lifetime: i64,
    host: String,
    request: ForwardRequest,
}

fn invalid() -> ApiError {
    ApiError::invalid("This report cannot be forwarded.", "forward")
}

impl Source {
    pub(crate) async fn badge(
        state: &AppState,
        subject: &str,
        binding: &str,
        events: &[String],
    ) -> Result<Self, ApiError> {
        if events.len() > REPORT_IDS_MAX || binding.len() > 16384 {
            return Err(invalid());
        }
        let (_, host) = address(subject).ok_or_else(not_found)?;
        let peer = peers::read(&state.db, host).await?.ok_or_else(not_found)?;
        let req = ForwardRequest {
            subject: subject.into(),
            binding: binding.into(),
            ..Default::default()
        };
        let ik = evidence::remote_badge(&peer, &req, state.clock.unix()).ok_or_else(invalid)?;
        let mut verified = Vec::new();
        for event in events {
            let raw = B64.decode(event).map_err(|_| invalid())?;
            evidence::server_event(&raw, &ik).ok_or_else(invalid)?;
            verified.push(raw);
        }
        Ok(Self::Badge {
            subject: req.subject,
            binding: req.binding,
            events: verified,
        })
    }

    pub(crate) async fn prepare(
        self,
        state: &AppState,
        reporter: &str,
        scope: ForwardScope,
        reason: &str,
        note: Option<&str>,
    ) -> Result<Forward, ApiError> {
        let subject = match &self {
            Self::Letter { subject, .. } | Self::Badge { subject, .. } | Self::Profile(subject) => {
                subject.clone()
            }
        };
        let (_, host) = address(&subject).ok_or_else(invalid)?;
        let peer = peers::read(&state.db, host).await?.ok_or_else(invalid)?;
        let settings = Settings::cached(&state.db).await;
        if !settings.fed
            || (settings.fed_allowlist && !peer.allowed)
            || local_host(state).is_none_or(|home| home == host)
            || peer.health.their_policy.get(&Service::Reports) == Some(&TheirPolicy::Refused)
            || !peer.health.caps.as_ref().is_some_and(|caps| {
                service_use(Service::Reports.needs(), peers::local_caps(), caps).is_ok()
            })
        {
            return Err(invalid());
        }
        let reason = match reason {
            "spam" => ReportReason::Spam,
            "harassment" => ReportReason::Harassment,
            "illegal" => ReportReason::Illegal,
            _ => ReportReason::Other,
        };
        let reference = random::array::<16>().map_err(ApiError::internal)?.to_vec();
        let mut req = ForwardRequest {
            subject: subject.clone(),
            reason: reason as i32,
            note: note.unwrap_or_default().to_owned(),
            r#ref: reference,
            ..Default::default()
        };
        match self {
            Self::Profile(_) => req.kind = ReportKind::Profile as i32,
            Self::Badge {
                binding, events, ..
            } => {
                req.kind = ReportKind::P2pBadge as i32;
                req.binding = binding;
                req.p2p_events = events;
            }
            Self::Letter { cid, id, keys, .. } => {
                let earlier = matches!(scope, ForwardScope::Earlier);
                let rows = sqlx::query("SELECT o.id,b.from_addr,o.ts FROM letter_box b
                    JOIN letter_objects o ON o.cid=b.cid AND o.id=b.id
                    JOIN letter_objects target ON target.cid=b.cid AND target.id=$3
                    WHERE b.username=$1 AND b.cid=$2 AND b.from_addr=$4 AND b.hidden=0 AND b.mod_removed=0
                    AND (o.id=$3 OR ($5=1 AND o.ts<target.ts))
                    ORDER BY o.ts DESC,o.id DESC LIMIT 20")
                    .bind(reporter).bind(&cid).bind(&id).bind(&subject).bind(i64::from(earlier))
                    .fetch_all(&state.db).await?;
                let held = rows
                    .iter()
                    .map(|r| {
                        Ok(HeldMessage {
                            id: r.try_get("id")?,
                            author: r.try_get("from_addr")?,
                            order: r.try_get("ts")?,
                        })
                    })
                    .collect::<sqlx::Result<Vec<_>>>()?;
                if !held.iter().any(|m| m.id == id) {
                    return Err(not_found());
                }
                let choice = ForwardChoice {
                    subject: subject.clone(),
                    reason,
                    reported: vec![id],
                    with_earlier: earlier,
                    note: note.map(str::to_owned),
                    include_note: note.is_some(),
                    reference: req.r#ref,
                };
                req = pb::decode_ranged(&forward_body(&choice, &held), MAX_BODY)
                    .map_err(|_| invalid())?;
                for message_id in &req.message_ids {
                    if let Some(key) = keys.iter().find(|k| k.id == *message_id) {
                        req.sealed_keys.push(pb::SealedKey {
                            message_id: message_id.clone(),
                            key: key.key.clone(),
                        });
                    }
                    if req.annotation_ids.len() < REPORT_IDS_MAX {
                        let ids = sqlx::query_scalar::<_, String>(
                            "SELECT a.aid FROM letter_anns a
                            JOIN letter_ann_box b ON b.aid=a.aid WHERE b.username=$1 AND b.parked=0
                            AND a.id=$2 AND a.actor=$3 AND a.kind IN ('edit','react')
                            ORDER BY a.ts DESC,a.aid DESC LIMIT $4",
                        )
                        .bind(reporter)
                        .bind(message_id)
                        .bind(&subject)
                        .bind((REPORT_IDS_MAX - req.annotation_ids.len()) as i64)
                        .fetch_all(&state.db)
                        .await?;
                        req.annotation_ids.extend(ids);
                    }
                }
            }
        }
        if req.encoded_len() > MAX_BODY || !intake::valid(&req) {
            return Err(invalid());
        }
        Ok(Forward {
            lifetime: i64::from(state.limits.fed_outbox_days) * DAY,
            host: host.to_owned(),
            request: req,
        })
    }
}

impl Forward {
    pub(crate) async fn enqueue(
        self,
        conn: &mut AnyConnection,
        report: i64,
        now: i64,
    ) -> sqlx::Result<()> {
        let id: i64 = sqlx::query_scalar(
            "INSERT INTO fed_outbox(host,service,method,body,next_at,created_at,expires_at)
              VALUES($1,'reports',$2,$3,$4,$4,$5) RETURNING id",
        )
        .bind(&self.host)
        .bind(METHOD)
        .bind(self.request.encode_to_vec())
        .bind(now)
        .bind(now + self.lifetime)
        .fetch_one(&mut *conn)
        .await?;
        sqlx::query(
            "INSERT INTO fed_report_forwards(report_id,host,outbox_id,ref) VALUES($1,$2,$3,$4)",
        )
        .bind(report)
        .bind(self.host)
        .bind(id)
        .bind(self.request.r#ref)
        .execute(conn)
        .await?;
        Ok(())
    }
}

struct Job {
    id: i64,
    lease: String,
    host: String,
    body: Vec<u8>,
    expires: i64,
    attempts: i64,
}

async fn claim(db: &Db, now: i64) -> sqlx::Result<Option<Job>> {
    let lease = B64
        .encode(random::array::<16>().map_err(|_| sqlx::Error::Protocol("random failure".into()))?);
    let row = sqlx::query(
        "UPDATE fed_outbox SET state='leased',leased_by=$1,lease_until=$2
        WHERE id=(SELECT id FROM fed_outbox WHERE service='reports' AND method=$3 AND next_at<=$4
        AND state IN ('pending','leased','held') AND lease_until<=$4 ORDER BY next_at,id LIMIT 1)
        AND state IN ('pending','leased','held') AND lease_until<=$4 AND next_at<=$4
        RETURNING id,host,body,expires_at,attempts",
    )
    .bind(&lease)
    .bind(now + LEASE)
    .bind(METHOD)
    .bind(now)
    .fetch_optional(db)
    .await?;
    row.map(|row| {
        Ok(Job {
            id: row.try_get("id")?,
            lease,
            host: row.try_get("host")?,
            body: row.try_get("body")?,
            expires: row.try_get("expires_at")?,
            attempts: row.try_get("attempts")?,
        })
    })
    .transpose()
}

enum Outcome {
    Received,
    Failed(&'static str),
    Retry(&'static str, Option<i64>),
    Held(Option<i64>),
}

fn receipt(bytes: &[u8]) -> Outcome {
    if pb::decode::<ForwardResponse>(bytes, ACK_MAX).is_ok_and(|r| r.received) {
        Outcome::Received
    } else {
        Outcome::Retry("Invalid report receipt", None)
    }
}

async fn send(state: &AppState, job: &mut Job) -> sqlx::Result<Outcome> {
    let now = state.clock.unix();
    if now >= job.expires {
        return Ok(Outcome::Failed("Report forwarding expired"));
    }
    let Some(peer) = peers::origin(&job.host) else {
        return Ok(Outcome::Failed("Invalid destination"));
    };
    let settings = Settings::cached(&state.db).await;
    if !settings.fed || local_host(state).is_none() {
        return Ok(Outcome::Held(None));
    }
    if let Some(row) = peers::read(&state.db, &job.host).await? {
        if settings.fed_allowlist && !row.allowed {
            return Ok(Outcome::Held(None));
        }
        let gate = if health::needs_hello(&row.health, now) {
            health::refresh_gate(&row.health, Service::Reports, now)
        } else {
            health::gate(
                &row.health,
                peers::local_caps(),
                Service::Reports,
                Dir::Out,
                now,
                None,
            )
        };
        if let Gate::No { why, until } = gate {
            if why == Why::RefusedByThem {
                return Ok(Outcome::Failed("Report forwarding refused"));
            }
            return Ok(Outcome::Held(until));
        }
    }
    Ok(
        match outgoing::call(state, &peer, METHOD, std::mem::take(&mut job.body), ACK_MAX).await {
            Ok(bytes) => receipt(&bytes),
            Err(e) if e.permanent => Outcome::Failed(e.message),
            Err(e) => Outcome::Retry(e.message, e.until),
        },
    )
}

async fn settle(db: &Db, job: &Job, outcome: Outcome, now: i64) -> sqlx::Result<()> {
    let (status, error, next, attempted) = match outcome {
        Outcome::Received => ("done", None, None, true),
        Outcome::Failed(error) => ("failed", Some(error), None, true),
        Outcome::Held(until) => ("held", None, Some(until.unwrap_or(now + 60)), false),
        Outcome::Retry(error, until) => {
            let delay = (5_i64 << job.attempts.clamp(0, 10)).min(3600);
            (
                "pending",
                Some(error),
                Some((now + delay).max(until.unwrap_or(0))),
                true,
            )
        }
    };
    let mut tx = db::begin_write(db).await?;
    let n = sqlx::query(
        "UPDATE fed_outbox SET state=$1,last_error=$2,next_at=$3,attempts=attempts+$4,
        finished_at=$5,leased_by=NULL,lease_until=0,body=CASE WHEN $6=1 THEN $7 ELSE body END
        WHERE id=$8 AND leased_by=$9 AND state='leased' AND lease_until>$10",
    )
    .bind(status)
    .bind(error)
    .bind(next.unwrap_or(now).max(now + 1).min(job.expires))
    .bind(i64::from(attempted))
    .bind(next.is_none().then_some(now))
    .bind(i64::from(next.is_none()))
    .bind(Vec::<u8>::new())
    .bind(job.id)
    .bind(&job.lease)
    .bind(now)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if n == 1 && next.is_none() {
        sqlx::query("UPDATE fed_report_forwards SET state=$1,finished_at=$2 WHERE outbox_id=$3")
            .bind(if status == "done" {
                "received"
            } else {
                "failed"
            })
            .bind(now)
            .bind(job.id)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

pub(crate) async fn deliver_due(state: &AppState) -> sqlx::Result<bool> {
    let Some(mut job) = claim(&state.db, state.clock.unix()).await? else {
        return Ok(false);
    };
    let result = send(state, &mut job).await?;
    settle(&state.db, &job, result, state.clock.unix()).await?;
    Ok(true)
}

pub(crate) async fn sweep(db: &Db, now: i64) -> sqlx::Result<()> {
    sqlx::query(
        "DELETE FROM fed_report_hold WHERE id IN
        (SELECT id FROM fed_report_hold WHERE until<$1 ORDER BY until LIMIT 500)",
    )
    .bind(now)
    .execute(db)
    .await?;
    sqlx::query(
        "DELETE FROM fed_outbox WHERE id IN
        (SELECT id FROM fed_outbox WHERE finished_at<$1 ORDER BY finished_at LIMIT 500)",
    )
    .bind(now - 7 * DAY)
    .execute(db)
    .await?;
    sqlx::query("DELETE FROM fed_report_stats WHERE day<$1")
        .bind(now.div_euclid(DAY) - 30)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::each_db;

    #[tokio::test]
    async fn only_the_current_lease_and_a_positive_ack_can_finish_a_forward() {
        for (state, temp) in each_db("fed_report_lease").await {
            let now = state.clock.unix();
            let mut tx = db::begin_write(&state.db).await.unwrap();
            let id = sqlx::query_scalar("INSERT INTO reports(kind,target_kind,target_key,form,form_label,reason,snapshot,created_at,updated_at)
                VALUES('instance','user','u:bob@writer.example','user','User','spam','{}',1,1) RETURNING id")
                .fetch_one(&mut *tx).await.unwrap();
            let forward = Forward {
                host: "writer.example".into(),
                lifetime: DAY,
                request: ForwardRequest {
                    subject: "bob@writer.example".into(),
                    r#ref: vec![3; 16],
                    ..Default::default()
                },
            };
            forward.enqueue(&mut tx, id, now).await.unwrap();
            tx.commit().await.unwrap();
            let db = &state.db;
            let first = claim(db, now).await.unwrap().unwrap();
            assert!(claim(db, now + LEASE - 1).await.unwrap().is_none());
            let second = claim(db, now + LEASE).await.unwrap().unwrap();
            assert_eq!(first.body, second.body);
            settle(db, &first, Outcome::Received, now + LEASE)
                .await
                .unwrap();
            settle(db, &second, receipt(&[]), now + LEASE + 1)
                .await
                .unwrap();
            let status: String = sqlx::query_scalar("SELECT state FROM fed_report_forwards")
                .fetch_one(db)
                .await
                .unwrap();
            assert_eq!(status, "queued");
            let last = claim(db, now + LEASE + 10).await.unwrap().unwrap();
            let answer = ForwardResponse { received: true }.encode_to_vec();
            settle(db, &last, receipt(&answer), now + LEASE + 11)
                .await
                .unwrap();
            let row:(String,i64) = sqlx::query_as("SELECT f.state, CAST(length(o.body) AS BIGINT) FROM fed_report_forwards f JOIN fed_outbox o ON o.id=f.outbox_id")
                .fetch_one(db).await.unwrap();
            assert_eq!(row, ("received".into(), 0));
            sweep(db, now + 8 * DAY).await.unwrap();
            let status: String =
                sqlx::query_scalar("SELECT state FROM fed_report_forwards WHERE outbox_id IS NULL")
                    .fetch_one(db)
                    .await
                    .unwrap();
            assert_eq!(status, "received");
            temp.done(state).await;
        }
    }
}
