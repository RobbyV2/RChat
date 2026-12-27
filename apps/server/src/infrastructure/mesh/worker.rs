//! One opt-in local radio per configured jobs process. An interrupted write
//! is never retried. The next connection starts with a fresh node inspection.

use rchat_settings::{Env, items as st};
use std::time::Duration;
use tokio::time::{MissedTickBehavior, interval, sleep};

use super::{gateway, node::Endpoint};
use crate::{infrastructure::mesh_options, state::AppState};

const POLL: Duration = Duration::from_secs(5);
const IDLE: Duration = Duration::from_secs(30);

#[derive(Clone, Copy)]
pub(crate) struct Config {
    endpoint: Option<Endpoint>,
    pub(crate) downlink: bool,
    hops: u8,
}

impl Config {
    pub(crate) fn load(env: &Env<'_>) -> anyhow::Result<Self> {
        Ok(Self {
            endpoint: env
                .value(&st::MESH_NODE)
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(Endpoint::parse)
                .transpose()
                .map_err(anyhow::Error::msg)?,
            downlink: env.switch(&st::MESH_DOWNLINK)?,
            hops: env.get(&st::MESH_HOP_LIMIT)?,
        })
    }

    pub(crate) fn enabled(self) -> bool {
        self.endpoint.is_some()
    }
}

async fn active(state: &AppState) -> bool {
    mesh_options(state)
        .await
        .is_ok_and(|options| options.mesh && options.mesh_uplink)
}

async fn serve(state: &AppState, endpoint: Endpoint, hops: u8) -> std::io::Result<()> {
    let mut node = endpoint.connect().await?;
    let info = node.info();
    let mut ticks = interval(POLL);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            packet = node.recv() => {
                let packet = packet?;
                // An invalid packet is not an error on the node transport.
                // Never log payloads, node identifiers or account details.
                if gateway::receive(state, packet.from, &packet.frame).await.is_err() {
                    return Err(std::io::Error::other("mesh delivery unavailable"));
                }
            }
            _ = ticks.tick() => {
                if !active(state).await {
                    return Ok(());
                }
                if state.mesh_downlink && info.tx_enabled && !info.ok_to_mqtt
                    && let Ok(Some(frame)) = gateway::next_downlink(state, info.preset).await
                {
                    // Every write rechecks the operator's node configuration.
                    node.send(&frame, hops).await?;
                }
            }
        }
    }
}

pub(crate) async fn run(state: AppState, config: Config) {
    let Some(endpoint) = config.endpoint else {
        return;
    };
    let mut warned = false;
    loop {
        if active(&state).await {
            match serve(&state, endpoint, config.hops).await {
                Err(_) if !warned => {
                    tracing::warn!(
                        "Local mesh gateway unavailable. Check the node connection, radio settings and RChat channel."
                    );
                    warned = true;
                }
                Ok(()) => warned = false,
                Err(_) => {}
            }
        }
        sleep(IDLE).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(pairs: &[(&str, &str)]) -> anyhow::Result<Config> {
        Config::load(&Env::new(&|name| {
            pairs
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.to_string())
        }))
    }

    #[test]
    fn gateways_require_local_selection_and_separate_transmit_consent() {
        let config = parse(&[]).unwrap();
        assert!(!config.enabled() && !config.downlink);
        let selected = ("MESH_NODE", "tcp:127.0.0.1:4403");
        let config = parse(&[selected]).unwrap();
        assert!(config.enabled() && !config.downlink);
        assert_eq!(config.hops, 3);
        let config = parse(&[selected, ("MESH_DOWNLINK", "on"), ("MESH_HOP_LIMIT", "7")]).unwrap();
        assert!(config.downlink);
        assert_eq!(config.hops, 7);
        assert!(parse(&[("MESH_HOP_LIMIT", "8")]).is_err());
        assert!(parse(&[("MESH_NODE", "tcp:198.51.100.7:4403")]).is_err());
    }
}
