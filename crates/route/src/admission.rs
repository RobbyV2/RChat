use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use rchat_netguard::{Guard, Lookups, Outbound, Refusal};

use super::{Engine, Held, Made, Path, Policy, Route, Tag, hidden};

#[derive(Clone, Copy)]
pub enum Entry<'a> {
    Webview { own_ports: &'a [u16] },
    Account { tag: &'a Tag, own_ports: &'a [u16] },
    Engine(Engine),
    Server(&'a Outbound),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Denied {
    Held(Held),
    Stale,
    Entry,
    Address,
    Lookup,
    PreviewsOff,
}

impl From<Refusal> for Denied {
    fn from(value: Refusal) -> Self {
        match value {
            Refusal::Address | Refusal::Port => Self::Address,
            Refusal::Lookup => Self::Lookup,
            Refusal::PreviewsOff => Self::PreviewsOff,
        }
    }
}

pub struct Admitted<'a> {
    route: &'a Route,
    pins: Option<Vec<SocketAddr>>,
}

impl<'a> Admitted<'a> {
    pub fn route(&self) -> &'a Route {
        self.route
    }

    pub fn pins(&self) -> Option<&[SocketAddr]> {
        self.pins.as_deref()
    }
}

pub fn admit<'a>(
    policy: &Policy,
    entry: Entry<'_>,
    route: &'a Route,
    lookups: &mut impl Lookups,
) -> Result<Admitted<'a>, Denied> {
    checked(policy, entry, route, lookups, !route.udp())
}

/// An explicit DIRECT answer from the operating system or a PAC file must
/// pass the same local address and pinning checks as a direct rule. This
/// never changes the route used for RTC selection or connection tracking.
pub fn admit_auto_direct<'a>(
    policy: &Policy,
    entry: Entry<'_>,
    route: &'a Route,
    lookups: &mut impl Lookups,
) -> Result<Admitted<'a>, Denied> {
    if !matches!(route.path(), Path::System | Path::Pac(_)) {
        return Err(Denied::Entry);
    }
    checked(policy, entry, route, lookups, false)
}

fn checked<'a>(
    policy: &Policy,
    entry: Entry<'_>,
    route: &'a Route,
    lookups: &mut impl Lookups,
    proxied: bool,
) -> Result<Admitted<'a>, Denied> {
    if let Some(reason) = route.held() {
        return Err(Denied::Held(reason));
    }
    if &route.remake(policy) != route {
        return Err(Denied::Stale);
    }
    let dest = &route.target.destination;
    let port = dest.port();
    let host = dest.host();
    let tag = route.target.tag.as_ref();
    let as_client = || {
        if proxied && host.blocked() && !route.named {
            return Err(Denied::Address);
        }
        Ok(())
    };
    let own_ports = match entry {
        Entry::Engine(engine) if route.made == Made::Engine(engine) => {
            if host.loopback() || hidden(host).is_some() {
                return Err(Denied::Address);
            }
            let checked = Guard::default()
                .federation(dest.clone())?
                .resolve(proxied, lookups)?;
            let pins = checked.pins().ok_or(Denied::Lookup)?.to_vec();
            return Ok(Admitted {
                route,
                pins: Some(pins),
            });
        }
        Entry::Server(outbound)
            if !matches!(route.made, Made::Engine(_))
                && tag.is_none()
                && outbound.destination() == dest =>
        {
            if outbound.is_configured() {
                as_client()?;
            }
            let checked = outbound.resolve(proxied, lookups)?;
            return Ok(Admitted {
                route,
                pins: checked.pins().map(<[_]>::to_vec),
            });
        }
        Entry::Webview { own_ports } if tag.is_none() && !matches!(route.made, Made::Engine(_)) => {
            own_ports
        }
        Entry::Account {
            tag: account,
            own_ports,
        } if tag == Some(account) => own_ports,
        _ => return Err(Denied::Entry),
    };

    as_client()?;
    let pins = if host.loopback() {
        if !own_ports.contains(&port) {
            return Err(Denied::Address);
        }
        let ip = host
            .literal()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST))
            .to_canonical();
        if !ip.is_loopback() {
            return Err(Denied::Address);
        }
        Some(vec![SocketAddr::new(ip, port)])
    } else if let Some(ip) = host.literal() {
        Some(vec![SocketAddr::new(ip, port)])
    } else if proxied {
        None
    } else {
        let answers = lookups.device(host)?;
        if answers.is_empty() || answers.len() > 64 {
            return Err(Denied::Lookup);
        }
        if answers.iter().any(|&ip| rchat_netguard::local(ip)) {
            return Err(Denied::Address);
        }
        Some(
            answers
                .into_iter()
                .map(|ip| SocketAddr::new(ip, port))
                .collect(),
        )
    };
    Ok(Admitted { route, pins })
}
