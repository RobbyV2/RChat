//! One connection boundary for the app's webview, shell, relay and own server.
//! The private dialer accepts only a route admitted by rchat-route.
#![forbid(unsafe_code)]

mod auto;
mod client;
mod connection;
mod dial;
mod keychain;
mod listener;
pub mod relay;
pub use keychain::{Keychain, KeychainError};

pub use client::RoutedClient;
pub use connection::Connection;
pub use dial::Stream;
pub use listener::{Endpoint, Gateway, Principal};
pub use rchat_route as route;
use rchat_route::{
    Denied, Entry, Held, Policy, Rerouted, Route, Target,
    guard::{Destination, Outbound},
    reroute, route_conn, route_for_engine,
};
pub use secrecy::SecretString;
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{copy_bidirectional, duplex},
    sync::broadcast,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProxyState {
    Ok,
    Unreachable,
    Refused,
    Auth,
    Held(Held),
    Blocked { host: String, port: u16 },
    PreviewsOff,
}

impl ProxyState {
    fn denied(reason: Denied, destination: &Destination) -> Self {
        match reason {
            Denied::Held(why) => Self::Held(why),
            Denied::Address => Self::Blocked {
                host: destination.host().as_str().to_owned(),
                port: destination.port(),
            },
            Denied::Lookup => Self::Unreachable,
            Denied::PreviewsOff => Self::PreviewsOff,
            Denied::Stale | Denied::Entry => Self::Refused,
        }
    }
}

/// The shell binds this to a profile. The keychain lookup runs off the async executor.
/// Returning None when authentication was configured always stops the connection.
pub trait Secrets: Send + Sync + 'static {
    fn read(&self, hop: &route::Hop) -> Option<SecretString>;
}

struct Active {
    server: bool,
    route: Route,
    stop: CancellationToken,
}

struct Table {
    policy: Policy,
    last: u64,
    active: BTreeMap<u64, Active>,
}

struct Lease {
    table: Arc<Mutex<Table>>,
    id: u64,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.table.lock().unwrap().active.remove(&self.id);
    }
}

#[derive(Clone)]
pub struct Forwarder {
    table: Arc<Mutex<Table>>,
    events: broadcast::Sender<ProxyState>,
    dialer: dial::Dialer,
}

impl Forwarder {
    pub fn new(policy: Policy, secrets: Arc<dyn Secrets>) -> Self {
        Self {
            table: Arc::new(Mutex::new(Table {
                policy,
                last: 0,
                active: BTreeMap::new(),
            })),
            events: broadcast::channel(64).0,
            dialer: dial::Dialer::new(secrets),
        }
    }

    pub fn policy(&self) -> Policy {
        self.table.lock().unwrap().policy.clone()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ProxyState> {
        self.events.subscribe()
    }

    /// Register pending dials in the same table as connected streams. Route changes
    /// therefore also interrupt DNS, keychain reads, proxy handshakes and idle sockets.
    pub fn update(&self, next: Policy) -> Rerouted {
        let mut table = self.table.lock().unwrap();
        let routes: Vec<_> = table
            .active
            .iter()
            .map(|(&id, a)| (id, a.route.clone()))
            .collect();
        let mut changes = reroute(&table.policy, &next, &routes);
        if table.policy.stored.previews_through_proxy() && !next.stored.previews_through_proxy() {
            for (&id, a) in &table.active {
                if a.server && !a.route.udp() && !changes.close.contains(&id) {
                    changes.close.push(id);
                }
            }
        }
        for id in &changes.close {
            if let Some(active) = table.active.remove(id) {
                active.stop.cancel();
            }
        }
        for active in table.active.values_mut() {
            active.route = active.route.remake(&next);
        }
        table.policy = next;
        changes
    }

    fn register(
        &self,
        route: &Route,
        server: bool,
    ) -> Result<(Policy, Lease, CancellationToken), ProxyState> {
        let mut table = self.table.lock().unwrap();
        if &route.remake(&table.policy) != route || table.active.len() >= 4096 {
            return Err(ProxyState::Refused);
        }
        if let Some(why) = route.held() {
            return Err(ProxyState::Held(why));
        }
        table.last = table.last.checked_add(1).ok_or(ProxyState::Refused)?;
        let id = table.last;
        let stop = CancellationToken::new();
        table.active.insert(
            id,
            Active {
                server,
                route: route.clone(),
                stop: stop.clone(),
            },
        );
        Ok((
            table.policy.clone(),
            Lease {
                table: self.table.clone(),
                id,
            },
            stop,
        ))
    }

    pub async fn server(&self, outbound: &Outbound) -> Result<Connection, ProxyState> {
        self.connect(Entry::Server(outbound), outbound.destination().clone())
            .await
    }

    pub async fn server_transport(
        &self,
        outbound: &Outbound,
        tls: bool,
        http2: bool,
    ) -> Result<Box<dyn Stream>, ProxyState> {
        let socket = Box::new(self.server(outbound).await?);
        if tls {
            self.dialer
                .tls(outbound.destination().host(), socket, http2)
                .await
        } else {
            Ok(socket)
        }
    }

    pub async fn connect(
        &self,
        entry: Entry<'_>,
        destination: Destination,
    ) -> Result<Connection, ProxyState> {
        let policy = self.policy();
        let route = match &entry {
            Entry::Engine(engine) => route_for_engine(&policy, *engine, destination),
            other => route_conn(
                &policy,
                Target {
                    destination,
                    tag: match other {
                        Entry::Account { tag, .. } => Some((*tag).clone()),
                        _ => None,
                    },
                },
            ),
        };
        self.connect_route(entry, &route).await
    }

    /// Reusing a relay plan after a route change is refused. The caller needs a new plan.
    pub async fn connect_route(
        &self,
        entry: Entry<'_>,
        route: &Route,
    ) -> Result<Connection, ProxyState> {
        let result = self.open(entry, route).await;
        if !route.udp() || result.is_err() {
            let _ = self
                .events
                .send(result.as_ref().err().cloned().unwrap_or(ProxyState::Ok));
        }
        result
    }

    async fn open(&self, entry: Entry<'_>, route: &Route) -> Result<Connection, ProxyState> {
        let (policy, lease, stop) = self.register(route, matches!(entry, Entry::Server(_)))?;
        let dial = self.dialer.open(&policy, entry, route);
        let mut socket = tokio::select! {
            biased;
            _ = stop.cancelled() => return Err(ProxyState::Refused),
            result = timeout(Duration::from_secs(20), dial) =>
                result.map_err(|_| ProxyState::Unreachable)??,
        };
        // A background owner lets the shell close even a socket the caller isn't polling.
        let (stream, mut pipe) = duplex(32 * 1024);
        let guard = stop.clone().drop_guard();
        tokio::spawn(async move {
            let _lease = lease;
            tokio::select! {
                biased;
                _ = stop.cancelled() => (),
                _ = copy_bidirectional(&mut pipe, &mut socket) => (),
            }
        });
        Ok(Connection {
            pipe: stream,
            _stop: guard,
        })
    }
}

#[cfg(test)]
mod tests;
