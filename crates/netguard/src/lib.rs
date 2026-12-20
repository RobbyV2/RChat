#![forbid(unsafe_code)]

pub mod client;
pub mod network;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::num::NonZeroU16;

use url::Url;

fn v4_blocked(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        || a == 0
        || (a == 100 && (64..128).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 192 && b == 88 && c == 99)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 240
}

/// The IPv4 address an IPv6 address stands for: IPv4-mapped (`::ffff:a.b.c.d`),
/// IPv4-translated (`::ffff:0:a.b.c.d`), NAT64 (`64:ff9b::a.b.c.d`) and 6to4 (`2002:aabb:ccdd::`).
pub fn embedded_v4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let s = ip.segments();
    let o = ip.octets();
    let tail = Ipv4Addr::new(o[12], o[13], o[14], o[15]);
    match s {
        [0, 0, 0, 0, 0, 0xffff, _, _] => Some(tail),
        [0, 0, 0, 0, 0xffff, 0, _, _] => Some(tail),
        [0x64, 0xff9b, 0, 0, 0, 0, _, _] => Some(tail),
        [0x2002, _, _, _, _, _, _, _] => Some(Ipv4Addr::new(o[2], o[3], o[4], o[5])),
        _ => None,
    }
}

fn v6_blocked(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    let global_unicast = s[0] & 0xe000 == 0x2000;
    !global_unicast
        || s[0] == 0x2001 && s[1] < 0x0200
        || s[0] == 0x2001 && s[1] == 0x0db8
        || s[0] == 0x3fff && s[1] < 0x1000
        || s[0] == 0x2002 && embedded_v4(ip).is_none_or(v4_blocked)
}

/// True when the instance must not talk to this address on anyone's behalf: loopback, private
/// (RFC 1918, ULA), link-local, CGNAT, multicast, unspecified, documentation, reserved and
/// cloud metadata addresses, including IPv4 written as IPv6. Shared by the relay, link
/// previews, identity discovery and outgoing webhooks.
pub fn blocked(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4_blocked(v4),
        IpAddr::V6(v6) => match embedded_v4(v6) {
            Some(v4) if v6.segments()[0] != 0x2002 => v4_blocked(v4),
            Some(_) | None => v6_blocked(v6),
        },
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Host {
    text: String,
    literal: Option<IpAddr>,
}

impl Host {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty()
            || raw.len() > 1024
            || raw.contains('%')
            || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let host = match raw.parse::<Ipv6Addr>() {
            Ok(ip) => url::Host::Ipv6(ip),
            Err(_) => url::Host::parse(raw).ok()?,
        };
        let (text, literal) = match host {
            url::Host::Domain(name) => {
                let name = name.strip_suffix('.').unwrap_or(&name);
                if name.len() > 253
                    || !name.split('.').all(|label| {
                        (1..=63).contains(&label.len())
                            && !label.starts_with('-')
                            && !label.ends_with('-')
                            && label
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                    })
                {
                    return None;
                }
                (name.to_ascii_lowercase(), None)
            }
            url::Host::Ipv4(ip) => (ip.to_string(), Some(IpAddr::V4(ip))),
            url::Host::Ipv6(ip) => (format!("[{ip}]"), Some(IpAddr::V6(ip))),
        };
        Some(Self { text, literal })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn literal(&self) -> Option<IpAddr> {
        self.literal
    }

    pub fn loopback(&self) -> bool {
        match self.literal {
            Some(ip) => local(ip),
            None => self.text == "localhost" || self.text.ends_with(".localhost"),
        }
    }

    pub fn blocked(&self) -> bool {
        self.loopback() || self.literal.is_some_and(blocked)
    }
}

fn inner(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => embedded_v4(v6).map(IpAddr::V4).unwrap_or(ip),
        IpAddr::V4(_) => ip,
    }
}

pub fn local(ip: IpAddr) -> bool {
    let ip = inner(ip);
    ip.is_loopback() || ip.is_unspecified()
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Destination {
    host: Host,
    port: NonZeroU16,
}

impl Destination {
    pub fn new(host: &str, port: u16) -> Option<Self> {
        Some(Self {
            host: Host::parse(host)?,
            port: NonZeroU16::new(port)?,
        })
    }

    pub fn from_url(url: &Url) -> Option<Self> {
        if !matches!(url.scheme(), "http" | "https" | "ws" | "wss")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return None;
        }
        Self::new(url.host_str()?, url.port_or_known_default()?)
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port.get()
    }
}

pub struct OperatorServices(Vec<Destination>);

impl OperatorServices {
    pub fn parse(s3: Option<&Url>, issuer: Option<&Url>, peers: &[Url]) -> Option<Self> {
        s3.into_iter()
            .chain(issuer)
            .chain(peers)
            .map(Destination::from_url)
            .collect::<Option<Vec<_>>>()
            .map(Self)
    }

    pub fn configured(&self, dest: &Destination) -> Option<Outbound> {
        self.0.contains(dest).then(|| Outbound {
            dest: dest.clone(),
            kind: Kind::Configured,
        })
    }
}

#[derive(Default)]
pub struct Guard {
    pub own_hosts: Vec<Host>,
    pub own_addresses: Vec<IpAddr>,
    pub exceptions: Vec<Destination>,
    pub previews_through_proxy: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    Address,
    Port,
    Lookup,
    PreviewsOff,
}

#[derive(Clone, PartialEq, Eq)]
enum Kind {
    Configured,
    Exception,
    Restricted {
        own: Vec<IpAddr>,
        allow_remote_name: bool,
    },
}

#[derive(Clone, PartialEq, Eq)]
pub struct Outbound {
    dest: Destination,
    kind: Kind,
}

impl Guard {
    pub fn guarded(&self, dest: Destination) -> Result<Outbound, Refusal> {
        if self.exceptions.contains(&dest) && !dest.host.loopback() {
            return Ok(Outbound {
                dest,
                kind: Kind::Exception,
            });
        }
        if !matches!(dest.port(), 80 | 443) {
            return Err(Refusal::Port);
        }
        self.public(dest)
    }

    /// A webhook or another public service whose port is chosen by the caller.
    pub fn public(&self, dest: Destination) -> Result<Outbound, Refusal> {
        self.restrict(dest, self.previews_through_proxy)
    }

    pub fn federation(&self, dest: Destination) -> Result<Outbound, Refusal> {
        self.restrict(dest, true)
    }

    fn restrict(&self, dest: Destination, allow_remote_name: bool) -> Result<Outbound, Refusal> {
        if dest.host.blocked()
            || self.own_hosts.contains(&dest.host)
            || dest
                .host
                .literal
                .is_some_and(|ip| !permitted(ip, &self.own_addresses))
        {
            return Err(Refusal::Address);
        }
        Ok(Outbound {
            dest,
            kind: Kind::Restricted {
                own: self.own_addresses.clone(),
                allow_remote_name,
            },
        })
    }
}

fn permitted(ip: IpAddr, own: &[IpAddr]) -> bool {
    !blocked(ip) && !own.iter().any(|&ours| inner(ours) == inner(ip))
}

pub trait Lookups {
    fn device(&mut self, host: &Host) -> Result<Vec<IpAddr>, Refusal>;
    /// None means the hop has no name lookup facility. Lookup errors must not fall back.
    fn hop(&mut self, host: &Host) -> Option<Result<Vec<IpAddr>, Refusal>>;
}

#[derive(Clone, PartialEq, Eq)]
pub struct Checked {
    dest: Destination,
    pins: Option<Vec<SocketAddr>>,
}

impl Checked {
    pub fn destination(&self) -> &Destination {
        &self.dest
    }

    /// None passes the name to the proxy without a device lookup.
    pub fn pins(&self) -> Option<&[SocketAddr]> {
        self.pins.as_deref()
    }
}

impl Outbound {
    pub fn destination(&self) -> &Destination {
        &self.dest
    }

    pub fn is_configured(&self) -> bool {
        matches!(self.kind, Kind::Configured)
    }

    /// Device opt-in for guarded names when the chosen proxy cannot resolve
    /// them separately. Literal, port and own-host exclusions are unchanged.
    pub fn allow_proxy_names(&self) -> Self {
        let mut copy = self.clone();
        if let Kind::Restricted {
            allow_remote_name, ..
        } = &mut copy.kind
        {
            *allow_remote_name = true;
        }
        copy
    }

    pub fn resolve(&self, proxied: bool, lookups: &mut impl Lookups) -> Result<Checked, Refusal> {
        let host = self.dest.host();
        let addrs = match host.literal() {
            Some(ip) => Some(vec![ip]),
            None if !proxied => Some(lookups.device(host)?),
            None => match &self.kind {
                Kind::Restricted {
                    allow_remote_name, ..
                } => match lookups.hop(host) {
                    Some(answers) => Some(answers?),
                    None if *allow_remote_name => None,
                    None => return Err(Refusal::PreviewsOff),
                },
                Kind::Configured | Kind::Exception => None,
            },
        };
        self.check(addrs)
    }

    /// Resolve a direct connection once. The caller supplies its asynchronous DNS
    /// service, but never chooses the port or which answers are checked.
    #[cfg(feature = "resolve")]
    pub async fn resolve_direct(
        &self,
        lookup: impl AsyncFnOnce(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
    ) -> Result<Checked, Refusal> {
        let host = self.dest.host();
        let answers = match host.literal() {
            Some(ip) => vec![ip],
            None => lookup(host.as_str(), self.dest.port())
                .await
                .map_err(|_| Refusal::Lookup)?
                .into_iter()
                .map(|addr| addr.ip())
                .collect(),
        };
        self.check(Some(answers))
    }

    fn check(&self, addrs: Option<Vec<IpAddr>>) -> Result<Checked, Refusal> {
        let host = self.dest.host();
        let pins = if let Some(addrs) = addrs {
            if addrs.is_empty() || addrs.len() > 64 {
                return Err(Refusal::Lookup);
            }
            let mut result = Vec::with_capacity(addrs.len());
            for ip in addrs {
                let ok = match &self.kind {
                    Kind::Restricted { own, .. } => permitted(ip, own),
                    Kind::Configured => local(ip) == host.loopback(),
                    Kind::Exception => !local(ip),
                };
                if !ok {
                    return Err(Refusal::Address);
                }
                result.push(SocketAddr::new(ip, self.dest.port()));
            }
            Some(result)
        } else {
            None
        };
        Ok(Checked {
            dest: self.dest.clone(),
            pins,
        })
    }
}
