//! Share failed registration-code checks across server copies. Keep the
//! process-local counters active even when Redis is temporarily unavailable.

use super::{ApiError, AppState, budget};
use crate::limits::shared::Shared;
use crate::ws::LogGate;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use std::net::IpAddr;
use std::sync::atomic::Ordering;
use std::time::Duration;

static MISSED: LogGate = LogGate::new(Duration::from_secs(60), |n| {
    tracing::warn!("{n} more registration attempts counted locally while Redis was unavailable")
});

pub(super) struct Peer {
    shared: Shared,
    address: String,
    network: String,
}

impl Peer {
    pub(super) fn new(
        state: &AppState,
        ip: IpAddr,
        pepper: &[u8],
    ) -> Result<Option<Self>, ApiError> {
        let Some(bus) = state.bus.as_ref() else {
            return Ok(None);
        };
        let shared = bus.shared();
        // Only opaque, per-instance buckets reach Redis. No code or raw IP.
        let bucket = |kind: &str, ip: IpAddr| -> Result<String, ApiError> {
            let mut mac =
                <Hmac<Sha256> as KeyInit>::new_from_slice(pepper).map_err(ApiError::internal)?;
            mac.update(b"rchat-registration-budget-v1\0");
            mac.update(kind.as_bytes());
            mac.update(ip.to_string().as_bytes());
            Ok(hex::encode(&mac.finalize().into_bytes()[..16]))
        };
        Ok(Some(Self {
            shared,
            address: bucket("address", budget::group(ip))?,
            network: bucket("network", budget::wide(ip))?,
        }))
    }

    pub(super) async fn apply(&self, state: &AppState, op: &str) -> u64 {
        let now = state.clock.unix();
        let skip = &state.registration.skip_shared_until;
        if skip.load(Ordering::Relaxed) > now {
            return 0;
        }
        let root = format!("{}:regcode:{{regcode}}", self.shared.prefix());
        let mut conn = self.shared.conn();
        let mut cmd = redis::cmd("EVAL");
        cmd.arg(include_str!("backoff.lua"))
            .arg(5)
            .arg(format!("{root}:a:{}", self.address))
            .arg(format!("{root}:n:{}", self.network))
            .arg(format!("{root}:a-wait:{}", self.address))
            .arg(format!("{root}:n-wait:{}", self.network))
            .arg(format!("{root}:hot"))
            .arg(op)
            .arg(format!("{:032x}", rand::random::<u128>()))
            .arg(state.limits.code_tries_per_address_hour)
            .arg(state.limits.code_tries_per_network_hour);
        match tokio::time::timeout(
            Duration::from_millis(500),
            cmd.query_async::<u64>(&mut conn),
        )
        .await
        {
            Ok(Ok(wait)) => wait,
            _ => {
                skip.store(now.saturating_add(5), Ordering::Relaxed);
                if MISSED.admit(tokio::time::Instant::now()) {
                    tracing::warn!(
                        "registration attempts counted locally while Redis was unavailable"
                    );
                }
                0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use std::sync::Arc;

    #[tokio::test]
    #[ignore = "needs a Redis-protocol server at REDIS_URL"]
    async fn across_copies_waits_refunds_and_network_limits_share_the_same_window() {
        let Some(url) = crate::config::test_env("REDIS_URL") else {
            return;
        };
        let (state, path) = temp_state("registration_redis").await;
        let state = state.with_limits(Arc::new(crate::limits::Limits {
            code_tries_per_address_hour: 10,
            code_tries_per_network_hour: 12,
            ..Default::default()
        }));
        let prefix = format!("rchat-code-test-{:016x}", rand::random::<u64>());
        let connect = |address: &str| {
            let client = redis::Client::open(url.as_str()).unwrap();
            let conn = client
                .get_connection_manager_lazy(Default::default())
                .unwrap();
            Peer {
                shared: Shared::new(conn, &prefix),
                address: address.to_string(),
                network: "same-network".into(),
            }
        };
        let first = connect("one");
        let second = connect("one");
        let nearby = connect("two");
        for _ in 0..11 {
            first.apply(&state, "fail").await;
        }
        assert!(second.apply(&state, "check").await > 0);
        assert_eq!(nearby.apply(&state, "check").await, 0);
        second.apply(&state, "refund").await;
        assert_eq!(first.apply(&state, "check").await, 0);
        nearby.apply(&state, "fail").await;
        nearby.apply(&state, "fail").await;
        assert!(first.apply(&state, "check").await > 0);
        let root = format!("{prefix}:regcode:{{regcode}}");
        let mut conn = first.shared.conn();
        let mut cmd = redis::cmd("DEL");
        for key in [
            "a:one",
            "a:two",
            "a-wait:one",
            "a-wait:two",
            "n:same-network",
            "n-wait:same-network",
            "hot",
        ] {
            cmd.arg(format!("{root}:{key}"));
        }
        cmd.query_async::<u64>(&mut conn).await.unwrap();
        done(state, path).await;
    }
}
