use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// How the media server runs: `SFU_PORT`, `SFU_PUBLIC_IP` (or `RELAY_PUBLIC_IP`) and the caps.
#[derive(Clone, Debug, PartialEq)]
pub struct SfuConfig {
    /// The address the UDP socket binds.
    pub bind: SocketAddr,
    /// The address clients reach it on: the one ICE candidate.
    pub public: SocketAddr,
    /// Most people in one call (`SFU_MAX_PARTICIPANTS`).
    pub max_participants: usize,
    /// Most forwarded streams in all (`SFU_MAX_STREAMS`).
    pub max_streams: usize,
    /// Bytes a second one account may publish (`SFU_USER_KIB_PER_SEC`).
    pub user_bytes_per_sec: f64,
}

/// The settings `SfuConfig::parse` reads.
pub struct SfuSettings<'a> {
    pub port: u16,
    pub public_ip: Option<&'a str>,
    pub relay_public_ip: Option<&'a str>,
    pub relay: Option<(u16, u16, u16)>,
    pub max_participants: u32,
    pub max_streams: u32,
    pub user_kib_per_sec: u32,
}

fn given(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|r| !r.is_empty())
}

impl SfuConfig {
    /// Checks the settings of a media server that runs.
    pub fn parse(s: SfuSettings<'_>) -> anyhow::Result<SfuConfig> {
        let SfuSettings {
            port,
            public_ip,
            relay_public_ip,
            relay,
            max_participants,
            max_streams,
            user_kib_per_sec,
        } = s;
        let ip = match (given(public_ip), given(relay_public_ip)) {
            (Some(raw), _) => raw
                .parse::<IpAddr>()
                .map_err(|_| anyhow::anyhow!("SFU_PUBLIC_IP must be an IP address"))?,
            (None, Some(raw)) => raw
                .parse::<IpAddr>()
                .map_err(|_| anyhow::anyhow!("RELAY_PUBLIC_IP must be an IP address"))?,
            (None, None) => anyhow::bail!(
                "SFU_ENABLED needs SFU_PUBLIC_IP or RELAY_PUBLIC_IP, the address clients reach the media server on"
            ),
        };
        if ip.is_unspecified() || ip.is_multicast() {
            anyhow::bail!("SFU_PUBLIC_IP must be an address clients can reach");
        }
        if port == 0 {
            anyhow::bail!("SFU_PORT must be 1 to 65535");
        }
        if let Some((relay_port, min, max)) = relay
            && (port == relay_port || (min..=max).contains(&port))
        {
            anyhow::bail!(
                "SFU_PORT must differ from RELAY_PORT and lie outside RELAY_MIN_PORT..RELAY_MAX_PORT"
            );
        }
        if max_participants < 2 || max_streams == 0 || user_kib_per_sec == 0 {
            anyhow::bail!(
                "SFU_MAX_PARTICIPANTS must be at least 2, SFU_MAX_STREAMS and SFU_USER_KIB_PER_SEC at least 1"
            );
        }
        let any: IpAddr = match ip {
            IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
            IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
        };
        Ok(SfuConfig {
            bind: SocketAddr::new(any, port),
            public: SocketAddr::new(ip, port),
            max_participants: max_participants as usize,
            max_streams: max_streams as usize,
            user_bytes_per_sec: f64::from(user_kib_per_sec) * 1024.0,
        })
    }
}
