//! Only the operator's secret configuration can select a broker or a
//! return path. A subscription covers exactly one encrypted RChat channel.
use std::collections::HashSet;
use std::sync::Arc;

use anyhow::{Result, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rchat_mesh::airtime::{PRESETS, Preset};
use rchat_settings::{Env, items as st};
use serde::Deserialize;
use zeroize::Zeroizing;

use super::link::Endpoint;
use crate::secret::Secret;

const MAX_BROKERS: usize = 8;
const MAX_CONFIG: usize = 32 * 1024;

/// The startup configuration, including credentials. Never expose the JSON,
/// broker names, topic filters, node numbers or PSKs in diagnostics.
#[derive(Clone, Default)]
pub(crate) struct Config(pub(super) Arc<[Broker]>);

impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MeshBrokers")
            .field("count", &self.0.len())
            .finish()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    url: String,
    topic: String,
    psk: Secret,
    user: Option<Secret>,
    password: Option<Secret>,
    downlink: Option<Transmit>,
}

/// The gateway is a pre-verified, operator-controlled MQTT-to-radio
/// installation. No radio packet can supply the licensing assertion.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transmit {
    gateway_id: String,
    sender: String,
    preset: String,
    is_licensed: bool,
}

pub(super) struct Broker {
    pub endpoint: Endpoint,
    pub prefix: String,
    pub key: Zeroizing<Vec<u8>>,
    pub login: Option<(Zeroizing<String>, Zeroizing<String>)>,
    pub transmit: Option<Downlink>,
}

pub(super) struct Downlink {
    pub gateway: u32,
    pub sender: u32,
    pub preset: Preset,
}

pub(super) fn node(s: &str) -> Option<u32> {
    let hex = s.strip_prefix('!')?;
    if hex.len() != 8 || !hex.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f')) {
        return None;
    }
    u32::from_str_radix(hex, 16)
        .ok()
        .filter(|&n| !matches!(n, 0 | u32::MAX))
}

fn prefix(filter: &str) -> Option<String> {
    if filter.len() > 160 {
        return None;
    }
    let regions = filter.strip_prefix("msh/")?.strip_suffix("/2/e/RChat/#")?;
    let mut parts = regions.split('/');
    if parts.clone().count() > 4
        || !parts.all(|s| {
            (1..=32).contains(&s.len())
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        })
    {
        return None;
    }
    Some(filter.strip_suffix('#')?.to_owned())
}

impl Config {
    pub(crate) fn load(env: &Env<'_>) -> Result<Self> {
        let Some(raw) = env
            .required_secret(&st::MESH_MQTT_BROKERS)?
            .map(Zeroizing::new)
        else {
            return Ok(Self::default());
        };
        Self::parse(&raw)
    }

    pub(super) fn parse(raw: &str) -> Result<Self> {
        ensure!(raw.len() <= MAX_CONFIG, "MESH_MQTT_BROKERS exceeds 32 KiB");
        let entries: Vec<Entry> = serde_json::from_str(raw).map_err(|_| {
            anyhow::anyhow!("MESH_MQTT_BROKERS needs a JSON list of broker settings")
        })?;
        ensure!(
            entries.len() <= MAX_BROKERS,
            "MESH_MQTT_BROKERS allows at most eight entries"
        );
        let mut brokers = Vec::<Broker>::new();
        let mut senders = HashSet::new();
        for entry in entries {
            let endpoint = Endpoint::parse(&entry.url)
                .ok_or_else(||anyhow::anyhow!("MESH_MQTT_BROKERS needs mqtts://host or mqtt://loopback-IP with an optional port"))?;
            let prefix = prefix(&entry.topic).ok_or_else(|| {
                anyhow::anyhow!("MESH_MQTT_BROKERS needs a filter like msh/US/2/e/RChat/#")
            })?;
            ensure!(
                !brokers
                    .iter()
                    .any(|b| b.endpoint == endpoint && b.prefix == prefix),
                "MESH_MQTT_BROKERS repeats a subscription"
            );
            let encoded = Zeroizing::new(entry.psk.into_inner());
            let key =
                Zeroizing::new(STANDARD.decode(encoded.as_bytes()).map_err(|_| {
                    anyhow::anyhow!("MESH_MQTT_BROKERS needs a base64 channel key")
                })?);
            ensure!(
                matches!(key.len(), 16 | 32) && key.iter().any(|&b| b != 0),
                "MESH_MQTT_BROKERS needs a nonzero 16 or 32 byte RChat channel key"
            );
            let login = match (entry.user, entry.password) {
                (None, None) => None,
                (Some(u), Some(p)) => {
                    let user = Zeroizing::new(u.into_inner());
                    let password = Zeroizing::new(p.into_inner());
                    ensure!(
                        (1..=128).contains(&user.len())
                            && !user.chars().any(char::is_control)
                            && (1..=512).contains(&password.len()),
                        "Invalid MESH_MQTT_BROKERS credentials"
                    );
                    Some((user, password))
                }
                _ => anyhow::bail!("MESH_MQTT_BROKERS needs both user and password or neither"),
            };
            let transmit = match entry.downlink {
                None => None,
                Some(tx) => {
                    ensure!(
                        !tx.is_licensed,
                        "A licensed Meshtastic gateway cannot transmit RChat frames"
                    );
                    let gateway = node(&tx.gateway_id)
                        .ok_or_else(|| anyhow::anyhow!("Invalid MQTT downlink gateway_id"))?;
                    let sender = node(&tx.sender)
                        .ok_or_else(|| anyhow::anyhow!("Invalid MQTT downlink sender"))?;
                    ensure!(
                        gateway != sender && senders.insert(sender),
                        "MQTT downlink needs its own dedicated sender number"
                    );
                    let preset = *PRESETS
                        .iter()
                        .find(|p| p.name == tx.preset)
                        .ok_or_else(|| anyhow::anyhow!("Unknown MQTT downlink radio preset"))?;
                    Some(Downlink {
                        gateway,
                        sender,
                        preset,
                    })
                }
            };
            brokers.push(Broker {
                endpoint,
                prefix,
                key,
                login,
                transmit,
            });
        }
        Ok(Self(brokers.into()))
    }

    pub(crate) fn enabled(&self) -> bool {
        !self.0.is_empty()
    }
}
