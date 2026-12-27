//! Shared rate limits for authenticated calls. A busy pool does not count as
//! a peer ignoring its own backoff. Redis-backed instances share the counters.
use std::{collections::BTreeMap, sync::LazyLock, time::Duration};

use rchat_fed::{
    levels::Service,
    registry::{budget_domain, fit_budgets},
};

use super::peers::SERVICES;
use crate::{
    api::budget::{self, Slot, Slots},
    limits::{Limits, bucket::Policy, shared::Rate},
    state::AppState,
};

static IN: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_in", 100_000));
static OUT: LazyLock<Rate> = LazyLock::new(|| Rate::new("fed_out", 100_000));
static CONNECTIONS: LazyLock<Slots> = LazyLock::new(Slots::default);

pub(super) fn server_grant(state: &AppState, host: &str) -> u32 {
    let members = super::servers::stream::live_members(state, host);
    state.limits.fed_servers_calls(members)
}

pub(super) fn advertised(limits: &Limits) -> BTreeMap<Service, u32> {
    // Reserve a call for every enabled service before scaling down, so even
    // the minimum total can negotiate and perform a call.
    let mut left = limits.fed_calls_per_host_minute;
    let mut shares = BTreeMap::new();
    for service in SERVICES {
        let mut calls = match service {
            Service::Core => 10,
            Service::Letters | Service::LetterFiles => 120,
            Service::LetterKeys => limits.fed_letter_keys_per_host_minute,
            Service::Invites => limits.fed_invites_per_host_minute,
            Service::Profiles => limits.fed_profiles_per_host_minute,
            Service::Directory => limits.fed_directory_per_host_minute,
            Service::Reports | Service::AppLinks | Service::Apps => 20,
            Service::Servers | Service::Rooms => limits.fed_servers_calls_per_host_minute,
        };
        if !service.separate_budget() {
            calls = calls.saturating_sub(1);
            left = left.saturating_sub(1);
        }
        shares.insert(service, calls);
    }
    let mut budgets = fit_budgets(left, &shares);
    for (svc, calls) in &mut budgets {
        if !svc.separate_budget() {
            *calls += 1;
        }
    }
    budgets
}

fn minute(limit: u32) -> Policy {
    Policy::Window {
        limit,
        window: Duration::from_secs(60),
    }
}

pub(super) enum Limited {
    Host(Duration),
    Shared(Duration),
}

pub(super) async fn inbound(state: &AppState, host: &str, svc: Service) -> Result<(), Limited> {
    let limits = &state.limits;
    let cap = if svc == Service::Servers {
        server_grant(state, host)
    } else {
        advertised(limits).get(&svc).copied().unwrap_or(0)
    };
    IN.take(state, &format!("{}:{host}", svc.name()), minute(cap), 1.0)
        .await
        .map_err(Limited::Host)?;
    if svc.separate_budget() {
        return Ok(());
    }
    // The advertised service budgets sum to at most the overall cap. Keep
    // the total too, for windows crossing a service's first-use boundary.
    IN.take(
        state,
        &format!("host:{host}"),
        minute(limits.fed_calls_per_host_minute),
        1.0,
    )
    .await
    .map_err(Limited::Host)?;
    if let Some(ip) = budget::client() {
        IN.take(
            state,
            &format!("net:{}", budget::wide(ip)),
            minute(limits.fed_calls_per_network_minute),
            1.0,
        )
        .await
        .map_err(Limited::Shared)?;
    }
    // A private suffix can pool strangers while giving established tenants
    // independent budgets. Most domains have the same boundary in both lists.
    let cold = budget_domain(host, true) == budget_domain(host, false)
        || super::lookup::cold_host(state, host).await.unwrap_or(true);
    IN.take(
        state,
        &format!("domain:{}", budget_domain(host, cold)),
        minute(limits.fed_calls_per_domain_minute),
        1.0,
    )
    .await
    .map_err(Limited::Shared)
}

pub(super) async fn pace(
    state: &AppState,
    host: &str,
    svc: Service,
    calls: Option<u32>,
) -> Result<(), Duration> {
    let Some(calls) = calls else { return Ok(()) };
    if calls == 0 {
        return Err(Duration::from_secs(60));
    }
    OUT.take(state, &format!("{}:{host}", svc.name()), minute(calls), 1.0)
        .await
}

pub(super) fn connections(state: &AppState, host: &str) -> Option<(Slot, Slot)> {
    let pool = crate::db::pool_key(&state.db);
    let total = CONNECTIONS.enter(pool.clone(), state.limits.fed_out_conns)?;
    let peer = CONNECTIONS.enter(
        format!("{pool}\n{host}"),
        state.limits.fed_out_conns_per_host,
    )?;
    Some((total, peer))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::test_util::{done, temp_state};
    use rchat_fed::registry::budgets_fit;
    use std::sync::Arc;

    #[test]
    fn minimum_budget_keeps_calls_possible_and_relay_independent() {
        let limits = Limits {
            fed_calls_per_host_minute: 10,
            ..Default::default()
        };
        let caps = advertised(&limits);
        assert!(budgets_fit(limits.fed_calls_per_host_minute, &caps));
        assert!(caps.values().all(|v| *v > 0));
        assert_eq!(
            caps[&Service::Servers],
            limits.fed_servers_calls_per_host_minute
        );
    }

    #[tokio::test]
    async fn calls_are_paced_by_host_and_a_busy_pool_does_not_charge_strikes() {
        let (state, path) = temp_state("fed_pacing").await;
        let state = state.with_limits(Arc::new(Limits {
            fed_calls_per_domain_minute: 1,
            fed_out_conns_per_host: 1,
            ..Default::default()
        }));
        let svc = Service::Letters;
        let first = "a.example.org";
        let second = "b.example.org";
        assert!(inbound(&state, first, svc).await.is_ok());
        assert!(matches!(
            inbound(&state, second, svc).await,
            Err(Limited::Shared(_))
        ));
        assert!(inbound(&state, "c.example.com", svc).await.is_ok());
        assert!(pace(&state, first, svc, Some(1)).await.is_ok());
        assert!(pace(&state, first, svc, Some(1)).await.is_err());
        assert!(pace(&state, second, svc, Some(1)).await.is_ok());
        let active = connections(&state, first).unwrap();
        assert!(connections(&state, first).is_none());
        assert!(connections(&state, second).is_some());
        drop(active);
        assert!(connections(&state, first).is_some());
        done(state, path).await;
    }
}
