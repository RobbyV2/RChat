//! TURN over the instance's WebSocket and optional browser TLS listener.
mod pipe;
mod turns;

use super::*;
use crate::api::{ApiError, ApiErrorBody, Authed, access::not_found};
use crate::limits::Limits as ServerLimits;
use crate::state::AppState;
use axum::response::IntoResponse;
use axum::{
    Json,
    extract::{
        State,
        ws::{Message as Ws, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, header::SEC_WEBSOCKET_PROTOCOL},
    response::Response,
};
use futures_util::{SinkExt, StreamExt};
pub(super) use pipe::Input;
use pipe::{Output, Session};
use rchat_turn_stream::{ALLOCATE_DEADLINE, EMPTY_SOCKET, Frame, PROTOCOL, TURN_FRAME_MAX, Ticket};
use std::hash::{BuildHasher, RandomState};
use tokio::sync::{mpsc, watch};
pub(crate) use turns::tls;

#[derive(Default)]
struct Counts {
    total: usize,
    users: HashMap<String, (usize, watch::Sender<()>)>,
}

pub(super) struct Streams {
    input: mpsc::Sender<Input>,
    counts: Arc<Mutex<Counts>>,
    keys: RandomState,
}

struct Lease {
    counts: Arc<Mutex<Counts>>,
    name: String,
    revoked: watch::Receiver<()>,
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Ok(mut counts) = self.counts.lock() {
            counts.total -= 1;
            if let Some((n, _)) = counts.users.get_mut(&self.name) {
                *n -= 1;
                if *n == 0 {
                    counts.users.remove(&self.name);
                }
            }
        }
    }
}

impl Streams {
    pub(super) fn new() -> (Self, mpsc::Receiver<Input>) {
        let (input, receiver) = mpsc::channel(256);
        (
            Self {
                input,
                counts: Arc::default(),
                keys: RandomState::new(),
            },
            receiver,
        )
    }

    fn admit(&self, name: &str, limits: &ServerLimits) -> Result<Lease, ApiError> {
        let full = || {
            ApiError::unavailable(
                "This instance's relay is full right now. Try again in a minute.",
                Some(60),
            )
        };
        let mut counts = self.counts.lock().map_err(|_| full())?;
        if limits.relay_tunnels_max != 0 && counts.total >= limits.relay_tunnels_max as usize {
            return Err(full());
        }
        let (used, revoked) = counts
            .users
            .entry(name.to_owned())
            .or_insert_with(|| (0, watch::channel(()).0));
        if *used >= limits.relay_tunnels_per_user as usize {
            return Err(full());
        }
        *used += 1;
        let revoked = revoked.subscribe();
        counts.total += 1;
        Ok(Lease {
            counts: self.counts.clone(),
            name: name.to_owned(),
            revoked,
        })
    }

    pub(super) fn revoke(&self, name: &str) {
        if let Ok(counts) = self.counts.lock()
            && let Some((_, signal)) = counts.users.get(name)
        {
            signal.send_replace(());
        }
    }

    pub(super) fn users(&self, names: &mut HashSet<String>) {
        if let Ok(counts) = self.counts.lock() {
            names.extend(counts.users.keys().cloned());
        }
    }

    fn source(&self, opaque: &str) -> IpAddr {
        // Both of the listener's address buckets remain private to this account.
        let id = self.keys.hash_one(opaque);
        IpAddr::V6(Ipv6Addr::from((u128::from(id) << 64) | 1))
    }
}

/// A one-account credential for opening or renewing a relay stream.
#[derive(Serialize, ToSchema)]
pub struct RelayTicket {
    /// Present as a second WebSocket protocol offer. Keep out of URLs.
    ticket: String,
    /// Unix time in seconds. Renew before this time to open more sessions.
    expires_at: i64,
}

fn enabled(state: &AppState) -> bool {
    state
        .instance
        .ice
        .relay
        .as_ref()
        .is_some_and(|r| r.turn && r.stream)
}

/// Issue a relay stream ticket
///
/// The ticket is valid for ten minutes and authorizes only this account's TURN user.
#[utoipa::path(post, path="/api/v1/relay/ticket", tag="Instance", responses(
    (status=200, description="Short-lived ticket for a relay tunnel", body=RelayTicket),
    (status=401, description="Sign-in required", body=ApiErrorBody),
    (status=404, description="Relay streams are off", body=ApiErrorBody),
    (status=429, description="Too many requests", body=ApiErrorBody)
),security(("bearer"=[])))]
pub(crate) async fn relay_ticket(
    State(state): State<AppState>,
    Authed(user): Authed,
) -> Result<Response, ApiError> {
    if !enabled(&state) {
        return Err(not_found());
    }
    let secret = state.instance.relay_secret.expose();
    let name = opaque(secret, &user.username);
    let (ticket, expires) =
        Ticket::issue(secret.as_bytes(), &name, state.clock.unix().max(0) as u64)
            .ok_or_else(not_found)?;
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(RelayTicket {
            ticket,
            expires_at: expires as i64,
        }),
    )
        .into_response())
}

fn valid(relay: &Relay, ticket: &Ticket) -> bool {
    relay.shared.revoked.lock().is_ok_and(|revoked| {
        revoked
            .get(ticket.opaque())
            .is_none_or(|at| ticket.issued_at() > *at)
    })
}

/// Open a relay stream
///
/// Offer both `rchat-relay` and `rchat-relay.<ticket>`. The server selects only
/// `rchat-relay`. Binary frames start with a two-byte big-endian session id and an
/// operation byte. Open (0), data (1), close (2) and refused (3) refer to one session.
/// Renew (4) carries a new ticket for the same account on session zero.
#[utoipa::path(get, path="/api/v1/relay/stream", tag="Realtime", responses(
    (status=101, description="Relay WebSocket"),
    (status=404, description="Stream unavailable or ticket invalid", body=ApiErrorBody),
    (status=503, description="The relay is full", body=ApiErrorBody)
),security(()))]
pub(crate) async fn relay_stream(
    State(state): State<AppState>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    if !enabled(&state) {
        return Err(not_found());
    }
    let relay = state.relay.ok_or_else(not_found)?;
    let offers = headers
        .get_all(SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .map(|value| value.to_str().ok())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(not_found)?
        .join(",");
    let ticket = rchat_turn_stream::select(&offers)
        .and_then(|t| Ticket::verify(relay.secret.as_bytes(), t, unix_now()))
        .ok_or_else(not_found)?;
    if !valid(&relay, &ticket) {
        return Err(not_found());
    }
    let ws = upgrade.map_err(|_| not_found())?;
    let lease = relay.streams.admit(ticket.opaque(), &state.limits)?;
    if !valid(&relay, &ticket) {
        return Err(not_found());
    }
    Ok(ws
        .protocols([PROTOCOL])
        .max_frame_size(TURN_FRAME_MAX + 3)
        .max_message_size(TURN_FRAME_MAX + 3)
        .on_upgrade(move |socket| run(socket, relay, lease, ticket)))
}

struct Tunnel {
    sessions: HashMap<u16, Session>,
    used: Box<[u64; 1024]>,
    empty: Option<Instant>,
    ticket: Ticket,
    source: IpAddr,
    out: Output,
    relay: Arc<Relay>,
}

impl Tunnel {
    fn new(relay: Arc<Relay>, ticket: Ticket, out: Output) -> Self {
        let source = relay.streams.source(ticket.opaque());
        Self {
            sessions: HashMap::new(),
            used: Box::new([0; 1024]),
            empty: Some(Instant::now() + EMPTY_SOCKET),
            ticket,
            source,
            out,
            relay,
        }
    }

    fn deadline(&self) -> Option<Instant> {
        self.empty
            .or_else(|| self.sessions.values().filter_map(|s| s.deadline).min())
    }

    async fn end(&mut self, id: u16) {
        if let Some(session) = self.sessions.remove(&id) {
            session.finish().await;
            if self.sessions.is_empty() {
                self.empty = Some(Instant::now() + EMPTY_SOCKET);
            }
        }
    }

    async fn expire(&mut self, at: Instant) -> bool {
        if self.empty.is_some_and(|until| at >= until) {
            return false;
        }
        let ids: Vec<_> = self
            .sessions
            .iter()
            .filter(|(_, s)| s.closed() || s.deadline.is_some_and(|until| at >= until))
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.end(id).await;
            if !self.out.send(Frame::Refused(id, 2).encode()) {
                return false;
            }
        }
        true
    }

    async fn handle(&mut self, frame: Frame<'_>, now: u64) -> bool {
        match frame {
            Frame::Open(id) => {
                let word = &mut self.used[usize::from(id) / 64];
                let bit = 1u64 << (id % 64);
                if *word & bit != 0
                    || self.ticket.expires_at() <= now
                    || self.sessions.len() >= self.relay.quotas.capacity.user_allocations
                {
                    return self.out.send(Frame::Refused(id, 1).encode());
                }
                *word |= bit;
                self.sessions.insert(
                    id,
                    Session::new(&self.relay, &self.out, self.source, Some(id)),
                );
                self.empty = None;
            }
            Frame::Close(id) => self.end(id).await,
            Frame::Data(id, packet) => {
                let Some(session) = self.sessions.get_mut(&id) else {
                    return self.out.send(Frame::Refused(id, 2).encode());
                };
                let same = match rchat_turn_stream::username(packet) {
                    Ok(None) => true,
                    Ok(Some(name)) => name
                        .split_once(':')
                        .is_some_and(|(_, user)| user == self.ticket.opaque()),
                    Err(_) => false,
                };
                if !same || session.packet(packet).await.is_err() {
                    self.end(id).await;
                    return self.out.send(Frame::Refused(id, 2).encode());
                }
            }
            Frame::Renew(raw) => {
                let Some(ticket) = Ticket::verify(self.relay.secret.as_bytes(), raw, now) else {
                    return false;
                };
                if ticket.opaque() != self.ticket.opaque() || !valid(&self.relay, &ticket) {
                    return false;
                }
                self.ticket = ticket;
            }
            Frame::Refused(..) => return false,
        }
        true
    }
}

async fn run(socket: WebSocket, relay: Arc<Relay>, mut lease: Lease, ticket: Ticket) {
    let mut stop = relay.stop.subscribe();
    if *stop.borrow() {
        return;
    }
    let (out, mut rx) = Output::new();
    let closed = out.closed.clone();
    let mut tunnel = Tunnel::new(relay, ticket, out);
    let (mut sink, mut input) = socket.split();
    let send = async {
        while let Some(packet) = rx.recv().await {
            if sink.send(Ws::Binary(packet.bytes.into())).await.is_err() {
                break;
            }
        }
    };
    let read = async {
        loop {
            let now = unix_now();
            if tunnel.sessions.is_empty() && now >= tunnel.ticket.expires_at() {
                break;
            }
            let deadline = tunnel.deadline();
            tokio::select! {
                biased;
                _ = async { if let Some(at) = deadline { tokio::time::sleep_until(at).await; } }, if deadline.is_some() => {
                    if !tunnel.expire(Instant::now()).await { break; }
                }
                _ = closed.notified() => {
                    if !tunnel.expire(Instant::now()).await { break; }
                }
                packet = input.next() => match packet {
                    Some(Ok(Ws::Binary(bytes))) => {
                        let Some(frame) = Frame::read(&bytes) else { break; };
                        if !tunnel.handle(frame, unix_now()).await { break; }
                    }
                    Some(Ok(Ws::Ping(_) | Ws::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    };
    tokio::select! {
        _ = send => {}
        _ = read => {}
        _ = lease.revoked.changed() => {}
        _ = stop.changed() => {}
    }
    for session in tunnel.sessions.into_values() {
        session.finish().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn outbound_bytes_stay_charged_until_the_writer_finishes() {
        let (out, mut rx) = Output::new();
        for _ in 0..8 {
            assert!(out.send(vec![0; 65536]));
        }
        let writing = rx.recv().await.unwrap();
        assert!(!out.send(vec![0]));
        drop(writing);
        assert!(out.send(vec![0; 65536]));
        assert!(!out.send(vec![0]));
    }

    #[tokio::test]
    async fn leases_account_for_sockets_and_revocations_are_per_user() {
        let (streams, _rx) = Streams::new();
        let limits = ServerLimits {
            relay_tunnels_max: 2,
            relay_tunnels_per_user: 1,
            ..Default::default()
        };
        let mut a = streams.admit("alice", &limits).unwrap();
        assert!(streams.admit("alice", &limits).is_err());
        let b = streams.admit("bob", &limits).unwrap();
        assert!(streams.admit("chloe", &limits).is_err());
        streams.revoke("alice");
        a.revoked.changed().await.unwrap();
        assert!(!b.revoked.has_changed().unwrap());
        drop(a);
        assert!(streams.admit("chloe", &limits).is_ok());
        drop(b);
        assert!(streams.counts.lock().unwrap().users.is_empty());
    }

    #[tokio::test]
    async fn session_deadlines_and_ticket_renewals_are_independent() {
        let secret = "stream-test";
        let name = opaque(secret, "alice");
        let (first, expires) = Ticket::issue(secret.as_bytes(), &name, 100).unwrap();
        let relay = Arc::new(
            Relay::start(
                &RelaySettings {
                    bind: "127.0.0.1:0".parse().unwrap(),
                    turn: true,
                    public_ip: Some(Ipv4Addr::LOCALHOST.into()),
                    min_port: 51261,
                    max_port: 51264,
                    allow_private: false,
                    denied: vec![],
                    capacity: Capacity {
                        user_allocations: 1,
                        total_allocations: 4,
                        ..Default::default()
                    },
                    limits: Limits::default(),
                },
                secret,
            )
            .await
            .unwrap(),
        );
        let (out, mut rx) = Output::new();
        let mut tunnel = Tunnel::new(
            relay.clone(),
            Ticket::verify(secret.as_bytes(), &first, 100).unwrap(),
            out,
        );
        assert!(tunnel.handle(Frame::Open(1), 101).await);
        assert!(tunnel.handle(Frame::Open(2), 101).await);
        assert!(matches!(
            Frame::read(&rx.recv().await.unwrap().bytes),
            Some(Frame::Refused(2, _))
        ));
        assert!(tunnel.expire(tunnel.deadline().unwrap()).await);
        assert!(matches!(
            Frame::read(&rx.recv().await.unwrap().bytes),
            Some(Frame::Refused(1, _))
        ));
        assert!(tunnel.handle(Frame::Open(3), expires).await);
        assert!(matches!(
            Frame::read(&rx.recv().await.unwrap().bytes),
            Some(Frame::Refused(3, _))
        ));
        let (fresh, _) = Ticket::issue(secret.as_bytes(), &name, expires).unwrap();
        assert!(tunnel.handle(Frame::Renew(&fresh), expires).await);
        assert!(tunnel.handle(Frame::Open(4), expires).await);
        assert!(tunnel.sessions.contains_key(&4));
        let (other, _) = Ticket::issue(secret.as_bytes(), &opaque(secret, "bob"), expires).unwrap();
        assert!(!tunnel.handle(Frame::Renew(&other), expires).await);
        tunnel.end(4).await;
        assert!(!tunnel.expire(tunnel.deadline().unwrap()).await);
        relay.close().await;
    }
}
