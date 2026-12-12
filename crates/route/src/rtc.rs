use std::num::NonZeroU16;

use rchat_netguard::{Destination, Host};

use super::{Held, Made, Policy, Route, Tag, Target, route_conn};

const MAX_SERVERS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Stream,
    Tcp,
    Tls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallsOff {
    Held(Held),
    Stale,
    NoRelay,
    TooMany,
}

pub struct Credentials {
    user: String,
    password: String,
}

impl Credentials {
    pub fn new(user: String, password: String) -> Option<Self> {
        if [&user, &password]
            .iter()
            .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return None;
        }
        Some(Self { user, password })
    }

    pub fn for_ice(&self) -> (&str, &str) {
        (&self.user, &self.password)
    }
}

pub struct Server {
    url: String,
    destination: Destination,
    turn: bool,
    transport: Option<Transport>,
    credentials: Option<Credentials>,
}

impl Server {
    pub fn parse(raw: &str, credentials: Option<Credentials>) -> Option<Self> {
        if raw.len() > 300 || !raw.is_ascii() || raw.contains(['/', '@', '#', '%', '\\']) {
            return None;
        }
        let url = raw.to_ascii_lowercase();
        let (scheme, rest) = url.split_once(':')?;
        let (authority, query) = match rest.split_once('?') {
            None => (rest, None),
            Some((a, q)) => (a, Some(q)),
        };
        let (turn, default_port, transport) = match (scheme, query) {
            ("stun", None) => (false, 3478, None),
            ("stuns", None) => (false, 5349, None),
            ("turn", None | Some("transport=udp")) => (true, 3478, None),
            ("turn", Some("transport=tcp")) => (true, 3478, Some(Transport::Tcp)),
            ("turns", None | Some("transport=tcp")) => (true, 5349, Some(Transport::Tls)),
            _ => return None,
        };
        let (name, port) = if authority.ends_with(']') {
            (authority, default_port)
        } else if let Some((name, port)) = authority.rsplit_once(':') {
            if port.starts_with('0') || port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            (name, port.parse().ok()?)
        } else {
            (authority, default_port)
        };
        let destination = Destination::new(name, port)?;
        if destination.host().as_str() != name
            || destination.host().loopback()
            || super::hidden(destination.host()).is_some()
            || (!turn && credentials.is_some())
        {
            return None;
        }
        Some(Self {
            url,
            destination,
            turn,
            transport,
            credentials,
        })
    }

    pub fn destination(&self) -> &Destination {
        &self.destination
    }
}

pub struct Stream<'a> {
    pub relay: &'a Host,
    pub instance: &'a Destination,
    pub owner: &'a Tag,
    pub credentials: &'a Credentials,
    pub expires_at: u64,
}

pub trait Tunnels {
    fn open(
        &mut self,
        relay: &Route,
        transport: Transport,
        credentials: &Credentials,
    ) -> Option<NonZeroU16>;
}

pub enum Context<'a> {
    Browser {
        proxy_on: bool,
    },
    App {
        stream: Option<Stream<'a>>,
        tunnels: &'a mut dyn Tunnels,
    },
}

pub struct Ice<'a> {
    pub url: String,
    pub credentials: Option<&'a Credentials>,
}

pub struct Rtc<'a> {
    servers: Vec<Ice<'a>>,
    relay_only: bool,
}

impl<'a> Rtc<'a> {
    pub fn servers(&self) -> &[Ice<'a>] {
        &self.servers
    }

    pub fn relay_only(&self) -> bool {
        self.relay_only
    }
}

pub fn rtc_for<'a>(
    policy: &Policy,
    route: &Route,
    servers: &'a [Server],
    mut context: Context<'a>,
    now: u64,
) -> Result<Rtc<'a>, CallsOff> {
    if let Some(reason) = route.held() {
        return Err(CallsOff::Held(reason));
    }
    if &route.remake(policy) != route || matches!(route.made, Made::Engine(_)) {
        return Err(CallsOff::Stale);
    }
    if servers.len() > MAX_SERVERS {
        return Err(CallsOff::TooMany);
    }
    let proxied = !route.udp()
        || (policy.proxy_set() && route.target.destination.host().loopback())
        || matches!(context, Context::Browser { proxy_on: true });
    let mut selected = vec![];
    if !proxied {
        for server in servers {
            selected.push(Ice {
                url: server.url.clone(),
                credentials: server.credentials.as_ref(),
            });
        }
        return Ok(Rtc {
            servers: selected,
            relay_only: false,
        });
    }

    for server in servers.iter().filter(|server| server.turn) {
        let candidate = match &mut context {
            Context::Browser { .. } => {
                if server.transport.is_none() {
                    continue;
                }
                Ice {
                    url: server.url.clone(),
                    credentials: server.credentials.as_ref(),
                }
            }
            Context::App { stream, tunnels } => {
                let Some(owner) = route.target.tag.as_ref() else {
                    continue;
                };
                let (dest, transport, credentials) = match stream {
                    Some(grant)
                        if grant.relay == server.destination.host()
                            && grant.owner == owner
                            && grant.expires_at > now
                            && grant.instance == &route.target.destination =>
                    {
                        (grant.instance, Transport::Stream, grant.credentials)
                    }
                    _ => match (server.transport, server.credentials.as_ref()) {
                        (Some(transport), Some(credentials)) => {
                            (&server.destination, transport, credentials)
                        }
                        _ => continue,
                    },
                };
                let relay = route_conn(
                    policy,
                    Target {
                        destination: dest.clone(),
                        tag: Some(owner.clone()),
                    },
                );
                if relay.held().is_some() {
                    continue;
                }
                let Some(port) = tunnels.open(&relay, transport, credentials) else {
                    continue;
                };
                Ice {
                    url: format!("turn:127.0.0.1:{port}?transport=tcp"),
                    credentials: Some(credentials),
                }
            }
        };
        if !selected.iter().any(|other| other.url == candidate.url) {
            selected.push(candidate);
        }
    }
    if selected.is_empty() {
        return Err(CallsOff::NoRelay);
    }
    selected.sort_by_key(|s| !s.url.starts_with("turns:"));
    Ok(Rtc {
        servers: selected,
        relay_only: true,
    })
}
