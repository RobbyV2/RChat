//! Meshtastic's local stream interface. The operator must already have
//! provisioned a secondary RChat channel on this node. Inspecting it asks
//! only for a configuration snapshot. No settings are changed.
mod stream;
#[cfg(test)]
pub(super) mod tests;
mod wire;

use std::collections::VecDeque;
use std::io::{self, ErrorKind};
use std::net::SocketAddr;
use std::time::Duration;

use rchat_mesh::airtime::{PRESETS, Preset};
use rchat_mesh::frame;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::time::timeout;

use stream::Stream;
use wire::{Channel, Data, Event, FromRadio, MeshPacket, Payload, ToRadio};

const PORT: u32 = 300;
const BROADCAST: u32 = u32::MAX;
const SECONDARY: u32 = 2;
const CONFIG_LIMIT: usize = 4096;
const CONFIG_TIME: Duration = Duration::from_secs(30);
const IO_TIME: Duration = Duration::from_secs(5);

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, reason)
}

fn refused(reason: &'static str) -> io::Error {
    io::Error::new(ErrorKind::PermissionDenied, reason)
}

/// A local connection selected in the operator's environment. Do not look
/// up hostnames or accept a target from a request or a received packet.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Endpoint(SocketAddr);

impl Endpoint {
    pub(crate) fn parse(value: &str) -> Result<Self, &'static str> {
        const MESSAGE: &str = "MESH_NODE needs tcp: followed by a loopback IP address and port";
        let addr = value
            .strip_prefix("tcp:")
            .filter(|value| !value.contains('%'))
            .and_then(|value| value.parse::<SocketAddr>().ok())
            .filter(|addr| addr.ip().is_loopback() && addr.port() != 0)
            .ok_or(MESSAGE)?;
        Ok(Self(addr))
    }

    pub(crate) async fn connect(&self) -> io::Result<Node<TcpStream>> {
        let socket = timeout(IO_TIME, TcpStream::connect(self.0)).await??;
        Node::inspect(socket).await
    }
}

/// Observed properties of the local node, valid for one stream only.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Info {
    pub(crate) number: u32,
    pub(crate) channel: u32,
    pub(crate) preset: Preset,
    pub(crate) region: u32,
    pub(crate) tx_enabled: bool,
    pub(crate) ok_to_mqtt: bool,
}

impl Info {
    fn can_send(self) -> bool {
        // Firmware can supply its own MQTT bit even on a local send.
        self.tx_enabled && !self.ok_to_mqtt
    }

    fn unchanged(self, previous: Self) -> bool {
        self.number == previous.number
            && self.channel == previous.channel
            && self.preset.name == previous.preset.name
            && self.region == previous.region
            && self.tx_enabled == previous.tx_enabled
            && self.ok_to_mqtt == previous.ok_to_mqtt
    }
}

/// A candidate uplink. The gateway must authenticate the frame and match
/// the sender to the paired device before recording any last-heard time.
pub(crate) struct Packet {
    pub(crate) from: u32,
    pub(crate) frame: Vec<u8>,
}

fn incoming(packet: MeshPacket, info: Info) -> Option<Packet> {
    if packet.from == 0
        || packet.from == BROADCAST
        || packet.from == info.number
        || packet.to != BROADCAST
        || packet.channel != info.channel
        || packet.via_mqtt
        || packet.pki_encrypted
        || packet.hop_limit > 7
    {
        return None;
    }
    let Payload::Decoded(data) = packet.payload? else {
        return None;
    };
    if data.portnum != PORT {
        return None;
    }
    frame::split(&data.payload)?;
    Some(Packet {
        from: packet.from,
        frame: data.payload,
    })
}

fn preset(id: u32) -> Option<Preset> {
    let name = match id {
        0 => "LONG_FAST",
        1 => "LONG_SLOW",
        3 => "MEDIUM_SLOW",
        4 => "MEDIUM_FAST",
        5 => "SHORT_SLOW",
        6 => "SHORT_FAST",
        7 => "LONG_MODERATE",
        8 => "SHORT_TURBO",
        _ => return None,
    };
    PRESETS.iter().find(|p| p.name == name).copied()
}

fn secondary(channel: &Channel) -> io::Result<Option<(u32, [u8; 32])>> {
    let Some(settings) = &channel.settings else {
        return Ok(None);
    };
    if channel.role != SECONDARY || settings.name != "RChat" {
        return Ok(None);
    }
    if !(1..=7).contains(&channel.index)
        || !matches!(settings.psk.len(), 16 | 32) && !matches!(settings.psk.as_slice(), [1..=255])
    {
        return Err(refused("RChat needs an encrypted secondary channel"));
    }
    // A channel can be replaced without changing its label or slot.
    // Remember only an in-memory fingerprint for this connection.
    Ok(Some((
        channel.index as u32,
        Sha256::digest(&settings.psk).into(),
    )))
}

/// The same protocol works over an already-open operator-selected serial
/// stream. Dropping this value discards the snapshot and all pending packets.
pub(crate) struct Node<S> {
    stream: Stream<S>,
    info: Info,
    channel_key_id: [u8; 32],
    pending: VecDeque<Packet>,
    ready: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Node<S> {
    pub(crate) async fn inspect(io: S) -> io::Result<Self> {
        let mut stream = Stream::new(io);
        let mut pending = VecDeque::new();
        let (info, channel_key_id) =
            timeout(CONFIG_TIME, observe(&mut stream, None, &mut pending)).await??;
        Ok(Self {
            stream,
            info,
            channel_key_id,
            pending,
            ready: true,
        })
    }

    pub(crate) fn info(&self) -> Info {
        self.info
    }

    fn check(&self) -> io::Result<()> {
        if !self.ready {
            return Err(ErrorKind::NotConnected.into());
        }
        Ok(())
    }

    /// Cancellation-safe. Local configuration changes invalidate this
    /// connection. Reconnect and inspect again before handling more frames.
    pub(crate) async fn recv(&mut self) -> io::Result<Packet> {
        self.check()?;
        if let Some(packet) = self.pending.pop_front() {
            return Ok(packet);
        }
        loop {
            let response = self.stream.read::<FromRadio>().await;
            self.ready = false;
            let changed = match response?.event {
                Some(Event::Packet(packet)) => {
                    self.ready = true;
                    if let Some(packet) = incoming(packet, self.info) {
                        return Ok(packet);
                    }
                    continue;
                }
                Some(
                    Event::Rebooted(true)
                    | Event::MyInfo(_)
                    | Event::Channel(_)
                    | Event::Complete(_),
                ) => true,
                Some(Event::Config(config)) => config.lora.is_some(),
                Some(Event::NodeInfo(node)) => {
                    node.num == self.info.number && node.user.is_none_or(|user| user.is_licensed)
                }
                _ => false,
            };
            if changed {
                return Err(refused("Meshtastic configuration changed"));
            }
            self.ready = true;
        }
    }

    /// Only call for an explicitly authorized, airtime-reserved downlink.
    /// Read the actual local owner and radio settings again before sending.
    /// A cancellation or stream error during a write requires reconnecting.
    pub(crate) async fn send(&mut self, frame: &[u8], hop_limit: u8) -> io::Result<()> {
        self.check()?;
        if !self.info.can_send() {
            return Err(refused(
                "Meshtastic transmission disabled or MQTT forwarding enabled",
            ));
        }
        if !(1..=7).contains(&hop_limit) || frame::split(frame).is_none() {
            return Err(invalid("Invalid mesh downlink"));
        }
        self.ready = false;
        let (fresh, channel_key_id) = timeout(
            CONFIG_TIME,
            observe(&mut self.stream, Some(self.info), &mut self.pending),
        )
        .await??;
        if !fresh.unchanged(self.info) || self.channel_key_id != channel_key_id {
            return Err(refused("Meshtastic configuration changed"));
        }
        let send = ToRadio {
            packet: Some(MeshPacket {
                to: BROADCAST,
                channel: fresh.channel,
                payload: Some(Payload::Decoded(Data {
                    portnum: PORT,
                    payload: frame.to_vec(),
                    bitfield: Some(0),
                })),
                hop_limit: u32::from(hop_limit),
                id: rand::random::<u32>().max(1),
                ..Default::default()
            }),
            want_config_id: None,
        };
        timeout(IO_TIME, self.stream.write(&send)).await??;
        self.ready = true;
        Ok(())
    }
}

async fn observe<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut Stream<S>,
    previous: Option<Info>,
    pending: &mut VecDeque<Packet>,
) -> io::Result<(Info, [u8; 32])> {
    // Use a fresh request ID and avoid the special even ID for abbreviated
    // snapshots. A previous or partial exchange cannot authorize a send.
    let nonce = rand::random::<u32>() | 1;
    stream
        .write(&ToRadio {
            packet: None,
            want_config_id: Some(nonce),
        })
        .await?;
    let mut number = None;
    let mut owner = false;
    let mut lora = None;
    let mut selected = None;
    let mut seen_channels = 0u8;
    for _ in 0..CONFIG_LIMIT {
        match stream.read::<FromRadio>().await?.event {
            Some(Event::MyInfo(node)) => {
                if matches!(node.my_node_num, 0 | BROADCAST)
                    || number.replace(node.my_node_num).is_some()
                {
                    return Err(invalid("Invalid local Meshtastic identity"));
                }
            }
            Some(Event::NodeInfo(node)) if Some(node.num) == number => {
                if let Some(user) = node.user {
                    if user.is_licensed {
                        return Err(refused("Cannot use mesh in licensed mode"));
                    }
                    owner = true;
                }
            }
            Some(Event::Config(config)) => {
                if let Some(radio) = config.lora
                    && lora.replace(radio).is_some()
                {
                    return Err(invalid("Duplicate LoRa configuration"));
                }
            }
            Some(Event::Channel(channel)) => {
                if !(0..8).contains(&channel.index) || seen_channels & (1 << channel.index) != 0 {
                    return Err(invalid("Invalid or repeated Meshtastic channel slot"));
                }
                seen_channels |= 1 << channel.index;
                if let Some(i) = secondary(&channel)?
                    && selected.replace(i).is_some()
                {
                    return Err(invalid("Multiple RChat channels"));
                }
            }
            Some(Event::Complete(id)) => {
                if id != nonce || !owner {
                    return Err(refused("Missing Meshtastic owner or stale configuration"));
                }
                let radio = lora
                    .filter(|v| v.use_preset && v.region != 0)
                    .ok_or_else(|| refused("Configure a region and modem preset on the node"))?;
                let (channel, channel_key_id) = selected
                    .ok_or_else(|| refused("Configure a secondary RChat channel on the node"))?;
                return Ok((
                    Info {
                        number: number.ok_or_else(|| invalid("Missing local node number"))?,
                        channel,
                        preset: preset(radio.modem_preset)
                            .ok_or_else(|| refused("Unsupported modem preset"))?,
                        tx_enabled: radio.tx_enabled,
                        ok_to_mqtt: radio.config_ok_to_mqtt,
                        region: radio.region,
                    },
                    channel_key_id,
                ));
            }
            Some(Event::Rebooted(true)) => return Err(invalid("Meshtastic node restarted")),
            Some(Event::Packet(packet)) => {
                if let Some(info) = previous
                    && let Some(packet) = incoming(packet, info)
                {
                    if pending.len() == rchat_mesh::instance::GATEWAY_BATCH {
                        return Err(invalid("Too many pending mesh packets"));
                    }
                    pending.push_back(packet);
                }
            }
            _ => {}
        }
    }
    Err(invalid("Too many Meshtastic configuration records"))
}
