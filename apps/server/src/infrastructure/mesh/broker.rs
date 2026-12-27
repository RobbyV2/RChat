//! Opt-in Meshtastic MQTT client for hosted RChat frames. Only the jobs
//! copy holding the database lease may subscribe. No broker listeners,
//! discovery, public forwarding or MQTT-to-MQTT relaying are provided.

mod config;
mod envelope;
mod link;
mod mqtt;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::via_mqtt;

use std::io;
use std::time::Duration;

use futures_util::future::join_all;
use rchat_mesh::{gateway::Gateway, instance::Uplink};
use tokio::time::{Instant, MissedTickBehavior, interval, sleep, timeout};

use super::gateway;
use crate::api::ApiError;
use crate::infrastructure::mesh_options;
use crate::state::AppState;

use config::Broker;
pub(crate) use config::Config;

const TICK: Duration = Duration::from_secs(5);
const IO: Duration = Duration::from_secs(4);
const CONNECT: Duration = Duration::from_secs(12);
const RETRY: Duration = Duration::from_secs(30);
const PING: Duration = Duration::from_secs(20);
const PONG: Duration = Duration::from_secs(10);

struct Lease([u8; 16]);

impl Lease {
    // Use the database clock for all contenders, including after failover.
    async fn renew(&self, state: &AppState) -> Result<bool, ApiError> {
        let opts = mesh_options(state).await?;
        if !opts.mesh || !opts.mesh_uplink {
            return Ok(false);
        }
        Ok(sqlx::query(
            "INSERT INTO mesh_mqtt_lease(id,holder,expires_at)
             VALUES(1,$1,(SELECT instant FROM message_clock)+20)
             ON CONFLICT(id) DO UPDATE SET holder=$1,expires_at=excluded.expires_at
             WHERE mesh_mqtt_lease.holder=$1 OR mesh_mqtt_lease.expires_at<=(SELECT instant FROM message_clock)"
        ).bind(self.0.as_slice()).execute(&state.db).await?.rows_affected()==1)
    }

    async fn claimed(&self, state: &AppState) -> bool {
        matches!(timeout(IO, self.renew(state)).await, Ok(Ok(true)))
    }

    async fn hold(&self, state: &AppState) {
        loop {
            sleep(TICK).await;
            if !self.claimed(state).await {
                return;
            }
        }
    }

    // Meshtastic's outer CTR nonce includes the virtual radio number and
    // its packet id. Persist and spend the number before writing any bytes.
    // Do not allow wraparound or a publish under a lapsed lease.
    async fn packet_id(&self, state: &AppState, sender: u32) -> Result<u32, ApiError> {
        let first = 1 + i64::from(rand::random::<u32>() & 0x7fff_ffff);
        let id: Option<i64> = sqlx::query_scalar(
            "INSERT INTO mesh_mqtt_counters(sender,packet_id)
             SELECT $1,$2 FROM mesh_mqtt_lease
             WHERE id=1 AND holder=$3 AND expires_at>(SELECT instant FROM message_clock)+5
             ON CONFLICT(sender) DO UPDATE SET packet_id=mesh_mqtt_counters.packet_id+1
             WHERE mesh_mqtt_counters.packet_id<4294967295 RETURNING packet_id",
        )
        .bind(i64::from(sender))
        .bind(first)
        .bind(self.0.as_slice())
        .fetch_optional(&state.db)
        .await?;
        id.and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| ApiError::unavailable("No MQTT packet reservation available", None))
    }
}

/// All links are children of the lease future. Dropping it closes their
/// streams, including pending TLS handshakes, without detached tasks.
pub(crate) async fn run(state: AppState, config: Config) {
    if !config.enabled() {
        return;
    }
    let lease = Lease(rand::random());
    loop {
        if lease.claimed(&state).await {
            let mut jobs = Vec::with_capacity(config.0.len());
            for broker in config.0.iter() {
                jobs.push(Box::pin(link_worker(&state, &lease, broker)));
            }
            tokio::select! {
                biased;
                _ = lease.hold(&state) => {}
                _ = join_all(jobs) => {}
            }
        }
        sleep(TICK).await;
    }
}

async fn link_worker(state: &AppState, lease: &Lease, broker: &Broker) {
    let mut warned = false;
    loop {
        let mut reader = mqtt::Reader::new();
        let connected = timeout(CONNECT, async {
            let mut socket = broker.endpoint.open().await?;
            reader.start(&mut socket, broker).await?;
            Ok::<_, io::Error>(socket)
        })
        .await;
        if let Ok(Ok(mut socket)) = connected {
            warned = false;
            let _ = serve(state, lease, broker, &mut reader, &mut socket).await;
        }
        if !warned {
            // DNS, TLS and broker errors may include private configuration.
            tracing::warn!(
                "Mesh MQTT connection unavailable. Check the configured broker and subscription."
            );
            warned = true;
        }
        sleep(RETRY).await;
    }
}

fn unavailable() -> io::Error {
    io::Error::other("Mesh MQTT delivery unavailable")
}

async fn write<S: tokio::io::AsyncWrite + Unpin>(io: &mut S, data: &[u8]) -> io::Result<()> {
    timeout(IO, mqtt::send(io, data))
        .await
        .map_err(|_| unavailable())?
}

async fn ingest(
    state: &AppState,
    broker: &Broker,
    receiver: Gateway,
    topic: &str,
    body: &[u8],
) -> Result<Uplink, ApiError> {
    let Some(received) = envelope::incoming(broker, topic, body) else {
        return Ok(Uplink::Ignored);
    };
    let path = received.return_path.then_some(receiver);
    gateway::receive_on(state, received.from, &received.frame, path).await
}

async fn transmit<S: tokio::io::AsyncWrite + Unpin>(
    io: &mut S,
    state: &AppState,
    lease: &Lease,
    broker: &Broker,
    receiver: Gateway,
) -> io::Result<()> {
    let Some(tx) = &broker.transmit else {
        return Ok(());
    };
    let Some(frame) = gateway::next_on(state, tx.preset, receiver)
        .await
        .map_err(|_| unavailable())?
    else {
        return Ok(());
    };
    let id = lease
        .packet_id(state, tx.sender)
        .await
        .map_err(|_| unavailable())?;
    let (topic, body) = envelope::outgoing(broker, tx, id, frame).ok_or_else(unavailable)?;
    let publish = mqtt::publish(&topic, &body)?;
    write(io, &publish).await
}

/// Only an authenticated frame received through the designated community
/// gateway may establish this connection's return path. Reconnection needs
/// fresh contact. A device setting alone never turns on MQTT transmission.
async fn serve<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
    state: &AppState,
    lease: &Lease,
    broker: &Broker,
    reader: &mut mqtt::Reader,
    io: &mut S,
) -> io::Result<()> {
    let receiver = Gateway(rand::random());
    let mut ticks = interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut next_ping = Instant::now() + PING;
    let mut waiting = None;
    loop {
        tokio::select! {
            biased;
            _ = ticks.tick() => {
                let now = Instant::now();
                if waiting.is_some_and(|deadline| now >= deadline) {
                    return Err(unavailable());
                }
                if now >= next_ping {
                    write(io, &[0xc0, 0]).await?;
                    waiting = Some(now + PONG);
                    next_ping = now + PING;
                }
                transmit(io, state, lease, broker, receiver).await?;
            }
            packet = reader.read(io) => {
                let packet = packet?;
                match packet.event()? {
                    mqtt::Event::Pong if waiting.take().is_some() => {}
                    mqtt::Event::Pong => return Err(unavailable()),
                    mqtt::Event::Retained => {}
                    mqtt::Event::Publish { topic, body } => {
                        ingest(state, broker, receiver, topic, body).await.map_err(|_| unavailable())?;
                    }
                }
            }
        }
    }
}
