//! Count attempts before DNS and keep permits until the response is consumed.
use super::*;
use crate::{
    api::budget::{self, Slot, Slots},
    limits::{bucket::Policy, shared::Rate},
};
use std::{sync::LazyLock, time::Duration};

static RATE: LazyLock<Rate> = LazyLock::new(|| Rate::new("activitypub_transport", 100_000));
static ACTIVE: LazyLock<Slots> = LazyLock::new(Slots::default);

async fn take(state: &AppState, key: &str, limit: u32, seconds: u64) -> Result<(), ApiError> {
    let rule = Policy::Window {
        limit,
        window: Duration::from_secs(seconds),
    };
    RATE.take(state, key, rule, 1.0)
        .await
        .map_err(|wait| ApiError::rate("Too many ActivityPub requests.", Some(wait.as_secs() + 1)))
}

pub(super) async fn lookup(state: &AppState, host: &str, uid: Option<i64>) -> Result<(), ApiError> {
    let limits = &state.limits;
    if let Some(uid) = uid {
        take(
            state,
            &format!("lookup:{uid}"),
            limits.fed_lookups_per_account_hour,
            3600,
        )
        .await?;
    }
    if !cache::known_host(state, host).await? {
        if let Some(uid) = uid {
            take(
                state,
                &format!("cold:{uid}"),
                limits.fed_lookup_new_hosts_per_account_hour as u32,
                3600,
            )
            .await?;
        }
        take(
            state,
            "cold",
            limits.fed_lookup_new_hosts_per_minute as u32,
            60,
        )
        .await?;
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    WebFinger,
    Actor,
    Delivery,
}

pub(super) async fn enter(
    state: &AppState,
    url: &Url,
    kind: Kind,
) -> Result<(Slot, Slot), ApiError> {
    let host = url.authority();
    let domain = rchat_fed::registry::budget_domain(url.domain().ok_or_else(invalid)?, true);
    let limits = &state.limits;
    let pool = db::pool_key(&state.db);
    let busy = || ApiError::rate("ActivityPub is busy.", Some(1));
    let global = ACTIVE
        .enter(pool.clone(), limits.fed_out_conns)
        .ok_or_else(busy)?;
    let peer = ACTIVE
        .enter(format!("{pool}\n{host}"), limits.fed_out_conns_per_host)
        .ok_or_else(busy)?;
    take(
        state,
        &format!("host:{host}"),
        limits.fed_calls_per_host_minute,
        60,
    )
    .await?;
    take(
        state,
        &format!("domain:{domain}"),
        limits.fed_calls_per_domain_minute,
        60,
    )
    .await?;
    if kind != Kind::Delivery {
        take(
            state,
            &format!("profile:{host}"),
            limits.fed_profiles_per_host_minute,
            60,
        )
        .await?;
    }
    if kind == Kind::Actor {
        if let Some(ip) = budget::client() {
            take(
                state,
                &format!("keys:{}", budget::wide(ip)),
                limits.fed_key_fetches_per_network_minute as u32,
                60,
            )
            .await?;
        }
        take(state, "keys", limits.fed_key_fetches_per_minute as u32, 60).await?;
    }
    Ok((global, peer))
}

pub(super) async fn networks(
    state: &AppState,
    checked: &crate::net_guard::Checked,
) -> Result<(), ApiError> {
    let networks: std::collections::BTreeSet<_> = checked
        .public_pins()
        .iter()
        .map(|address| budget::wide(address.ip()))
        .collect();
    for network in networks {
        take(
            state,
            &format!("destination:{network}"),
            state.limits.fed_calls_per_network_minute,
            60,
        )
        .await?;
    }
    Ok(())
}
