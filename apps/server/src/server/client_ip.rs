use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::extract::ConnectInfo;
use axum::http::header::FORWARDED;
use axum::http::{Extensions, HeaderMap, Request};
use tracing::warn;

use super::proxy_protocol::{Connection, Mode, ProxySource};

static WARNED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cidr {
    net: IpAddr,
    len: u8,
}

impl Cidr {
    pub fn parse(spec: &str) -> Option<Cidr> {
        let (addr, len) = match spec.split_once('/') {
            Some((addr, len)) => (addr, Some(len)),
            None => (spec, None),
        };
        let written = addr.trim().parse::<IpAddr>().ok()?;
        let net = written.to_canonical();
        let (max, offset) = match (written, net) {
            (IpAddr::V4(_), _) => (32, 0),
            (IpAddr::V6(_), IpAddr::V4(_)) => (128, 96),
            (IpAddr::V6(_), IpAddr::V6(_)) => (128, 0),
        };
        let len = match len {
            Some(len) => len.trim().parse::<u8>().ok().filter(|l| *l <= max)?,
            None => max,
        };
        let len = len.checked_sub(offset)?;
        Some(Cidr { net, len })
    }

    pub(crate) fn every_address(&self) -> bool {
        self.len == 0
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let (net, addr, width) = match (self.net, ip.to_canonical()) {
            (IpAddr::V4(n), IpAddr::V4(a)) => (u32::from(n) as u128, u32::from(a) as u128, 32),
            (IpAddr::V6(n), IpAddr::V6(a)) => (u128::from(n), u128::from(a), 128),
            (_, _) => return false,
        };
        (net ^ addr)
            .checked_shr(width - u32::from(self.len))
            .unwrap_or(0)
            == 0
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) enum ProxyPeers {
    #[default]
    Peer,
    Any,
    Listed(Arc<[Cidr]>),
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ClientHeader {
    #[default]
    Auto,
    ForwardedFor,
    Forwarded,
    Single(&'static str),
    ProxyProtocol,
}

const SINGLE: [&str; 4] = [
    "x-real-ip",
    "cf-connecting-ip",
    "true-client-ip",
    "fastly-client-ip",
];

impl ClientHeader {
    fn parse(raw: Option<&str>) -> anyhow::Result<Self> {
        let Some(raw) = raw else {
            return Ok(Self::Auto);
        };
        let name = raw.trim().to_ascii_lowercase();
        Ok(match name.as_str() {
            "x-forwarded-for" => Self::ForwardedFor,
            "forwarded" => Self::Forwarded,
            "proxy-protocol" => Self::ProxyProtocol,
            _ => match SINGLE.into_iter().find(|h| *h == name) {
                Some(key) => Self::Single(key),
                None => anyhow::bail!(
                    "CLIENT_IP_HEADER must be x-forwarded-for, forwarded, x-real-ip, cf-connecting-ip, true-client-ip, fastly-client-ip or proxy-protocol"
                ),
            },
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProxyTrust {
    pub(crate) peers: ProxyPeers,
    source: ClientHeader,
    pub(crate) protocol: Mode,
    pub(crate) network_self_public: bool,
}

#[derive(Default)]
pub(crate) struct OriginHeaders<'a> {
    pub(crate) host: Option<&'a str>,
    pub(crate) https: bool,
    pub(crate) port: Option<u16>,
}

impl ProxyTrust {
    #[cfg(test)]
    pub(crate) const ANY: Self = Self {
        peers: ProxyPeers::Any,
        source: ClientHeader::Auto,
        protocol: Mode::Off,
        network_self_public: false,
    };

    pub fn from_config(trust_proxy: bool, trusted: Option<&str>) -> anyhow::Result<Self> {
        let mut cidrs = Vec::new();
        for spec in trusted
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match Cidr::parse(spec) {
                Some(cidr) => cidrs.push(cidr),
                None => anyhow::bail!(
                    "TRUSTED_PROXIES entry {spec:?} is not an IP address or CIDR range (for example 10.0.0.0/8)"
                ),
            }
        }
        let peers = if !cidrs.is_empty() {
            ProxyPeers::Listed(cidrs.into())
        } else if trust_proxy {
            ProxyPeers::Any
        } else {
            ProxyPeers::Peer
        };
        Ok(Self {
            peers,
            ..Self::default()
        })
    }

    pub(crate) fn with_header(mut self, raw: Option<&str>) -> anyhow::Result<Self> {
        self.source = ClientHeader::parse(raw)?;
        Ok(self)
    }

    pub fn trusts(&self, ip: IpAddr) -> bool {
        match &self.peers {
            ProxyPeers::Peer => false,
            ProxyPeers::Any => true,
            ProxyPeers::Listed(cidrs) => cidrs.iter().any(|c| c.contains(ip)),
        }
    }

    fn selected(&self, headers: &HeaderMap) -> ClientHeader {
        match self.source {
            ClientHeader::Auto if headers.contains_key("x-forwarded-for") => {
                ClientHeader::ForwardedFor
            }
            ClientHeader::Auto if headers.contains_key("x-real-ip") => {
                ClientHeader::Single("x-real-ip")
            }
            ClientHeader::Auto => ClientHeader::Forwarded,
            source => source,
        }
    }

    // Only follow a hop written by a trusted peer. TRUST_PROXY trusts one proxy.
    fn walk<'a>(&self, hops: impl DoubleEndedIterator<Item = Option<Hop<'a>>>) -> Option<Hop<'a>> {
        let mut last = None;
        for next in hops.rev() {
            let Some(hop) = next else { break };
            let stop = matches!(self.peers, ProxyPeers::Any) || !self.trusts(hop.ip);
            last = Some(hop);
            if stop {
                break;
            }
        }
        last
    }

    fn forwarded<'a>(&self, headers: &'a HeaderMap) -> Option<Hop<'a>> {
        self.walk(headers.get_all(FORWARDED).iter().flat_map(|value| {
            parts(value.to_str().unwrap_or_default(), ',')
                .map(forwarded_element)
                .collect::<Vec<_>>()
        }))
    }

    pub fn client(&self, peer: IpAddr, headers: &HeaderMap) -> IpAddr {
        self.client_source(peer, headers).0
    }

    fn client_source(&self, peer: IpAddr, headers: &HeaderMap) -> (IpAddr, &'static str) {
        let peer = peer.to_canonical();
        if !self.trusts(peer) {
            if matches!(self.peers, ProxyPeers::Listed(_))
                && !WARNED.load(Ordering::Relaxed)
                && ClientIp::forwarded(headers)
                && !WARNED.swap(true, Ordering::Relaxed)
            {
                warn!(
                    "ignoring forwarded client address headers from a peer outside TRUSTED_PROXIES (logged once)"
                );
            }
            return (peer, "peer");
        }
        let selected = self.selected(headers);
        let address = match selected {
            ClientHeader::ForwardedFor => self
                .walk(headers.get_all("x-forwarded-for").iter().flat_map(|value| {
                    value.to_str().unwrap_or_default().split(',').map(|raw| {
                        Some(Hop {
                            ip: hop(raw)?,
                            host: None,
                            proto: None,
                        })
                    })
                }))
                .map(|h| h.ip),
            ClientHeader::Forwarded => self.forwarded(headers).map(|h| h.ip),
            ClientHeader::Single(name) => {
                let mut values = headers.get_all(name).iter();
                let address = values.next().and_then(|v| v.to_str().ok()).and_then(hop);
                if values.next().is_some() {
                    return (peer, "peer");
                }
                address
            }
            ClientHeader::ProxyProtocol | ClientHeader::Auto => None,
        };
        let Some(address) = address else {
            return (peer, "peer");
        };
        let name = match selected {
            ClientHeader::ForwardedFor => "x-forwarded-for",
            ClientHeader::Forwarded => "forwarded",
            ClientHeader::Single(name) => name,
            ClientHeader::ProxyProtocol | ClientHeader::Auto => "peer",
        };
        (address, name)
    }

    pub(crate) fn origin_headers<'a>(
        &self,
        peer: Option<IpAddr>,
        headers: &'a HeaderMap,
    ) -> OriginHeaders<'a> {
        if self.source == ClientHeader::ProxyProtocol || !peer.is_some_and(|ip| self.trusts(ip)) {
            return OriginHeaders::default();
        }
        let first = |name: &str| {
            headers
                .get(name)?
                .to_str()
                .ok()?
                .split(',')
                .next()
                .map(str::trim)
                .filter(|v| !v.is_empty())
        };
        let host = first("x-forwarded-host");
        let proto = first("x-forwarded-proto");
        // Only take RFC 7239 metadata from the same element as the client address.
        let entry = if (host.is_none() || proto.is_none())
            && self.selected(headers) == ClientHeader::Forwarded
        {
            self.forwarded(headers)
        } else {
            None
        };
        OriginHeaders {
            host: host.or_else(|| entry.as_ref()?.host),
            https: proto
                .or_else(|| entry.as_ref()?.proto)
                .is_some_and(|p| p.eq_ignore_ascii_case("https")),
            port: first("x-forwarded-port")
                .and_then(|p| p.parse().ok())
                .filter(|p| *p != 0),
        }
    }
}

struct Hop<'a> {
    ip: IpAddr,
    host: Option<&'a str>,
    proto: Option<&'a str>,
}

fn unquote(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    if let Some(start) = raw.strip_prefix('"') {
        start.strip_suffix('"').filter(|s| !s.contains(['"', '\\']))
    } else {
        (!raw.contains('"')).then_some(raw)
    }
}

fn hop(raw: &str) -> Option<IpAddr> {
    let raw = unquote(raw)?;
    raw.parse::<IpAddr>()
        .ok()
        .or_else(|| raw.parse::<SocketAddr>().ok().map(|a| a.ip()))
        .or_else(|| {
            raw.strip_prefix('[')
                .and_then(|r| r.strip_suffix(']'))
                .and_then(|r| r.parse().ok())
        })
        .map(|ip: IpAddr| ip.to_canonical())
}

// An extension parameter may contain a quoted comma or semicolon.
fn parts(value: &str, delimiter: char) -> impl Iterator<Item = &str> {
    let mut quoted = false;
    let mut escaped = false;
    value.split(move |c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        }
        !quoted && c == delimiter
    })
}

fn forwarded_element(element: &str) -> Option<Hop<'_>> {
    let (mut ip, mut host, mut proto) = (None, None, None);
    for pair in parts(element, ';') {
        let (name, value) = pair.split_once('=')?;
        match name.trim() {
            key if key.eq_ignore_ascii_case("for") => {
                if ip.replace(hop(value)?).is_some() {
                    return None;
                }
            }
            key if key.eq_ignore_ascii_case("host") => {
                if host.replace(unquote(value)?).is_some() {
                    return None;
                }
            }
            key if key.eq_ignore_ascii_case("proto") => {
                if proto.replace(unquote(value)?).is_some() {
                    return None;
                }
            }
            _ => {
                // A malformed extension cannot consume the comma before a later proxy.
                unquote(value)?;
            }
        }
    }
    Some(Hop {
        ip: ip?,
        host,
        proto,
    })
}

#[derive(Clone)]
pub struct ClientIp(pub ProxyTrust);

impl ClientIp {
    /// The rate-limit key of `req`, as `of` gives it.
    pub fn extract<T>(&self, req: &Request<T>) -> Option<IpAddr> {
        self.of(req.extensions(), req.headers())
    }

    /// The rate-limit key of a request from its extensions and headers: the client address,
    /// an IPv6 /64 as one.
    pub fn of(&self, extensions: &Extensions, headers: &HeaderMap) -> Option<IpAddr> {
        self.exact(extensions, headers)
            .map(crate::api::budget::group)
    }

    pub(crate) fn proxy_source(extensions: &Extensions) -> Option<ProxySource> {
        extensions.get::<ConnectInfo<Connection>>()?.0.source
    }

    /// Only a direct peer may provide HTTP forwarding headers or use peer-based privileges.
    pub(crate) fn direct_peer(extensions: &Extensions) -> Option<IpAddr> {
        if Self::proxy_source(extensions).is_some() {
            return None;
        }
        Self::peer(extensions)
    }

    /// The address of the connection itself.
    pub(crate) fn peer(extensions: &Extensions) -> Option<IpAddr> {
        if let Some(info) = extensions.get::<ConnectInfo<Connection>>() {
            return Some(info.0.peer.ip().to_canonical());
        }
        extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip().to_canonical())
            .or_else(|| {
                extensions
                    .get::<SocketAddr>()
                    .map(|a| a.ip().to_canonical())
            })
    }

    /// Whether the request names a client address in a forwarded header.
    pub(crate) fn forwarded(headers: &HeaderMap) -> bool {
        headers.contains_key("x-forwarded-for")
            || headers.contains_key(FORWARDED)
            || SINGLE.iter().any(|name| headers.contains_key(*name))
    }

    pub(crate) fn exact(&self, extensions: &Extensions, headers: &HeaderMap) -> Option<IpAddr> {
        self.resolved(extensions, headers).map(|(ip, _)| ip)
    }

    pub(crate) fn resolved(
        &self,
        extensions: &Extensions,
        headers: &HeaderMap,
    ) -> Option<(IpAddr, &'static str)> {
        match Self::proxy_source(extensions) {
            Some(ProxySource::Missing(ip)) => Some((ip.to_canonical(), "peer")),
            Some(source) => Some((source.ip(), "proxy-protocol")),
            None => Some(self.0.client_source(Self::peer(extensions)?, headers)),
        }
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderValue;

    use super::*;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            map.append(*name, HeaderValue::from_str(value).unwrap());
        }
        map
    }

    fn listed(spec: &str) -> ProxyTrust {
        ProxyTrust::from_config(false, Some(spec)).unwrap()
    }

    #[test]
    fn trust_settings_parse() {
        assert_eq!(
            ProxyTrust::from_config(false, None).unwrap(),
            ProxyTrust::default()
        );
        assert_eq!(
            ProxyTrust::from_config(true, None).unwrap(),
            ProxyTrust::ANY
        );
        assert_eq!(
            ProxyTrust::from_config(true, Some(" , ")).unwrap(),
            ProxyTrust::ANY
        );
        let trust = ProxyTrust::from_config(true, Some("10.0.0.0/8, 192.0.2.7,fd00::/8")).unwrap();
        assert!(matches!(&trust.peers, ProxyPeers::Listed(c) if c.len() == 3));
        assert!(trust.trusts(ip("10.255.0.1")) && trust.trusts(ip("192.0.2.7")));
        assert!(!trust.trusts(ip("192.0.2.8")) && !trust.trusts(ip("11.0.0.1")));
        assert!(trust.trusts(ip("fd12::1")) && !trust.trusts(ip("fe80::1")));
        assert!(trust.trusts(ip("::ffff:10.1.2.3")));
        assert!(listed("0.0.0.0/0").trusts(ip("203.0.113.1")));
        assert!(!listed("0.0.0.0/0").trusts(ip("2001:db8::1")));
        assert!(listed("::/0").trusts(ip("2001:db8::1")));
        for bad in ["10.0.0.0/33", "nope", "10.0.0.0/", "::/129", "10.0.0.0/8/1"] {
            assert!(ProxyTrust::from_config(false, Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn untrusted_peers_are_keyed_by_their_address() {
        let spoofed = headers(&[
            ("x-forwarded-for", "203.0.113.9"),
            ("x-real-ip", "203.0.113.10"),
            ("forwarded", "for=203.0.113.11"),
        ]);
        assert_eq!(
            ProxyTrust::default().client(ip("198.51.100.4"), &spoofed),
            ip("198.51.100.4")
        );
        let trust = listed("10.0.0.0/8");
        assert_eq!(
            trust.client(ip("198.51.100.4"), &spoofed),
            ip("198.51.100.4")
        );
        assert_eq!(
            trust.client(ip("::ffff:198.51.100.4"), &spoofed),
            ip("198.51.100.4")
        );
        assert_eq!(trust.client(ip("10.0.0.2"), &spoofed), ip("203.0.113.9"));
    }

    #[test]
    fn right_most_untrusted_hop_is_the_client() {
        let trust = listed("10.0.0.0/8");
        let chain = headers(&[("x-forwarded-for", "6.6.6.6, 203.0.113.9, 10.0.0.7")]);
        assert_eq!(trust.client(ip("10.0.0.2"), &chain), ip("203.0.113.9"));
        let lines = headers(&[
            ("x-forwarded-for", "6.6.6.6"),
            ("x-forwarded-for", "203.0.113.9"),
        ]);
        assert_eq!(trust.client(ip("10.0.0.2"), &lines), ip("203.0.113.9"));
        let inside = headers(&[("x-forwarded-for", "10.9.9.9, 10.0.0.7")]);
        assert_eq!(trust.client(ip("10.0.0.2"), &inside), ip("10.9.9.9"));
        assert_eq!(
            ProxyTrust::ANY.client(ip("10.0.0.2"), &chain),
            ip("10.0.0.7")
        );
        assert_eq!(
            trust.client(ip("10.0.0.2"), &HeaderMap::new()),
            ip("10.0.0.2")
        );
    }

    #[test]
    fn one_unlisted_proxy_gives_the_hop_it_wrote() {
        let peer = ip("10.0.0.2");
        let at =
            |value: &str| ProxyTrust::ANY.client(peer, &headers(&[("x-forwarded-for", value)]));
        assert_eq!(at("6.6.6.6, 203.0.113.9"), ip("203.0.113.9"));
        assert_eq!(at("203.0.113.9"), ip("203.0.113.9"));
        assert_eq!(at("203.0.113.9, garbage"), peer);
        assert_eq!(ProxyTrust::ANY.client(peer, &HeaderMap::new()), peer);
        let lines = headers(&[
            ("x-forwarded-for", "6.6.6.6"),
            ("x-forwarded-for", "203.0.113.9"),
        ]);
        assert_eq!(ProxyTrust::ANY.client(peer, &lines), ip("203.0.113.9"));
    }

    #[test]
    fn malformed_hops_stop_the_walk() {
        let trust = listed("10.0.0.0/8");
        let peer = ip("10.0.0.2");
        let at = |value: &str| trust.client(peer, &headers(&[("x-forwarded-for", value)]));
        assert_eq!(at("203.0.113.9, garbage"), peer);
        assert_eq!(at("garbage, 203.0.113.9"), ip("203.0.113.9"));
        assert_eq!(at("203.0.113.9, , 10.0.0.7"), ip("10.0.0.7"));
        assert_eq!(at(""), peer);
        assert_eq!(at("unknown"), peer);
        assert_eq!(at("203.0.113.9:4711"), ip("203.0.113.9"));
        assert_eq!(at("[2001:db8::1]:443"), ip("2001:db8::1"));
        assert_eq!(at("[2001:db8::2]"), ip("2001:db8::2"));
        assert_eq!(at("::ffff:203.0.113.9"), ip("203.0.113.9"));
        let mut binary = HeaderMap::new();
        binary.append(
            "x-forwarded-for",
            HeaderValue::from_bytes(b"203.0.113.9\xff").unwrap(),
        );
        binary.append("x-forwarded-for", HeaderValue::from_static("203.0.113.10"));
        assert_eq!(trust.client(peer, &binary), ip("203.0.113.10"));
        binary.append("x-forwarded-for", HeaderValue::from_bytes(b"\xfe").unwrap());
        assert_eq!(trust.client(peer, &binary), peer);
    }

    #[test]
    fn real_ip_and_forwarded_headers() {
        let trust = listed("10.0.0.0/8");
        let peer = ip("10.0.0.2");
        let real = headers(&[("x-real-ip", "203.0.113.9")]);
        assert_eq!(trust.client(peer, &real), ip("203.0.113.9"));
        assert_eq!(trust.client(peer, &headers(&[("x-real-ip", "nope")])), peer);
        let forwarded = headers(&[(
            "forwarded",
            "for=6.6.6.6, for=\"[2001:db8:cafe::17]:4711\";proto=https, for=10.0.0.7;by=10.0.0.2",
        )]);
        assert_eq!(trust.client(peer, &forwarded), ip("2001:db8:cafe::17"));
        assert_eq!(
            trust.client(
                peer,
                &headers(&[("forwarded", "for=_hidden, for=10.0.0.7")])
            ),
            ip("10.0.0.7")
        );
        assert_eq!(
            trust.client(peer, &headers(&[("forwarded", "proto=https")])),
            peer
        );
        let both = headers(&[
            ("x-forwarded-for", "203.0.113.9"),
            ("forwarded", "for=6.6.6.6"),
        ]);
        assert_eq!(trust.client(peer, &both), ip("203.0.113.9"));
        let passed_through =
            headers(&[("x-forwarded-for", "6.6.6.6"), ("x-real-ip", "203.0.113.9")]);
        assert_eq!(trust.client(peer, &passed_through), ip("6.6.6.6"));
    }

    #[test]
    fn a_selected_header_is_the_only_source_and_requires_a_trusted_peer() {
        let peer = ip("10.0.0.2");
        let visitor = ip("192.0.2.33");
        let all = [
            ("x-forwarded-for", "192.0.2.1, 10.0.0.1"),
            ("forwarded", "for=192.0.2.2, for=10.0.0.1"),
            ("x-real-ip", "192.0.2.3"),
            ("cf-connecting-ip", "192.0.2.4"),
            ("true-client-ip", "192.0.2.5"),
            ("fastly-client-ip", "192.0.2.6"),
        ];
        let headers = headers(&all);
        for (index, (name, _)) in all.iter().enumerate() {
            let trust = listed("10.0.0.0/8").with_header(Some(name)).unwrap();
            assert_eq!(
                trust.client(peer, &headers),
                ip(&format!("192.0.2.{}", index + 1)),
                "{name}"
            );
            assert_eq!(trust.client(visitor, &headers), visitor, "{name}");
            let mut other = headers.clone();
            other.remove(*name);
            assert_eq!(trust.client(peer, &other), peer, "{name}");
            other.insert(*name, HeaderValue::from_static("unknown"));
            assert_eq!(trust.client(peer, &other), peer, "{name}");
        }
        let transport = listed("10.0.0.0/8")
            .with_header(Some("proxy-protocol"))
            .unwrap();
        assert_eq!(transport.client(peer, &headers), peer);
        assert!(
            transport
                .origin_headers(Some(peer), &headers)
                .host
                .is_none()
        );
        assert!(ProxyTrust::default().with_header(Some("x-user")).is_err());
    }

    #[test]
    fn a_single_address_is_not_a_chain() {
        let peer = ip("10.0.0.2");
        for name in SINGLE {
            let trust = listed("10.0.0.0/8").with_header(Some(name)).unwrap();
            for h in [
                headers(&[(name, "192.0.2.3, 192.0.2.4")]),
                headers(&[(name, "192.0.2.3"), (name, "192.0.2.4")]),
                headers(&[(name, "\"192.0.2.3")]),
            ] {
                assert!(ClientIp::forwarded(&h));
                assert_eq!(trust.client(peer, &h), peer);
            }
            assert_eq!(
                trust.client(peer, &headers(&[(name, "::ffff:192.0.2.17")])),
                ip("192.0.2.17")
            );
        }
    }

    #[test]
    fn origin_and_address_come_from_the_same_forwarded_hop() {
        let proxy = ip("10.0.0.2");
        let trust = listed("10.0.0.0/8").with_header(Some("forwarded")).unwrap();
        let mut values = headers(&[
            ("forwarded", "for=192.0.2.4;host=untrusted.example"),
            (
                "forwarded",
                "For=\"[2001:db8::7]:1234\";proto=HTTPS;Host=\"chat.example:8443\";other=\"a, b; c\", for=10.0.0.3;host=inner.example",
            ),
            ("x-forwarded-port", "8443"),
        ]);
        assert_eq!(trust.client(proxy, &values), ip("2001:db8::7"));
        let chosen = trust.origin_headers(Some(proxy), &values);
        assert!(chosen.https);
        assert_eq!(chosen.host, Some("chat.example:8443"));
        assert_eq!(chosen.port, Some(8443));
        for peer in [None, Some(ip("192.0.2.7"))] {
            let direct = trust.origin_headers(peer, &values);
            assert!(!direct.https && direct.host.is_none() && direct.port.is_none());
        }
        values.insert(
            "x-forwarded-host",
            HeaderValue::from_static("public.example"),
        );
        values.insert("x-forwarded-proto", HeaderValue::from_static("http"));
        let preferred = trust.origin_headers(Some(proxy), &values);
        assert_eq!(preferred.host, Some("public.example"));
        assert!(!preferred.https);
        for line in [
            "for=192.0.2.4;for=192.0.2.5",
            "for=192.0.2.4;ext=\"incomplete, for=192.0.2.5",
            "for=unknown;host=untrusted.example",
        ] {
            let invalid = headers(&[("forwarded", line)]);
            assert_eq!(trust.client(proxy, &invalid), proxy);
            assert!(trust.origin_headers(Some(proxy), &invalid).host.is_none());
        }
    }

    #[test]
    fn extractor_reads_the_connection_peer() {
        let key = ClientIp(listed("127.0.0.0/8"));
        let mut req = Request::builder()
            .header("x-forwarded-for", "203.0.113.9")
            .body(())
            .unwrap();
        assert!(key.extract(&req).is_none());
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 5000))));
        assert_eq!(key.extract(&req).unwrap(), ip("203.0.113.9"));
        let mut direct = Request::builder()
            .header("x-forwarded-for", "203.0.113.9")
            .body(())
            .unwrap();
        direct
            .extensions_mut()
            .insert(ConnectInfo(SocketAddr::from(([192, 0, 2, 1], 5000))));
        assert_eq!(key.extract(&direct).unwrap(), ip("192.0.2.1"));
    }
}
