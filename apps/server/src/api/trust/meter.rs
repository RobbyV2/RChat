//! What copies share through Redis: each token's spent units, flushed once a second, and the
//! solutions already used. A copy whose Redis doesn't answer counts alone for 30 seconds.

use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rchat_pow::service::Spend;
use tokio::time::Instant;

use crate::limits::shared::Shared;
use crate::state::AppState;

/// How long one Redis call may take.
const ANSWER: Duration = Duration::from_millis(50);
/// How long a copy counts alone after Redis did not answer.
const ALONE: Duration = Duration::from_secs(30);

/// Whether this copy asks Redis, and when it may again after a miss.
#[derive(Default)]
pub struct Link {
    skip_until: Mutex<Option<Instant>>,
}

impl Link {
    fn up(&self) -> bool {
        self.skip_until
            .lock()
            .map(|until| until.is_none_or(|until| Instant::now() >= until))
            .unwrap_or(true)
    }

    fn missed(&self, what: &str, e: impl std::fmt::Display) {
        if let Ok(mut until) = self.skip_until.lock() {
            if until.is_none_or(|t| Instant::now() >= t) {
                tracing::warn!(
                    "proof of work counts on this copy alone for 30 s: Redis did not answer {what}: {e}"
                );
            }
            *until = Some(Instant::now() + ALONE);
        }
    }
}

fn spent_key(prefix: &str, id: &[u8; 16]) -> String {
    format!("{prefix}:pow:use:{}", URL_SAFE_NO_PAD.encode(id))
}

/// Adds what this copy spent to the shared counts, and reads back each count.
async fn add(shared: &Shared, spends: &[Spend]) -> redis::RedisResult<Vec<u32>> {
    let mut pipe = redis::pipe();
    for Spend { id, units, until } in spends {
        let key = spent_key(shared.prefix(), id);
        pipe.cmd("INCRBY").arg(&key).arg(*units);
        pipe.cmd("EXPIREAT").arg(&key).arg(*until).ignore();
    }
    let mut conn = shared.conn();
    let totals: Vec<i64> = pipe.query_async(&mut conn).await?;
    Ok(totals
        .into_iter()
        .map(|n| u32::try_from(n.max(0)).unwrap_or(u32::MAX))
        .collect())
}

/// Sends what this copy spent since the last flush and takes back what every copy spent.
pub async fn flush(state: &AppState, shared: &Shared) {
    let link = &state.trust.link;
    if !link.up() {
        return;
    }
    let spends = state.trust.with(|trust| trust.meter_drain());
    if spends.is_empty() {
        return;
    }
    match tokio::time::timeout(ANSWER, add(shared, &spends)).await {
        Ok(Ok(totals)) => state.trust.with(|trust| {
            for (spend, total) in spends.iter().zip(totals) {
                trust.meter_settle(spend.id, total);
            }
        }),
        Ok(Err(e)) => {
            state.trust.with(|trust| trust.meter_restore(&spends));
            link.missed("a token count", e);
        }
        Err(e) => {
            state.trust.with(|trust| trust.meter_restore(&spends));
            link.missed("a token count", e);
        }
    };
}

/// What every copy spent of the token `id`, as the shared count says. None without a Redis, when
/// it does not answer in time (the copy then counts alone), or before any copy flushed a unit.
pub async fn shared_count(state: &AppState, id: &[u8; 16]) -> Option<u32> {
    let shared = state.bus.as_ref().map(crate::bus::Bus::shared)?;
    let link = &state.trust.link;
    if !link.up() {
        return None;
    }
    let mut conn = shared.conn();
    let mut cmd = redis::cmd("GET");
    cmd.arg(spent_key(shared.prefix(), id));
    match tokio::time::timeout(ANSWER, cmd.query_async::<Option<i64>>(&mut conn)).await {
        Ok(Ok(count)) => count.map(|n| u32::try_from(n.max(0)).unwrap_or(u32::MAX)),
        Ok(Err(e)) => {
            link.missed("a token count", e);
            None
        }
        Err(e) => {
            link.missed("a token count", e);
            None
        }
    }
}

/// Marks the solution `r` used on every copy until `until`. False when another copy (or this
/// one) used it first. True when Redis does not answer: this copy's own set decides then.
pub async fn first_use(state: &AppState, r: &str, until: u64) -> bool {
    let Some(shared) = state.bus.as_ref().map(crate::bus::Bus::shared) else {
        return true;
    };
    let link = &state.trust.link;
    if !link.up() {
        return true;
    }
    let mut conn = shared.conn();
    let key = format!("{}:pow:spent:{r}", shared.prefix());
    let mut cmd = redis::cmd("SET");
    cmd.arg(&key).arg(1).arg("NX").arg("EXAT").arg(until);
    let set = cmd.query_async::<Option<String>>(&mut conn);
    match tokio::time::timeout(ANSWER, set).await {
        Ok(Ok(stored)) => stored.is_some(),
        Ok(Err(e)) => {
            link.missed("a used solution", e);
            true
        }
        Err(e) => {
            link.missed("a used solution", e);
            true
        }
    }
}

/// Flushes this copy's counts every second while the instance has a Redis.
pub fn spawn(state: &AppState) -> Option<tokio::task::JoinHandle<()>> {
    let shared = state.bus.as_ref()?.shared();
    state.trust.share(true);
    let state = state.clone();
    Some(tokio::spawn(async move {
        let mut every = tokio::time::interval(Duration::from_secs(1));
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            every.tick().await;
            flush(&state, &shared).await;
        }
    }))
}

#[cfg(test)]
mod tests;
