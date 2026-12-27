//! Explicitly configured, externally operated hidden services. No discovery,
//! network startup, or health probes. Each process must demonstrate a fresh
//! round trip to its own card through the selected local transport.
mod admin;
mod http;
mod i2p;
mod serve;
#[cfg(test)]
mod tests;
mod tor;

pub(crate) use admin::*;
use http::request;
pub(super) use serve::{hidden_request, serve};

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, ensure};
use rchat_netcard::wire::{
    Route,
    route::{Kind, Surface},
};
use tokio::time::Instant;

use super::cards;
use crate::state::AppState;

const CARD_PATH: &str = "/.well-known/rchat-card";
const MEDIA_TYPE: &str = "application/vnd.rchat.card";
const CHALLENGE: &str = "x-rchat-challenge";
const PROOF: &str = "x-rchat-proof";
const LIFE: i64 = 24 * 3600;

#[derive(Clone, Copy)]
enum Network {
    Tor,
    I2p,
}

impl Network {
    fn name(self) -> &'static str {
        match self {
            Self::Tor => "tor",
            Self::I2p => "i2p",
        }
    }

    fn deadline(self) -> Duration {
        Duration::from_secs(match self {
            Self::Tor => 45,
            Self::I2p => 90,
        })
    }

    fn valid(self, host: &str) -> bool {
        match self {
            Self::Tor => tor::valid_host(host),
            Self::I2p => i2p::valid_host(host),
        }
    }
}

struct Mirror {
    network: Network,
    origin: String,
    host: String,
    endpoint: SocketAddr,
    pending: Mutex<Option<Pending>>,
    approved: Mutex<Option<Approved>>,
}

struct Pending {
    nonce: String,
    proof: String,
    deadline: Instant,
}

struct Approved {
    primary: String,
    instance: String,
    kid: String,
    at: i64,
    deadline: Instant,
}

#[derive(Clone, Default)]
pub(crate) struct Config {
    mirrors: Arc<[Mirror]>,
    // One verification at a time, including the route count check.
    checking: Arc<tokio::sync::Mutex<()>>,
}

impl Config {
    pub(crate) fn parse(
        tor: Option<&str>,
        socks: Option<&str>,
        i2p: Option<&str>,
        proxy: Option<&str>,
    ) -> anyhow::Result<Self> {
        let mut mirrors = Vec::<Mirror>::new();
        for (network, origin, endpoint, pair) in [
            (Network::Tor, tor, socks, "TOR_MIRROR and TOR_CLIENT_SOCKS"),
            (Network::I2p, i2p, proxy, "I2P_MIRROR and I2P_HTTP_PROXY"),
        ] {
            let (origin, raw) = match (origin, endpoint) {
                (None, None) => continue,
                (Some(origin), Some(endpoint)) => (origin, endpoint),
                _ => anyhow::bail!("Set {pair} together"),
            };
            let host = origin
                .strip_prefix("http://")
                .filter(|host| network.valid(host))
                .with_context(|| {
                    format!("{pair} require the exact http:// hidden origin without a port or path")
                })?;
            let endpoint = raw
                .parse::<SocketAddr>()
                .ok()
                .filter(|a| a.port() != 0 && a.to_string() == raw)
                .filter(|a| match a {
                    SocketAddr::V4(v) => *v.ip() == Ipv4Addr::LOCALHOST,
                    SocketAddr::V6(v) => *v.ip() == Ipv6Addr::LOCALHOST && v.scope_id() == 0,
                })
                .with_context(|| {
                    format!("{pair} require a dedicated 127.0.0.1:PORT or [::1]:PORT endpoint")
                })?;
            ensure!(
                !mirrors.iter().any(|m| m.endpoint == endpoint),
                "Each hidden network needs its own local proxy"
            );
            mirrors.push(Mirror {
                network,
                origin: origin.to_owned(),
                host: host.to_owned(),
                endpoint,
                approved: Mutex::default(),
                pending: Mutex::default(),
            });
        }
        Ok(Self {
            mirrors: mirrors.into(),
            ..Self::default()
        })
    }
}

// The issuer, login policy and public HTTPS address stay on the primary.
// In-memory evidence cannot be shared between split server copies.
fn primary(state: &AppState) -> Option<String> {
    let site = &state.instance;
    if state.bus.is_some()
        || site.api_url.is_some()
        || site.ws_url.is_some()
        || site.peerjs_url.is_some()
    {
        return None;
    }
    cards::primary(state)
}

impl Mirror {
    fn until(&self, state: &AppState) -> Option<i64> {
        let approved = self.approved.lock().ok()?;
        let proof = approved.as_ref()?;
        let age = state.clock.unix().saturating_sub(proof.at);
        if !(0..LIFE).contains(&age)
            || Instant::now() >= proof.deadline
            || proof.primary != primary(state)?
            || proof.instance != state.instance.id
            || proof.kid != state.instance.keys.active().kid
        {
            return None;
        }
        proof.at.checked_add(LIFE)
    }

    fn route(&self) -> Route {
        let kind = match self.network {
            Network::Tor => Kind::Onion,
            Network::I2p => Kind::I2p,
        };
        Route {
            kind: kind as i32,
            address: self.origin.clone(),
            serves: vec![Surface::Client as i32],
            weight: 10,
        }
    }
}

/// Only the live card can carry these short-lived, read-only client routes.
/// Its signature must expire no later than the first expiring proof.
pub(super) fn routes(state: &AppState) -> (Vec<Route>, Option<i64>) {
    let mut routes = Vec::new();
    let mut until: Option<i64> = None;
    for mirror in state.hidden.mirrors.iter() {
        if let Some(end) = mirror.until(state) {
            routes.push(mirror.route());
            until = Some(until.map_or(end, |old| old.min(end)));
        }
    }
    (routes, until)
}
