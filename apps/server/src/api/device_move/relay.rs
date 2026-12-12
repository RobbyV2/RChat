//! The move relay: rendezvous slots and the sockets of the two devices of one move. The new
//! device makes a slot and holds its seat; the old device claims the slot by its code (or by the
//! slot id from a scanned code) and gets the other seat. Once both seats are taken the relay
//! passes binary frames between them as they are; it reads none of them. A seat can be taken
//! again with its token after a dropped connection, until the move's time is up.
//!
//! Slots live in this process, like PeerJS peers.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message as Frame, WebSocket};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng as _;
use serde_json::json;
use subtle::ConstantTimeEq as _;
use tokio::sync::mpsc;
use tokio::time::Instant;

use crate::limits::bucket::{Keyed, Policy, Single};

pub(crate) const FRAME_MAX: usize = 64 * 1024;
const OUT: usize = 256;
const BURST: u32 = 1000;
const PER_SEC: u32 = 200;
const IDLE: Duration = Duration::from_secs(120);
const PING_EVERY: Duration = Duration::from_secs(30);
const SEND_TIMEOUT: Duration = Duration::from_secs(10);
const NETWORKS: usize = 100_000;
const MIB: u64 = 1024 * 1024;
/// Close code when the site's limit for a move is reached.
pub(crate) const CLOSE_LIMIT: u16 = 4008;
/// Close code when the move's time is up, the site turned moves off, or the seat was taken again.
pub(crate) const CLOSE_ENDED: u16 = 4004;

const CROCKFORD: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Which device holds a seat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    New = 0,
    Old = 1,
}

impl Role {
    fn other(self) -> Role {
        match self {
            Role::New => Role::Old,
            Role::Old => Role::New,
        }
    }
}

/// The site's limits for moves, read per request.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Caps {
    pub pair_secs: i64,
    pub session_secs: i64,
    pub asks_per_hour: u32,
    pub slots_total: usize,
    pub relays_per_network: usize,
    pub relays_total: usize,
    pub account_bytes: u64,
    pub anon_bytes: u64,
    pub account_bytes_per_day: u64,
}

impl Caps {
    pub(crate) fn of(limits: &crate::limits::Limits) -> Caps {
        let n = |v: i64| u64::try_from(v).unwrap_or(0);
        Caps {
            pair_secs: limits.device_move_pair_seconds,
            session_secs: limits.device_move_session_minutes * 60,
            asks_per_hour: u32::try_from(limits.device_move_slots_per_network_per_hour)
                .unwrap_or(u32::MAX),
            slots_total: usize::try_from(limits.device_move_slots_total).unwrap_or(0),
            relays_per_network: usize::try_from(limits.device_move_relays_per_network).unwrap_or(0),
            relays_total: usize::try_from(limits.device_move_relays_total).unwrap_or(0),
            account_bytes: n(limits.device_move_relay_mib) * MIB,
            anon_bytes: n(limits.device_move_relay_anon_mib) * MIB,
            account_bytes_per_day: n(limits.device_move_account_mib_per_day) * MIB,
        }
    }
}

/// A slot the new device made: the id it connects with, the code it shows, and its seat.
#[derive(Debug)]
pub(crate) struct Made {
    pub slot: String,
    pub code: String,
    pub seat: String,
    pub expires_at: i64,
}

/// A slot the old device claimed: its id, its seat, and when the move must end.
#[derive(Debug)]
pub(crate) struct Claimed {
    pub slot: String,
    pub seat: String,
    pub expires_at: i64,
    /// Bytes the relay passes for this move.
    pub cap: u64,
}

/// Why a step was refused.
#[derive(Debug, PartialEq)]
pub(crate) enum Refused {
    /// Unknown, claimed, expired or wrong: the uniform 404.
    Absent,
    /// Too many codes made or entered from this network: wait this long.
    Rate(Duration),
    /// Too many codes waiting in all.
    SlotsFull,
    /// Too many moves at once from this network or in all.
    RelaysFull,
}

/// Who claimed a slot.
#[derive(Debug, Clone)]
pub(crate) enum Claimant {
    /// An account of this site.
    Account(String),
    /// Nobody signed in here.
    Anonymous,
}

struct Side {
    conn: u64,
    out: mpsc::Sender<Out>,
}

enum Out {
    Bytes(Bytes),
    Text(String),
    Close(u16, &'static str),
}

struct Claim {
    net: IpAddr,
    who: Claimant,
    cap: u64,
}

struct Slot {
    code: [u8; 32],
    expires: i64,
    seats: [[u8; 32]; 2],
    claim: Option<Claim>,
    sides: [Option<Side>; 2],
    relayed: u64,
}

#[derive(Default)]
struct Inner {
    slots: HashMap<String, Slot>,
    codes: HashMap<[u8; 32], String>,
    relays: HashMap<IpAddr, usize>,
    spent: HashMap<String, (i64, u64)>,
    conns: u64,
}

pub struct Runtime {
    inner: Mutex<Inner>,
    asks: Keyed<IpAddr>,
}

impl Default for Runtime {
    fn default() -> Runtime {
        Runtime {
            inner: Mutex::default(),
            asks: Keyed::new(
                Policy::Window {
                    limit: 1,
                    window: Duration::from_secs(3600),
                },
                NETWORKS,
            ),
        }
    }
}

fn token() -> (String, [u8; 32]) {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let text = URL_SAFE_NO_PAD.encode(bytes);
    let key = rchat_crypto::hash::sha256(text.as_bytes());
    (text, key)
}

fn code() -> String {
    let mut bytes = [0u8; 5];
    rand::rng().fill_bytes(&mut bytes);
    let n = bytes.iter().fold(0u64, |n, b| (n << 8) | u64::from(*b));
    (0..8)
        .rev()
        .map(|i| char::from(CROCKFORD[((n >> (5 * i)) & 31) as usize]))
        .collect()
}

/// A typed code as the slot keeps it: upper case, no separators, O read as 0 and I or L as 1.
pub(crate) fn normalize_code(text: &str) -> Option<String> {
    let code: String = text
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            'O' => '0',
            'I' | 'L' => '1',
            c => c,
        })
        .collect();
    (code.len() == 8 && code.bytes().all(|b| CROCKFORD.contains(&b))).then_some(code)
}

fn code_key(code: &str) -> [u8; 32] {
    let mut text = b"rchat move code1".to_vec();
    text.extend_from_slice(code.as_bytes());
    rchat_crypto::hash::sha256(&text)
}

fn day(now: i64) -> i64 {
    now.div_euclid(86_400)
}

impl Inner {
    /// Ends the slot: closes its sockets with `reason` and gives back its places.
    fn end(&mut self, id: &str, code: u16, reason: &'static str) {
        let Some(slot) = self.slots.remove(id) else {
            return;
        };
        self.codes.remove(&slot.code);
        if let Some(claim) = &slot.claim {
            match self.relays.get_mut(&claim.net) {
                Some(n) if *n > 1 => *n -= 1,
                Some(_) | None => {
                    self.relays.remove(&claim.net);
                }
            }
        }
        for side in slot.sides.into_iter().flatten() {
            let _ = side.out.try_send(Out::Close(code, reason));
        }
    }

    fn prune(&mut self, now: i64) {
        let over: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, s)| s.expires <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in over {
            self.end(&id, CLOSE_ENDED, "expired");
        }
        let today = day(now);
        self.spent.retain(|_, (d, _)| *d == today);
    }

    fn waiting(&self) -> usize {
        self.slots.values().filter(|s| s.claim.is_none()).count()
    }
}

/// A seat taken by a socket. Dropping it frees the seat and tells the other side.
pub(crate) struct Seat {
    runtime: Arc<Runtime>,
    slot: String,
    role: Role,
    conn: u64,
    frames: mpsc::Receiver<Out>,
}

impl Drop for Seat {
    fn drop(&mut self) {
        let mut inner = self.runtime.inner();
        let Some(slot) = inner.slots.get_mut(&self.slot) else {
            return;
        };
        let at = self.role as usize;
        if slot.sides[at].as_ref().is_some_and(|s| s.conn == self.conn) {
            slot.sides[at] = None;
            if let Some(other) = &slot.sides[self.role.other() as usize] {
                let _ = other
                    .out
                    .try_send(Out::Text(json!({"type": "left"}).to_string()));
            }
        }
    }
}

/// What passing a frame came to.
#[derive(Debug, PartialEq)]
enum Passed {
    Sent,
    /// The other side is not connected: the frame is dropped.
    Alone,
    /// The other side reads too slowly.
    Slow,
    /// The move's byte limit, or the account's for today, is reached.
    Limit,
    /// The move's time is up.
    Expired,
    Gone,
}

impl Seat {
    fn pass(&self, bytes: Bytes, caps: &Caps, now: i64) -> Passed {
        let mut guard = self.runtime.inner();
        let inner = &mut *guard;
        let Some(slot) = inner.slots.get_mut(&self.slot) else {
            return Passed::Gone;
        };
        if slot.expires <= now {
            return Passed::Expired;
        }
        let size = bytes.len() as u64;
        let Some(claim) = &slot.claim else {
            return Passed::Alone;
        };
        if slot.relayed.saturating_add(size) > claim.cap {
            return Passed::Limit;
        }
        let account = match &claim.who {
            Claimant::Account(name) => {
                let spent = inner.spent.entry(name.clone()).or_insert((day(now), 0));
                if spent.0 != day(now) {
                    *spent = (day(now), 0);
                }
                if spent.1.saturating_add(size) > caps.account_bytes_per_day {
                    return Passed::Limit;
                }
                Some(spent)
            }
            Claimant::Anonymous => None,
        };
        let Some(other) = &slot.sides[self.role.other() as usize] else {
            return Passed::Alone;
        };
        match other.out.try_send(Out::Bytes(bytes)) {
            Ok(()) => {
                slot.relayed += size;
                if let Some(spent) = account {
                    spent.1 += size;
                }
                Passed::Sent
            }
            Err(mpsc::error::TrySendError::Full(_)) => Passed::Slow,
            Err(mpsc::error::TrySendError::Closed(_)) => Passed::Alone,
        }
    }

    fn end(&self, code: u16, reason: &'static str) {
        self.runtime.inner().end(&self.slot, code, reason);
    }

    /// Where the seat's move stands at `now`.
    fn standing(&self, now: i64) -> Standing {
        let inner = self.runtime.inner();
        match inner.slots.get(&self.slot) {
            Some(slot) if slot.expires > now => match slot.sides[self.role.other() as usize] {
                Some(_) => Standing::Met,
                None => Standing::Alone,
            },
            Some(_) | None => Standing::Over,
        }
    }
}

/// Where a seat's move stands.
#[derive(Debug, PartialEq)]
enum Standing {
    /// The other device is connected.
    Met,
    /// The other device has not joined or is away: silence is expected.
    Alone,
    /// The code or the move's time is up.
    Over,
}

impl Runtime {
    fn inner(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self, addr: IpAddr, caps: &Caps) -> Result<(), Refused> {
        let net = crate::api::budget::group(addr);
        self.asks
            .under(Policy::Window {
                limit: caps.asks_per_hour,
                window: Duration::from_secs(3600),
            })
            .try_take(&net, 1.0, Instant::now())
            .map(|_| ())
            .map_err(Refused::Rate)
    }

    /// Makes a slot for a new device at `addr`.
    pub(crate) fn make(&self, addr: IpAddr, caps: &Caps, now: i64) -> Result<Made, Refused> {
        self.ask(addr, caps)?;
        let mut inner = self.inner();
        inner.prune(now);
        if inner.waiting() >= caps.slots_total {
            return Err(Refused::SlotsFull);
        }
        let (slot, _) = token();
        let (seat, new_key) = token();
        let (_, old_key) = token();
        let code = loop {
            let code = code();
            if !inner.codes.contains_key(&code_key(&code)) {
                break code;
            }
        };
        let expires = now + caps.pair_secs;
        inner.codes.insert(code_key(&code), slot.clone());
        inner.slots.insert(
            slot.clone(),
            Slot {
                code: code_key(&code),
                expires,
                seats: [new_key, old_key],
                claim: None,
                sides: [None, None],
                relayed: 0,
            },
        );
        Ok(Made {
            slot,
            code,
            seat,
            expires_at: expires,
        })
    }

    /// Claims a waiting slot for the old device, by its typed code or the slot id it scanned.
    pub(crate) fn claim(
        &self,
        by: Lookup<'_>,
        who: Claimant,
        addr: IpAddr,
        caps: &Caps,
        now: i64,
    ) -> Result<Claimed, Refused> {
        self.ask(addr, caps)?;
        let mut guard = self.inner();
        let inner = &mut *guard;
        inner.prune(now);
        let id = match by {
            Lookup::Code(code) => normalize_code(code)
                .and_then(|c| inner.codes.get(&code_key(&c)))
                .cloned(),
            Lookup::Slot(slot) => Some(slot.to_string()),
        }
        .ok_or(Refused::Absent)?;
        let net = crate::api::budget::group(addr);
        let held = inner.relays.get(&net).copied().unwrap_or(0);
        let open: usize = inner.relays.values().sum();
        let Some(slot) = inner.slots.get_mut(&id).filter(|s| s.claim.is_none()) else {
            return Err(Refused::Absent);
        };
        if held >= caps.relays_per_network || open >= caps.relays_total {
            return Err(Refused::RelaysFull);
        }
        let cap = match who {
            Claimant::Account(_) => caps.account_bytes,
            Claimant::Anonymous => caps.anon_bytes,
        };
        let (seat, key) = token();
        slot.seats[Role::Old as usize] = key;
        slot.claim = Some(Claim { net, who, cap });
        slot.expires = now + caps.session_secs;
        let expires_at = slot.expires;
        let code = slot.code;
        inner.codes.remove(&code);
        *inner.relays.entry(net).or_default() += 1;
        Ok(Claimed {
            slot: id,
            seat,
            expires_at,
            cap,
        })
    }

    /// Takes a seat with its token. A seat already held is taken over: the older socket closes.
    pub(crate) fn sit(self: &Arc<Self>, slot: &str, seat: &str, now: i64) -> Result<Seat, Refused> {
        let key = rchat_crypto::hash::sha256(seat.as_bytes());
        let mut guard = self.inner();
        let inner = &mut *guard;
        inner.prune(now);
        inner.conns += 1;
        let conn = inner.conns;
        let Some(s) = inner.slots.get_mut(slot) else {
            return Err(Refused::Absent);
        };
        let role = [Role::New, Role::Old]
            .into_iter()
            .find(|r| bool::from(s.seats[*r as usize].ct_eq(&key)))
            .ok_or(Refused::Absent)?;
        if role == Role::Old && s.claim.is_none() {
            return Err(Refused::Absent);
        }
        let (out, frames) = mpsc::channel(OUT);
        if let Some(old) = s.sides[role as usize].replace(Side { conn, out }) {
            let _ = old.out.try_send(Out::Close(CLOSE_ENDED, "replaced"));
        }
        if let [Some(a), Some(b)] = &s.sides {
            let joined = json!({"type": "joined", "slot": slot}).to_string();
            let _ = a.out.try_send(Out::Text(joined.clone()));
            let _ = b.out.try_send(Out::Text(joined));
        }
        Ok(Seat {
            runtime: self.clone(),
            slot: slot.to_string(),
            role,
            conn,
            frames,
        })
    }

    /// Ends every move: the site turned them off.
    pub(crate) fn end_all(&self) {
        let mut inner = self.inner();
        let ids: Vec<String> = inner.slots.keys().cloned().collect();
        for id in ids {
            inner.end(&id, CLOSE_ENDED, "off");
        }
    }

    #[cfg(test)]
    pub(crate) fn open(&self) -> (usize, usize) {
        let inner = self.inner();
        (inner.waiting(), inner.relays.values().sum())
    }
}

/// How the old device names the slot it claims.
pub(crate) enum Lookup<'a> {
    Code(&'a str),
    Slot(&'a str),
}

async fn sent(socket: &mut WebSocket, frame: Frame) -> bool {
    matches!(
        tokio::time::timeout(SEND_TIMEOUT, socket.send(frame)).await,
        Ok(Ok(()))
    )
}

/// Serves one seat until its socket closes, the move ends, the seat is taken over, the sender
/// passes its pace, the other side reads too slowly, or nothing crossed for too long.
pub(crate) async fn serve(
    mut socket: WebSocket,
    mut seat: Seat,
    caps: Caps,
    clock: crate::clock::Clock,
) {
    let mut pace = Single::new(
        Policy::Tokens {
            burst: f64::from(BURST),
            per_sec: f64::from(PER_SEC),
        },
        Instant::now(),
    );
    let mut until = Instant::now() + IDLE;
    let mut pings = tokio::time::interval(PING_EVERY);
    let mut close = None;
    loop {
        tokio::select! {
            out = seat.frames.recv() => match out {
                Some(Out::Bytes(bytes)) => {
                    if !sent(&mut socket, Frame::Binary(bytes)).await {
                        break;
                    }
                    until = Instant::now() + IDLE;
                }
                Some(Out::Text(text)) => {
                    if !sent(&mut socket, Frame::Text(text.into())).await {
                        break;
                    }
                    until = Instant::now() + IDLE;
                }
                Some(Out::Close(code, reason)) => {
                    close = Some((code, reason));
                    break;
                }
                None => break,
            },
            got = socket.recv() => match got {
                Some(Ok(Frame::Binary(bytes))) => {
                    if !pace.take(1.0, Instant::now()) {
                        break;
                    }
                    match seat.pass(bytes, &caps, clock.unix()) {
                        Passed::Sent | Passed::Alone => until = Instant::now() + IDLE,
                        Passed::Limit => {
                            seat.end(CLOSE_LIMIT, "limit");
                            close = Some((CLOSE_LIMIT, "limit"));
                            break;
                        }
                        Passed::Expired => {
                            seat.end(CLOSE_ENDED, "expired");
                            close = Some((CLOSE_ENDED, "expired"));
                            break;
                        }
                        Passed::Slow | Passed::Gone => break,
                    }
                }
                Some(Ok(Frame::Text(_) | Frame::Ping(_) | Frame::Pong(_))) => {}
                Some(Ok(Frame::Close(_)) | Err(_)) | None => break,
            },
            _ = pings.tick() => {
                match seat.standing(clock.unix()) {
                    Standing::Over => {
                        seat.end(CLOSE_ENDED, "expired");
                        close = Some((CLOSE_ENDED, "expired"));
                        break;
                    }
                    Standing::Alone => until = Instant::now() + IDLE,
                    Standing::Met => {}
                }
                if !sent(&mut socket, Frame::Ping(Bytes::new())).await {
                    break;
                }
            }
            () = tokio::time::sleep_until(until) => break,
        }
    }
    drop(seat);
    let frame = close.map(|(code, reason)| CloseFrame {
        code,
        reason: json!({"type": "closed", "reason": reason})
            .to_string()
            .into(),
    });
    let _ = tokio::time::timeout(SEND_TIMEOUT, socket.send(Frame::Close(frame))).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    fn caps() -> Caps {
        Caps {
            pair_secs: 600,
            session_secs: 7200,
            asks_per_hour: 20,
            slots_total: 3,
            relays_per_network: 2,
            relays_total: 3,
            account_bytes: 1000,
            anon_bytes: 100,
            account_bytes_per_day: 1500,
        }
    }

    fn ip(n: u8) -> IpAddr {
        IpAddr::V4(Ipv4Addr::new(10, 0, 0, n))
    }

    const T: i64 = 1_700_000_000;

    #[test]
    fn a_code_reads_loosely_and_finds_its_slot_once() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        assert_eq!(made.code.len(), 8);
        assert_eq!(made.expires_at, T + 600);
        let typed = format!("{}-{}", made.code[..4].to_lowercase(), &made.code[4..]);
        let claimed = r
            .claim(Lookup::Code(&typed), Claimant::Anonymous, ip(2), &caps(), T)
            .expect("claimed");
        assert_eq!(claimed.slot, made.slot);
        assert_eq!(claimed.cap, 100);
        assert_eq!(claimed.expires_at, T + 7200);
        assert_eq!(
            r.claim(
                Lookup::Code(&made.code),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T
            )
            .err(),
            Some(Refused::Absent),
            "a claimed code is gone"
        );
        assert_eq!(
            r.claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(3),
                &caps(),
                T
            )
            .err(),
            Some(Refused::Absent),
            "and so is its slot"
        );
        assert_eq!(
            normalize_code("o1il 2xrd"),
            Some("0111 2XRD".replace(' ', ""))
        );
        assert_eq!(normalize_code("ABCD-EFG"), None);
        assert_eq!(normalize_code("ABCD-EFGU"), None);
    }

    #[test]
    fn a_slot_expires_unclaimed_and_a_claim_lasts_the_session() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        assert_eq!(
            r.claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T + 600
            )
            .err(),
            Some(Refused::Absent)
        );
        let made = r.make(ip(1), &caps(), T).expect("made");
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Account("ana".into()),
                ip(2),
                &caps(),
                T + 599,
            )
            .expect("claimed");
        assert_eq!(claimed.cap, 1000);
        assert!(r.sit(&made.slot, &made.seat, T + 7000).is_ok());
        assert_eq!(
            r.sit(&made.slot, &made.seat, T + 599 + 7200).err(),
            Some(Refused::Absent)
        );
        assert_eq!(r.open(), (0, 0));
    }

    #[test]
    fn codes_and_moves_are_capped_per_network_and_in_all() {
        let r = Arc::new(Runtime::default());
        let few = Caps {
            asks_per_hour: 2,
            ..caps()
        };
        r.make(ip(1), &few, T).expect("first");
        r.make(ip(1), &few, T).expect("second");
        assert!(matches!(
            r.make(ip(1), &few, T),
            Err(Refused::Rate(wait)) if wait > Duration::ZERO
        ));
        r.make(ip(2), &caps(), T).expect("another network");
        assert_eq!(
            r.make(ip(3), &caps(), T).err(),
            Some(Refused::SlotsFull),
            "three wait already"
        );
        let r = Arc::new(Runtime::default());
        let slots: Vec<Made> = (0..4)
            .map(|n| {
                r.make(
                    ip(10 + n),
                    &Caps {
                        slots_total: 9,
                        ..caps()
                    },
                    T,
                )
                .expect("made")
            })
            .collect();
        let claim = |m: &Made, from: u8| {
            r.claim(
                Lookup::Slot(&m.slot),
                Claimant::Anonymous,
                ip(from),
                &caps(),
                T,
            )
        };
        claim(&slots[0], 2).expect("one");
        claim(&slots[1], 2).expect("two");
        assert_eq!(claim(&slots[2], 2).err(), Some(Refused::RelaysFull));
        claim(&slots[2], 3).expect("three");
        assert_eq!(claim(&slots[3], 4).err(), Some(Refused::RelaysFull));
        assert_eq!(r.open(), (1, 3));
    }

    #[test]
    fn a_seat_needs_its_own_token_and_the_old_seat_a_claim() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        assert!(r.sit(&made.slot, "nope", T).is_err());
        assert!(r.sit("nope", &made.seat, T).is_err());
        let new = r.sit(&made.slot, &made.seat, T).expect("new seat");
        assert_eq!(new.role, Role::New);
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T,
            )
            .expect("claimed");
        let old = r.sit(&made.slot, &claimed.seat, T).expect("old seat");
        assert_eq!(old.role, Role::Old);
    }

    #[tokio::test]
    async fn frames_pass_only_between_both_seats_and_stop_at_the_cap() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        let mut new = r.sit(&made.slot, &made.seat, T).expect("new");
        assert_eq!(
            new.pass(Bytes::from_static(b"early"), &caps(), T),
            Passed::Alone,
            "nothing passes before the old device claims"
        );
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T,
            )
            .expect("claimed");
        let mut old = r.sit(&made.slot, &claimed.seat, T).expect("old");
        let joined = |s: &mut Seat| match s.frames.try_recv() {
            Ok(Out::Text(t)) => t,
            _ => panic!("a text frame"),
        };
        assert!(joined(&mut new).contains("joined"));
        assert!(joined(&mut old).contains(&made.slot));
        assert_eq!(
            new.pass(Bytes::from(vec![7u8; 60]), &caps(), T),
            Passed::Sent
        );
        match old.frames.try_recv() {
            Ok(Out::Bytes(b)) => assert_eq!(b.as_ref(), &[7u8; 60][..]),
            _ => panic!("the frame as it was sent"),
        }
        assert_eq!(
            old.pass(Bytes::from(vec![1u8; 41]), &caps(), T),
            Passed::Limit,
            "100 bytes for a move without an account"
        );
        drop(old);
        match new.frames.try_recv() {
            Ok(Out::Text(t)) => assert!(t.contains("left")),
            _ => panic!("the other side left"),
        }
    }

    #[test]
    fn a_seat_knows_whether_it_waits_alone_and_when_its_time_is_up() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        let new = r.sit(&made.slot, &made.seat, T).expect("new");
        assert_eq!(new.standing(T + 599), Standing::Alone);
        assert_eq!(new.standing(T + 600), Standing::Over, "the code expired");
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T,
            )
            .expect("claimed");
        assert_eq!(
            new.standing(T + 1),
            Standing::Alone,
            "claimed, not connected yet"
        );
        let old = r.sit(&made.slot, &claimed.seat, T).expect("old");
        assert_eq!(new.standing(T + 1), Standing::Met);
        assert_eq!(old.standing(T + 7199), Standing::Met);
        assert_eq!(
            old.standing(T + 7200),
            Standing::Over,
            "the move's time is up"
        );
        drop(old);
        assert_eq!(new.standing(T + 1), Standing::Alone);
    }

    #[tokio::test]
    async fn nothing_passes_once_the_move_is_over() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T,
            )
            .expect("claimed");
        let new = r.sit(&made.slot, &made.seat, T).expect("new");
        let _old = r.sit(&made.slot, &claimed.seat, T).expect("old");
        assert_eq!(
            new.pass(Bytes::from_static(b"x"), &caps(), T + 7199),
            Passed::Sent
        );
        assert_eq!(
            new.pass(Bytes::from_static(b"x"), &caps(), T + 7200),
            Passed::Expired
        );
    }

    #[tokio::test]
    async fn an_account_has_a_daily_budget_across_moves() {
        let r = Arc::new(Runtime::default());
        let mut moved = 0;
        for n in 0..2 {
            let made = r.make(ip(1), &caps(), T).expect("made");
            let claimed = r
                .claim(
                    Lookup::Slot(&made.slot),
                    Claimant::Account("ana".into()),
                    ip(2 + n),
                    &caps(),
                    T,
                )
                .expect("claimed");
            let new = r.sit(&made.slot, &made.seat, T).expect("new");
            let _old = r.sit(&made.slot, &claimed.seat, T).expect("old");
            while new.pass(Bytes::from(vec![0u8; 100]), &caps(), T) == Passed::Sent {
                moved += 100;
                if moved % 1000 == 0 {
                    break;
                }
            }
        }
        assert_eq!(moved, 1500, "1000 in the first move, 500 left for the day");
    }

    #[test]
    fn a_new_socket_takes_its_seat_over_and_the_old_one_is_told() {
        let r = Arc::new(Runtime::default());
        let made = r.make(ip(1), &caps(), T).expect("made");
        let mut first = r.sit(&made.slot, &made.seat, T).expect("first");
        let _second = r.sit(&made.slot, &made.seat, T).expect("second");
        assert!(matches!(
            first.frames.try_recv(),
            Ok(Out::Close(CLOSE_ENDED, "replaced"))
        ));
        drop(first);
        let claimed = r
            .claim(
                Lookup::Slot(&made.slot),
                Claimant::Anonymous,
                ip(2),
                &caps(),
                T,
            )
            .expect("claimed");
        let _old = r.sit(&made.slot, &claimed.seat, T).expect("old");
        r.end_all();
        assert_eq!(r.open(), (0, 0));
    }
}
