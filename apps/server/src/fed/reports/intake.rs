//! Count only committed cases. The rolling windows and duplicate checks
//! survive a restart and apply across all writers serving this instance.
use std::collections::BTreeSet;

use rchat_fed::{
    registry::budget_domain,
    reports::{PER_HOST_UNCHECKED, SUBJECT_DOMAIN_DAY, SUBJECT_HOST_DAY},
};
use sqlx::AnyConnection;

use super::*;

pub(super) fn valid(req: &ForwardRequest) -> bool {
    if req.reason() == ReportReason::Unspecified || req.note.contains('\0') {
        return false;
    }
    let letter = !req.message_ids.is_empty()
        || !req.annotation_ids.is_empty()
        || !req.sealed_keys.is_empty();
    let badge = !req.binding.is_empty() || !req.p2p_events.is_empty();
    match req.kind() {
        ReportKind::Unspecified => false,
        ReportKind::Profile => !letter && !badge,
        ReportKind::P2pBadge => !letter && !req.binding.is_empty() && req.binding.len() <= 16384,
        ReportKind::Letter => {
            let mut ids = BTreeSet::new();
            let mut keys = BTreeSet::new();
            !badge
                && !req.message_ids.is_empty()
                && req.message_ids.iter().chain(&req.annotation_ids).all(|id| {
                    !id.is_empty()
                        && id.len() <= 64
                        && id
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
                        && ids.insert(id)
                })
                && req.sealed_keys.iter().all(|k| {
                    k.key.len() == 32
                        && req.message_ids.contains(&k.message_id)
                        && keys.insert(&k.message_id)
                })
        }
    }
}

fn kind_name(kind: ReportKind) -> &'static str {
    match kind {
        ReportKind::Letter => "letter",
        ReportKind::Profile => "profile",
        ReportKind::P2pBadge => "p2p_badge",
        ReportKind::Unspecified => unreachable!("validated report"),
    }
}

fn reason_name(reason: ReportReason) -> &'static str {
    match reason {
        ReportReason::Spam => "spam",
        ReportReason::Harassment => "harassment",
        ReportReason::Illegal => "illegal",
        ReportReason::Other | ReportReason::Unspecified => "other",
    }
}

async fn budget(
    conn: &mut AnyConnection,
    host: &str,
    domain: &str,
    req: &ForwardRequest,
    checked_ids: Option<&str>,
    state: &AppState,
    now: i64,
) -> sqlx::Result<Taken> {
    let after = now - DAY;
    if sqlx::query("SELECT 1 FROM fed_reports_in WHERE host=$1 AND ref=$2")
        .bind(host)
        .bind(&req.r#ref)
        .fetch_optional(&mut *conn)
        .await?
        .is_some()
    {
        return Ok(Taken::Duplicate);
    }
    let (stored, by_host, unchecked): (i64, i64, i64) = sqlx::query_as(
        "SELECT COUNT(*),COUNT(CASE WHEN host=$1 THEN 1 END),
         COUNT(CASE WHEN host=$1 AND checked_ids IS NULL THEN 1 END)
         FROM fed_reports_in WHERE domain=$2 AND created_at>$3",
    )
    .bind(host)
    .bind(domain)
    .bind(after)
    .fetch_one(&mut *conn)
    .await?;
    let host_limit = i64::from(state.limits.fed_reports_per_host_day);
    if stored >= host_limit * 4 || by_host >= host_limit {
        return Ok(Taken::Dropped);
    }
    if let Some(ids) = checked_ids {
        let (all, from_domain, from_host, repeats): (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT COUNT(*),COUNT(CASE WHEN domain=$1 THEN 1 END),COUNT(CASE WHEN host=$2 THEN 1 END),
             COUNT(CASE WHEN host=$2 AND checked_ids=$3 THEN 1 END)
             FROM fed_reports_in WHERE subject=$4 AND created_at>$5 AND checked_ids IS NOT NULL")
            .bind(domain).bind(host).bind(ids).bind(&req.subject).bind(after)
            .fetch_one(&mut *conn).await?;
        if repeats > 0 {
            return Ok(Taken::Duplicate);
        }
        if all >= i64::from(state.limits.fed_reports_per_subject_day)
            || from_domain >= SUBJECT_DOMAIN_DAY as i64
            || from_host >= SUBJECT_HOST_DAY as i64
        {
            return Ok(Taken::Dropped);
        }
    } else if unchecked >= PER_HOST_UNCHECKED as i64 {
        return Ok(Taken::Dropped);
    }
    Ok(Taken::Stored)
}

pub(super) async fn store(
    state: &AppState,
    host: &str,
    username: &str,
    req: &ForwardRequest,
    body: &[u8],
) -> sqlx::Result<Taken> {
    let now = state.clock.unix();
    let domain = budget_domain(host.split(':').next().unwrap_or(host), true);
    let mut tx = db::begin_write(&state.db).await?;
    let mut items = evidence::check(state, &mut tx, host, req, now).await?;
    // A list view must never include text, content keys, recipient lists or
    // badge tokens. Re-open a checked item only on authorized detail access.
    for item in &mut items {
        item.content = None;
    }
    let ids: BTreeSet<_> = items
        .iter()
        .filter(|item| item.state == "checked")
        .map(|item| item.id.as_str())
        .collect();
    let checked_ids = (!ids.is_empty())
        .then(|| serde_json::to_string(&ids))
        .transpose()
        .map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
    if !db::is_sqlite(&state.db) {
        // A fixed lock order prevents two different hosts in one domain, or
        // two domains reporting one subject, from racing the last slot.
        for key in [
            format!("report-domain/{domain}"),
            format!("report-subject/{}", req.subject),
        ] {
            sqlx::query("SELECT COUNT(*) FROM pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }
    }
    let outcome = budget(
        &mut tx,
        host,
        domain,
        req,
        checked_ids.as_deref(),
        state,
        now,
    )
    .await?;
    if outcome == Taken::Stored {
        let checks =
            serde_json::to_string(&items).map_err(|e| sqlx::Error::Protocol(e.to_string()))?;
        sqlx::query("INSERT INTO fed_reports_in(host,domain,ref,kind,subject,username,reason,note,request,checked,checked_ids,created_at,updated_at)
              VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$12)")
            .bind(host).bind(domain).bind(&req.r#ref).bind(kind_name(req.kind()))
            .bind(&req.subject).bind(username).bind(reason_name(req.reason()))
            .bind((!req.note.is_empty()).then_some(&req.note)).bind(body).bind(checks)
            .bind(checked_ids).bind(now).execute(&mut *tx).await?;
    } else {
        sqlx::query(
            "INSERT INTO fed_report_stats(day,dropped,duplicates) VALUES($1,$2,$3)
            ON CONFLICT(day) DO UPDATE SET dropped=fed_report_stats.dropped+excluded.dropped,
            duplicates=fed_report_stats.duplicates+excluded.duplicates",
        )
        .bind(now.div_euclid(DAY))
        .bind(i64::from(outcome == Taken::Dropped))
        .bind(i64::from(outcome == Taken::Duplicate))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(outcome)
}
