//! Local TURN endpoints are scoped to a routed relay and an account or identity.
//! A stream carries many TURN connections, with one immutable session number per
//! connection. The desktop never needs a user's login token.
use crate::{Forwarder, ProxyState, Stream};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_route::{
    Entry, Route, Tag,
    guard::Destination,
    rtc::{Credentials, Transport, Tunnels},
};
use rchat_turn_stream as wire;
use secrecy::{ExposeSecret, SecretString};
use std::{
    io,
    net::Ipv4Addr,
    num::NonZeroU16,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{broadcast, watch},
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep_until, timeout, timeout_at},
};

mod websocket;

const IDLE: Duration = Duration::from_secs(600);
const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_SESSIONS: usize = 256;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone)]
pub struct Grant {
    username: String,
    ticket: SecretString,
    expires_at: u64,
    tls: bool,
}

impl Grant {
    /// Validate the public grant fields. Only the instance checks the ticket's
    /// signature and membership when opening or renewing its stream.
    pub fn new(username: &str, ticket: SecretString, expires_at: u64, tls: bool) -> Option<Self> {
        let (life, opaque) = username.split_once(':')?;
        let token = ticket.expose_secret();
        if opaque.len() != 16
            || !opaque.bytes().all(|b| b.is_ascii_hexdigit())
            || !life.bytes().all(|b| b.is_ascii_digit())
            || life.parse::<u64>().ok()? <= now()
            || expires_at <= now()
            || token.len() > 128
            || wire::select(&wire::offered(token))? != token
        {
            return None;
        }
        let bytes = URL_SAFE_NO_PAD.decode(token).ok()?;
        if bytes.get(..16)? != opaque.as_bytes() || bytes.get(16..24)? != expires_at.to_be_bytes() {
            return None;
        }
        Some(Self {
            username: username.to_owned(),
            ticket,
            expires_at,
            tls,
        })
    }

    fn same_owner(&self, other: &Self) -> bool {
        self.username.split_once(':').map(|(_, opaque)| opaque)
            == other.username.split_once(':').map(|(_, opaque)| opaque)
            && self.tls == other.tls
    }
}

#[derive(Clone)]
pub struct Renewal {
    pub owner: Tag,
    pub instance: Destination,
}

#[derive(Clone)]
enum Access {
    Plain(String),
    Stream(Grant),
}

impl Access {
    fn same_owner(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Plain(a), Self::Plain(b)) => a == b,
            (Self::Stream(a), Self::Stream(b)) => a.same_owner(b),
            _ => false,
        }
    }

    fn accepts(&self, packet: &[u8]) -> bool {
        match self {
            Self::Plain(name) => wire::username(packet) == Ok(Some(name.as_str())),
            Self::Stream(grant) => wire::accepts_allocate(packet, &grant.username, now()),
        }
    }
}

struct Listener {
    route: Route,
    transport: Transport,
    port: NonZeroU16,
    access: watch::Sender<Access>,
    task: JoinHandle<()>,
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
pub struct RelayPool {
    forwarder: Forwarder,
    listeners: Arc<Mutex<Vec<Listener>>>,
    renewal: broadcast::Sender<Renewal>,
}

impl RelayPool {
    pub fn new(forwarder: Forwarder) -> Self {
        Self {
            forwarder,
            listeners: Arc::default(),
            renewal: broadcast::channel(64).0,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Renewal> {
        self.renewal.subscribe()
    }

    /// Only the host shell can add loopback ports it owns.
    pub fn plan<'a>(&'a self, grant: Option<Grant>, own_ports: &'a [u16]) -> Plan<'a> {
        Plan {
            pool: self,
            grant,
            own_ports,
        }
    }

    pub fn renew(&self, owner: &Tag, instance: &Destination, grant: Grant) -> bool {
        let listeners = self.listeners.lock().unwrap();
        let access = Access::Stream(grant);
        listeners.iter().any(|item| {
            let target = item.route.target();
            &target.destination == instance
                && target.tag.as_ref() == Some(owner)
                && item.same_owner(&access)
                && item.update(&access)
        })
    }

    pub fn reroute(&self) {
        let policy = self.forwarder.policy();
        self.listeners
            .lock()
            .unwrap()
            .retain(|l| !l.task.is_finished() && l.route.remake(&policy) == l.route);
    }
}

impl Listener {
    fn same_owner(&self, access: &Access) -> bool {
        self.access.borrow().same_owner(access)
    }

    fn update(&self, next: &Access) -> bool {
        if self.access.is_closed() {
            return false;
        }
        self.access.send_if_modified(|old| {
            if let (Access::Stream(a), Access::Stream(b)) = (&*old, next)
                && a.same_owner(b)
                && b.expires_at >= a.expires_at
                && a.ticket.expose_secret() != b.ticket.expose_secret()
            {
                *old = next.clone();
                return true;
            }
            false
        });
        true
    }
}

pub struct Plan<'a> {
    pool: &'a RelayPool,
    grant: Option<Grant>,
    own_ports: &'a [u16],
}

impl Tunnels for Plan<'_> {
    fn open(
        &mut self,
        relay: &Route,
        transport: Transport,
        credentials: &Credentials,
    ) -> Option<NonZeroU16> {
        let tag = relay.target().tag.clone()?;
        let policy = self.pool.forwarder.policy();
        if relay.held().is_some() || &relay.remake(&policy) != relay {
            return None;
        }
        let user = credentials.for_ice().0;
        let access = match transport {
            Transport::Stream => {
                let grant = self.grant.as_ref()?;
                if grant.username != user || grant.expires_at <= now() {
                    return None;
                }
                Access::Stream(grant.clone())
            }
            Transport::Tcp | Transport::Tls => Access::Plain(user.to_owned()),
        };
        let mut listeners = self.pool.listeners.lock().unwrap();
        listeners.retain(|l| !l.task.is_finished() && l.route.remake(&policy) == l.route);
        if let Some(item) = listeners.iter().find(|item| {
            item.route == *relay
                && item.transport == transport
                && item.same_owner(&access)
                && item.update(&access)
        }) {
            return Some(item.port);
        }
        if listeners.len() >= 256 {
            return None;
        }
        let runtime = tokio::runtime::Handle::try_current().ok()?;
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).ok()?;
        listener.set_nonblocking(true).ok()?;
        let port = NonZeroU16::new(listener.local_addr().ok()?.port())?;
        let listener = TcpListener::from_std(listener).ok()?;
        let (tx, rx) = watch::channel(access);
        let state = Tunnel {
            forwarder: self.pool.forwarder.clone(),
            route: relay.clone(),
            tag,
            own_ports: self.own_ports.to_vec(),
            renewal: self.pool.renewal.clone(),
        };
        let task = runtime.spawn(async move {
            match transport {
                Transport::Stream => websocket::serve(state, listener, rx).await,
                _ => state.plain(listener, rx, transport == Transport::Tls).await,
            }
        });
        listeners.push(Listener {
            route: relay.clone(),
            transport,
            port,
            access: tx,
            task,
        });
        Some(port)
    }
}

#[derive(Clone)]
struct Tunnel {
    forwarder: Forwarder,
    route: Route,
    tag: Tag,
    own_ports: Vec<u16>,
    renewal: broadcast::Sender<Renewal>,
}

impl Tunnel {
    fn refused(&self) {
        let _ = self.forwarder.events.send(ProxyState::Refused);
    }

    async fn dial(&self, tls: bool) -> Result<Box<dyn Stream>, ProxyState> {
        let entry = Entry::Account {
            tag: &self.tag,
            own_ports: &self.own_ports,
        };
        let socket = Box::new(self.forwarder.connect_route(entry, &self.route).await?);
        if tls {
            self.forwarder
                .dialer
                .tls(self.route.target().destination.host(), socket, false)
                .await
        } else {
            Ok(socket)
        }
    }

    async fn plain(self, listener: TcpListener, access: watch::Receiver<Access>, tls: bool) {
        let mut tasks = JoinSet::new();
        let mut idle = Instant::now() + IDLE;
        loop {
            tokio::select! {
                _ = sleep_until(idle), if tasks.is_empty() => break,
                _ = tasks.join_next(), if !tasks.is_empty() => {
                    idle = Instant::now() + IDLE;
                }
                next = listener.accept() => {
                    let Ok((local, addr)) = next else { break };
                    if !addr.ip().is_loopback() || tasks.len() >= MAX_SESSIONS { continue; }
                    let tunnel = self.clone();
                    let access = access.borrow().clone();
                    tasks.spawn(async move {
                        if tunnel.pipe(local, access, tls).await.is_err() { tunnel.refused(); }
                    });
                }
            }
        }
    }

    async fn pipe(&self, local: TcpStream, access: Access, tls: bool) -> io::Result<()> {
        let (mut reader, mut writer) = local.into_split();
        let mut incoming = Incoming::new(access);
        let first = incoming.next(&mut reader).await?;
        let remote = timeout(TIMEOUT, self.dial(tls))
            .await?
            .map_err(|_| io::ErrorKind::ConnectionRefused)?;
        let (mut upstream, mut output) = tokio::io::split(remote);
        output.write_all(&wire::padded(&first)).await?;
        tokio::select! {
            result = tokio::io::copy(&mut upstream, &mut writer) => result.map(|_| ()),
            result = async {
                loop {
                    let packet = incoming.next(&mut reader).await?;
                    output.write_all(&wire::padded(&packet)).await?;
                }
            } => result,
        }
    }
}

struct Incoming {
    access: Access,
    deadline: Option<Instant>,
    challenged: bool,
}

impl Incoming {
    fn new(access: Access) -> Self {
        Self {
            access,
            deadline: Some(Instant::now() + wire::ALLOCATE_DEADLINE),
            challenged: false,
        }
    }

    async fn next(&mut self, reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
        let packet = match self.deadline {
            Some(deadline) => timeout_at(deadline, read_packet(reader)).await??,
            None => read_packet(reader).await?,
        };
        if packet.starts_with(&[0, 3]) {
            match wire::username(&packet) {
                Ok(None) if !self.challenged && self.deadline.is_some() => self.challenged = true,
                Ok(Some(_)) if self.access.accepts(&packet) => self.deadline = None,
                _ => return Err(io::ErrorKind::PermissionDenied.into()),
            }
        } else if self.deadline.is_some() {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(packet)
    }
}

async fn read_packet(reader: &mut (impl AsyncRead + Unpin)) -> io::Result<Vec<u8>> {
    let mut header = [0; 4];
    reader.read_exact(&mut header).await?;
    let n = usize::from(u16::from_be_bytes([header[2], header[3]]));
    let total = n + if header[0] < 0x40 { 20 } else { 4 };
    if total > wire::TURN_FRAME_MAX {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut buf = vec![0; total.next_multiple_of(4)];
    buf[..4].copy_from_slice(&header);
    reader.read_exact(&mut buf[4..]).await?;
    let (packet, _) = wire::next_packet(&buf)
        .ok()
        .flatten()
        .ok_or(io::ErrorKind::InvalidData)?;
    let len = packet.len();
    buf.truncate(len);
    Ok(buf)
}

#[cfg(test)]
mod tests;
