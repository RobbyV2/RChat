//! Route str0m datagrams by the ICE pair's source. A TURN allocation uses a separate
//! socket because its client owns the receive loop and maintains the permissions.
use crate::local;
use rchat_p2p::host::Local;
use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use str0m::{Candidate, net::Transmit};
use tokio::{net::UdpSocket, time::timeout};
use turn::client::{Client, ClientConfig};
use webrtc_util::Conn;
use zeroize::Zeroizing;

#[derive(Clone)]
pub struct TurnServer {
    pub address: SocketAddr,
    pub username: String,
    pub password: Zeroizing<String>,
}

struct ClientLease(Arc<Client>);

impl Drop for ClientLease {
    fn drop(&mut self) {
        // Covers cancellation during allocation, before an Allocation is returned.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let client = self.0.clone();
            handle.spawn(async move {
                let _ = client.close().await;
            });
        }
    }
}

pub(super) struct Allocation {
    pub address: SocketAddr,
    interface: SocketAddr,
    conn: Arc<dyn Conn + Send + Sync>,
    client: Option<ClientLease>,
}

impl Allocation {
    pub async fn open(ip: IpAddr, server: &TurnServer, wait: Duration) -> Result<Self, Local> {
        let socket = UdpSocket::bind(SocketAddr::new(ip, 0))
            .await
            .map_err(local)?;
        let interface = socket.local_addr().map_err(local)?;
        let config = ClientConfig {
            stun_serv_addr: String::new(),
            turn_serv_addr: server.address.to_string(),
            username: server.username.clone(),
            password: server.password.to_string(),
            realm: String::new(),
            software: String::new(),
            rto_in_ms: 0,
            conn: Arc::new(socket),
            vnet: None,
        };
        let client = ClientLease(Arc::new(Client::new(config).await.map_err(local)?));
        client.0.listen().await.map_err(local)?;
        let conn = timeout(wait, client.0.allocate())
            .await
            .map_err(|_| Local::new("TURN allocation timed out"))?
            .map_err(|_| Local::new("TURN allocation failed"))?;
        let address = conn.local_addr().map_err(local)?;
        Ok(Self {
            address,
            interface,
            conn: Arc::new(conn),
            client: Some(client),
        })
    }

    pub fn candidate(&self) -> Result<Candidate, Local> {
        Candidate::relayed(self.address, self.interface, "udp").map_err(local)
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let conn = self.conn.clone();
            let lease = self.client.take();
            handle.spawn(async move {
                let _ = conn.close().await;
                drop(lease);
            });
        }
    }
}

pub(super) struct Paths {
    pub direct: Option<UdpSocket>,
    pub relay: Option<Allocation>,
}

impl Paths {
    pub async fn send(&self, packet: &Transmit) -> Result<(), Local> {
        if let Some(relay) = &self.relay
            && packet.source == relay.address
        {
            relay
                .conn
                .send_to(&packet.contents, packet.destination)
                .await
                .map_err(local)?;
        } else if let Some(socket) = &self.direct
            && packet.source == socket.local_addr().map_err(local)?
        {
            socket
                .send_to(&packet.contents, packet.destination)
                .await
                .map_err(local)?;
        } else {
            return Err(Local::new("no matching ICE route"));
        }
        Ok(())
    }

    pub async fn recv(&self, bytes: &mut [u8]) -> Result<(usize, SocketAddr, SocketAddr), Local> {
        let mut via_relay = [0; 4096];
        tokio::select! {
            datagram = async { self.direct.as_ref().expect("direct enabled").recv_from(bytes).await }, if self.direct.is_some() => {
                let (len,src) = datagram.map_err(local)?;
                let dst = self.direct.as_ref().expect("direct enabled").local_addr().map_err(local)?;
                Ok((len,src,dst))
            }
            datagram = async { self.relay.as_ref().expect("TURN enabled").conn.recv_from(&mut via_relay).await }, if self.relay.is_some() => {
                let (len,src) = datagram.map_err(local)?;
                bytes[..len].copy_from_slice(&via_relay[..len]);
                Ok((len,src,self.relay.as_ref().expect("TURN enabled").address))
            }
        }
    }
}
