use crate::rtc::{DataPipe, TurnServer};
use rchat_p2p::{
    host::{Channel, Local},
    proto::{limits, signal::relay_hosts},
};
use rchat_route::{
    Path, Policy, Route, Tag, Target,
    guard::Destination,
    route_conn,
    rtc::{Context, Credentials, Server, Transport, Tunnels, rtc_for},
};
use std::{
    net::{IpAddr, SocketAddr},
    num::NonZeroU16,
    time::Duration,
};
use tokio::{net::lookup_host, time::timeout};
use url::Url;

/// The same route decision covers the challenge, signaling and ICE. A policy change
/// requires closing the old peer and establishing a new one with a fresh config.
pub struct Config {
    pub instance: Url,
    pub policy: Policy,
    pub owner: Option<Tag>,
    pub interface: IpAddr,
    pub servers: Vec<Server>,
    pub relay_only: bool,
    /// Additional hosts the user has already agreed to expose a direct address to.
    pub allowed_relays: Vec<String>,
    pub limits: limits::Local,
}

#[derive(Clone)]
pub(super) struct Plan {
    pub instance: Url,
    pub interface: IpAddr,
    pub limits: limits::Local,
    pub declared: Vec<String>,
    pub allowed: Vec<String>,
    pub relay_only: bool,
    pub wait: Duration,
    stun: Option<SocketAddr>,
    turn: Option<TurnServer>,
}

// Until this client has a stream dialer it must not send a direct packet instead.
struct NoTunnels;
impl Tunnels for NoTunnels {
    fn open(&mut self, _: &Route, _: Transport, _: &Credentials) -> Option<NonZeroU16> {
        None
    }
}

async fn resolve(dest: &Destination, interface: IpAddr) -> Option<SocketAddr> {
    let host = dest.host();
    let port = dest.port();
    let suitable = |ip: IpAddr| {
        ip.is_ipv4() == interface.is_ipv4() && !rchat_route::guard::local(ip) && !ip.is_multicast()
    };
    if let Some(ip) = host.literal() {
        return suitable(ip).then(|| SocketAddr::new(ip, port));
    }
    timeout(Duration::from_secs(2), lookup_host((host.as_str(), port)))
        .await
        .ok()?
        .ok()?
        .find(|addr| suitable(addr.ip()))
}

impl Config {
    /// Resolve the instance's ICE helpers once for a foreground media call.
    /// Each peer gets an independent allocation and DTLS state.
    pub async fn media(self) -> Result<MediaPlan, Local> {
        Self::prepared_media(self.prepare().await?)
    }

    fn prepared_media(plan: Plan) -> Result<MediaPlan, Local> {
        let publication =
            if !plan.relay_only && plan.interface.is_ipv4() && !plan.interface.is_loopback() {
                use webrtc_mdns::{config::Config, conn::DnsConn};
                let nonce =
                    rchat_crypto::random::array::<16>().map_err(|_| Local::new("no mDNS name"))?;
                let name = format!("{:032x}.local", u128::from_le_bytes(nonce));
                let config = Config {
                    local_names: vec![name.clone()],
                    ..Config::default()
                };
                DnsConn::server(([0, 0, 0, 0], 5353).into(), config)
                    .ok()
                    .map(|socket| (name, socket))
            } else {
                None
            };
        Ok(MediaPlan { plan, publication })
    }

    /// Use a direct host candidate on a caller-selected interface. The
    /// caller can add approved ICE servers or a route policy before dialing.
    pub fn direct(instance: Url, interface: IpAddr) -> Self {
        Self {
            instance,
            interface,
            owner: None,
            policy: Policy::new(
                rchat_route::parse_settings(None),
                rchat_route::Platform::Runtime,
            ),
            servers: vec![],
            allowed_relays: vec![],
            relay_only: false,
            limits: limits::registry().local([]),
        }
    }

    pub(super) async fn prepare(self) -> Result<Plan, Local> {
        let Self {
            instance,
            policy,
            owner,
            interface,
            servers,
            relay_only,
            allowed_relays,
            limits,
        } = self;
        let denied = || Local::new("native WebRTC unavailable on this route");
        let destination = Destination::from_url(&instance).ok_or_else(denied)?;
        if !matches!(instance.scheme(), "http" | "https")
            || interface.is_unspecified()
            || interface.is_multicast()
        {
            return Err(denied());
        }
        let route = |destination| {
            route_conn(
                &policy,
                Target {
                    destination,
                    tag: owner.clone(),
                },
            )
        };
        let connection = route(destination);
        if !matches!(connection.path(), Path::Direct) {
            return Err(denied());
        }
        let mut tunnels = NoTunnels;
        let selection = rtc_for(
            &policy,
            &connection,
            &servers,
            Context::App {
                stream: None,
                tunnels: &mut tunnels,
            },
            0,
        )
        .map_err(|_| denied())?;
        if selection.relay_only() {
            return Err(denied());
        }
        let mut plan = Plan {
            instance,
            interface,
            relay_only,
            wait: Duration::from_millis(limits.whole("transport.dialMs")),
            limits,
            stun: None,
            turn: None,
            allowed: relay_hosts(allowed_relays).map_err(Local::new)?,
            declared: vec![],
        };
        // A direct plan preserves the supplied server order. Check each host's
        // route separately before doing any local lookup.
        for (ice, server) in selection.servers().iter().zip(&servers) {
            let dest = server.destination();
            if !route(dest.clone()).udp() {
                continue;
            }
            if ice.url.starts_with("stun:") && !relay_only && plan.stun.is_none() {
                plan.stun = resolve(dest, interface).await;
            } else if ice.url.starts_with("turn:")
                && !ice.url.contains("?transport=tcp")
                && plan.turn.is_none()
                && let Some(creds) = ice.credentials
                && let Some(address) = resolve(dest, interface).await
            {
                let (username, password) = creds.for_ice();
                plan.turn = Some(TurnServer {
                    address,
                    username: username.into(),
                    password: password.to_owned().into(),
                });
                let name = dest.host().as_str().to_owned();
                plan.allowed.push(name.clone());
                plan.declared.push(name);
            }
        }
        if relay_only && plan.turn.is_none() {
            return Err(Local::new("no usable native TURN relay"));
        }
        Ok(plan)
    }
}

pub struct MediaPlan {
    plan: Plan,
    // Closing the call drops the responder along with the per-call name.
    publication: Option<(String, webrtc_mdns::conn::DnsConn)>,
}

impl MediaPlan {
    /// A failed mDNS bind must never fall back to announcing a raw LAN
    /// address. str0m already uses placeholder related addresses for TURN
    /// and server-reflexive candidates.
    pub fn local_description(&self, sdp: &str) -> String {
        if self.plan.relay_only || self.plan.interface.is_loopback() {
            return sdp.to_owned();
        }
        let mut result = String::with_capacity(sdp.len());
        for line in sdp.lines() {
            if line.starts_with("a=candidate:") && line.contains(" typ host") {
                let Some((name, _)) = &self.publication else {
                    continue;
                };
                let mut fields: Vec<_> = line.split_ascii_whitespace().collect();
                if fields.len() < 8 {
                    continue;
                }
                fields[4] = name;
                result.push_str(&fields.join(" "));
            } else {
                result.push_str(line);
            }
            result.push_str("\r\n");
        }
        result
    }

    pub async fn open(&self) -> Result<crate::rtc::MediaTransport, Local> {
        // A newly gathered pipe has not opened a data channel or offered SDP.
        self.plan
            .open(Channel::Session, true)
            .await
            .map(DataPipe::into_media)
    }
}

impl Plan {
    pub(super) fn call_media(&self, relays: &[String]) -> Result<MediaPlan, Local> {
        let hosts = relay_hosts(relays.to_vec()).map_err(Local::new)?;
        if !self.relay_only && hosts.iter().any(|host| !self.allowed.contains(host)) {
            return Err(Local::new("unapproved relay for direct call"));
        }
        Config::prepared_media(self.clone())
    }

    pub async fn pipe(&self, channel: Channel) -> Result<DataPipe, Local> {
        self.open(channel, false).await
    }

    async fn open(&self, channel: Channel, audio: bool) -> Result<DataPipe, Local> {
        if self.relay_only {
            let server = self
                .turn
                .as_ref()
                .ok_or_else(|| Local::new("TURN required"))?;
            return DataPipe::relayed(self.interface, server, channel, &self.limits, audio).await;
        }
        let mut pipe = DataPipe::direct(self.interface, channel, &self.limits, audio).await?;
        // In automatic mode either service can be down without preventing a LAN link.
        let wait = (self.wait / 4).min(Duration::from_secs(3));
        if let Some(addr) = self.stun {
            let _ = timeout(wait, pipe.gather_stun(addr)).await;
        }
        if let Some(server) = self.turn.as_ref() {
            let _ = timeout(wait, pipe.gather_turn(server, wait)).await;
        }
        Ok(pipe)
    }
}

#[cfg(test)]
#[tokio::test]
async fn direct_call_media_keeps_the_identity_route_and_relay_consent() {
    let mut config = Config::direct(
        "https://chat.example".parse().unwrap(),
        std::net::Ipv4Addr::LOCALHOST.into(),
    );
    config.allowed_relays = vec!["approved.example".into()];
    let mut plan = config.prepare().await.unwrap();
    let allowed = plan.call_media(&["APPROVED.EXAMPLE".into()]).unwrap();
    assert_eq!(allowed.plan.interface, plan.interface);
    assert!(!allowed.plan.relay_only);
    assert!(plan.call_media(&["unapproved.example".into()]).is_err());
    // Simulate losing a configured relay after the data link was established.
    // A relay-only media link must fail instead of sending a direct packet.
    plan.relay_only = true;
    let relay = plan.call_media(&["unapproved.example".into()]).unwrap();
    assert!(relay.plan.relay_only);
    assert!(relay.publication.is_none());
    assert!(relay.open().await.is_err());
    assert!(
        plan.call_media(&["user@unapproved.example".into()])
            .is_err()
    );
}
