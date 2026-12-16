//! What one session with a remote device computes: its handshake, the keys of each epoch, data
//! frames in and out, the chunks of a message, the rate a peer may send at, and rekeys. The
//! caller runs the session's order of events (receiving, waiting, handlers, closing) and asks
//! this core for every step.

use serde_json::Value;

use crate::frames::{
    self, Cipher, DATA, FrameError, H1, H2, H3, Reassembler, chunk, data_payload, decode_frame,
    encode_frame, parse_data,
};
use crate::handshake::{Established, HandshakeError, Initiator, Me, Purpose, Remote, Responder};
use crate::rng::Rng;

/// What a bulk pipe's keys are derived with, from a session's bulk key of the same epoch.
pub const PIPE_INFO: &str = "rchat-p2p bulk pipe1";

/// The key of one direction of a bulk pipe: from the session's bulk key and the pipe's salt
/// (both sides' nonces).
pub fn pipe_key(key: &[u8], salt: &[u8]) -> [u8; 32] {
    let k = rchat_crypto::kdf::hkdf(
        rchat_crypto::hash::Hash::Sha256,
        key,
        salt,
        PIPE_INFO.as_bytes(),
        32,
    )
    .expect("32 bytes");
    k.try_into().expect("32 bytes")
}

/// Which end of the pipe this side is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Initiator,
    Responder,
}

struct Rx {
    epoch: u8,
    cipher: Cipher,
}

/// What a handshake frame did.
pub enum Step {
    /// Send these bytes, nothing else yet.
    Send(Vec<u8>),
    /// The handshake is done: send these bytes (the third message) when any, then admit the
    /// remote and [`SessionCore::install`].
    Done(Option<Vec<u8>>, Box<Established>),
    /// The handshake failed: close the session.
    Fail,
}

/// What a rekey message did.
pub enum Rekey {
    /// Send this rekey message (`rk2` or `rk3` with its handshake bytes).
    Send(&'static str, Vec<u8>),
    /// The rekey is done: send this message when any (under the keys still in force), then
    /// [`SessionCore::switch_keys`].
    Done(Option<(&'static str, Vec<u8>)>),
    /// A rekey this side did not ask for or may not take: a strike.
    Unentitled,
    /// The rekey failed or named another device: close the session for strikes.
    Fail,
}

/// The rate limits a session runs under.
#[derive(Clone, Copy, Debug)]
pub struct Rate {
    pub frames_per_sec: f64,
    pub frame_burst: f64,
}

pub struct SessionCore {
    role: Role,
    me: Me,
    /// The remote peer id, as the signaling server reported it.
    peer: String,
    offer: u8,
    initiator: Option<Initiator>,
    responder: Option<Responder>,
    pending: Option<Established>,
    pub remote: Option<Remote>,
    pub version: Option<u8>,
    pub answered: bool,
    tx: Option<Rx>,
    rx: Option<Rx>,
    next_rx: Option<Rx>,
    keyed_at: i64,
    reasm: Reassembler,
    rate: Rate,
    tokens: f64,
    filled_at: i64,
    rekey_init: Option<Initiator>,
    rekey_resp: Option<Responder>,
    rekeyed: Option<Established>,
    /// Counts the rekeys started, so a deadline knows whether its rekey is still the one on.
    pub rekey_gen: u32,
    /// Bulk keys by epoch, oldest first: the current epoch's and the one before.
    bulk: Vec<(u8, [u8; 32], [u8; 32])>,
}

impl SessionCore {
    pub fn new(role: Role, me: Me, peer: &str, offer: u8, rate: Rate, now: i64) -> SessionCore {
        SessionCore {
            role,
            me,
            peer: peer.to_string(),
            offer,
            initiator: None,
            responder: None,
            pending: None,
            remote: None,
            version: None,
            answered: false,
            tx: None,
            rx: None,
            next_rx: None,
            keyed_at: 0,
            reasm: Reassembler::default(),
            rate,
            tokens: rate.frame_burst,
            filled_at: now,
            rekey_init: None,
            rekey_resp: None,
            rekeyed: None,
            rekey_gen: 0,
            bulk: Vec::new(),
        }
    }

    /// Starts the handshake: the initiator's first frame; nothing for a responder.
    pub fn start(&mut self, rng: &impl Rng) -> Option<Vec<u8>> {
        match self.role {
            Role::Initiator => {
                let mut init =
                    Initiator::new(self.me.clone(), &self.peer, Purpose::Peer, self.offer, rng);
                let h1 = encode_frame(H1, &init.h1());
                self.initiator = Some(init);
                Some(h1)
            }
            Role::Responder => {
                let versions = [1, 2];
                self.responder = Some(Responder::new(
                    self.me.clone(),
                    &self.peer,
                    Purpose::Peer,
                    &versions,
                    rng,
                ));
                None
            }
        }
    }

    /// A handshake frame of `kind`.
    pub fn handshake(&mut self, kind: u8, payload: &[u8], rng: &impl Rng) -> Step {
        let done = |r: Result<(Established, Vec<u8>), HandshakeError>| match r {
            Ok((est, h3)) => Step::Done(Some(encode_frame(H3, &h3)), Box::new(est)),
            Err(_) => Step::Fail,
        };
        let step = match (&mut self.initiator, &mut self.responder, kind) {
            (Some(init), _, H2) => {
                self.answered = true;
                done(init.h2(payload))
            }
            (Some(_), _, _) => Step::Fail,
            (None, Some(resp), H1) => match resp.h1(payload, rng) {
                Ok(h2) => return Step::Send(encode_frame(H2, &h2)),
                Err(_) => Step::Fail,
            },
            (None, Some(resp), H3) => match resp.h3(payload) {
                Ok(est) => Step::Done(None, Box::new(est)),
                Err(_) => Step::Fail,
            },
            _ => Step::Fail,
        };
        self.initiator = None;
        self.responder = None;
        if let Step::Done(_, est) = &step {
            self.pending = Some((**est).clone());
        }
        step
    }

    /// Puts the keys of the finished handshake in force, as epoch 0.
    pub fn install(&mut self, now: i64) {
        let Some(est) = self.pending.take() else {
            return;
        };
        self.tx = Some(Rx {
            epoch: 0,
            cipher: Cipher::new(est.keys.send),
        });
        self.rx = Some(Rx {
            epoch: 0,
            cipher: Cipher::new(est.keys.recv),
        });
        self.keep_bulk(&est, 0);
        self.keyed_at = now;
        self.remote = Some(est.remote);
        self.version = Some(est.version);
    }

    /// Keeps the bulk keys of `epoch`, and of the epoch before it: the oldest go first (epochs
    /// wrap at 256, so their order is the order they came in), their bytes zeroed.
    fn keep_bulk(&mut self, est: &Established, epoch: u8) {
        let keys = (epoch, est.keys.bulk_send, est.keys.bulk_recv);
        match self.bulk.iter_mut().find(|k| k.0 == epoch) {
            Some(slot) => *slot = keys,
            None => self.bulk.push(keys),
        }
        while self.bulk.len() > 2 {
            let Some(at) = self.bulk.iter().position(|k| k.0 != epoch) else {
                break;
            };
            let (_, mut send, mut recv) = self.bulk.remove(at);
            send.fill(0);
            recv.fill(0);
        }
    }

    /// The bulk keys of a key epoch.
    pub fn bulk_keys(&self, epoch: u8) -> Option<([u8; 32], [u8; 32])> {
        self.bulk
            .iter()
            .find(|k| k.0 == epoch)
            .map(|(_, send, recv)| (*send, *recv))
    }

    /// The epoch frames go out under; none before the keys.
    pub fn epoch(&self) -> Option<u8> {
        self.tx.as_ref().map(|t| t.epoch)
    }

    pub fn has_keys(&self) -> bool {
        self.tx.is_some()
    }

    /// The type and payload of a frame.
    pub fn frame<'a>(&self, data: &'a [u8]) -> Result<(u8, &'a [u8]), FrameError> {
        decode_frame(data)
    }

    /// The plaintext of a data frame's payload, under the epoch it names: the current one, or
    /// the next one a rekey installed (which then becomes the current one).
    pub fn open(&mut self, payload: &[u8]) -> Result<Vec<u8>, FrameError> {
        let (epoch, counter, ct) = parse_data(payload)?;
        let current = self
            .rx
            .as_ref()
            .map(|r| r.epoch)
            .ok_or(FrameError::NoKeys)?;
        if epoch == current {
            return self.rx.as_mut().expect("keys").cipher.open(counter, ct);
        }
        match self.next_rx.take() {
            Some(next) if next.epoch == epoch => {
                self.rx = Some(next);
                self.rx.as_mut().expect("keys").cipher.open(counter, ct)
            }
            other => {
                self.next_rx = other;
                Err(FrameError::UnknownEpoch)
            }
        }
    }

    /// The message a chunk completes, as its JSON value and bytes. A chunk that breaks the
    /// order or a message that is not one starts the next message afresh.
    pub fn assemble(&mut self, pt: &[u8]) -> Result<Option<(Value, Vec<u8>)>, FrameError> {
        let whole = match self.reasm.push(pt) {
            Ok(Some(whole)) => whole,
            Ok(None) => return Ok(None),
            Err(e) => {
                self.reasm = Reassembler::default();
                return Err(e);
            }
        };
        match frames::decode_message(&whole) {
            Ok(msg) => Ok(Some((msg, whole))),
            Err(e) => {
                self.reasm = Reassembler::default();
                Err(e)
            }
        }
    }

    /// The data frames of a message (its JSON bytes) under the current keys.
    pub fn seal(&mut self, msg: &[u8]) -> Result<Vec<Vec<u8>>, FrameError> {
        let parts = chunk(msg)?;
        let tx = self.tx.as_mut().ok_or(FrameError::NoKeys)?;
        parts
            .iter()
            .map(|p| {
                let (counter, ct) = tx.cipher.seal(p)?;
                Ok(encode_frame(DATA, &data_payload(tx.epoch, counter, &ct)))
            })
            .collect()
    }

    /// The data payload of one chunk plaintext as it is, under the current keys.
    pub fn seal_chunk(&mut self, pt: &[u8]) -> Result<Vec<u8>, FrameError> {
        let tx = self.tx.as_mut().ok_or(FrameError::NoKeys)?;
        let (counter, ct) = tx.cipher.seal(pt)?;
        Ok(data_payload(tx.epoch, counter, &ct))
    }

    /// Takes one token of the rate limit at `now`: zero when taken, else how long to wait for
    /// the bucket to refill one.
    pub fn throttle(&mut self, now: i64) -> f64 {
        let Rate {
            frames_per_sec: rate,
            frame_burst: burst,
        } = self.rate;
        self.tokens = burst.min(self.tokens + ((now - self.filled_at) as f64 * rate) / 1000.0);
        self.filled_at = now;
        if self.tokens < 1.0 {
            return (((1.0 - self.tokens) * 1000.0) / rate).ceil();
        }
        self.tokens -= 1.0;
        0.0
    }

    /// Whether the keys are old enough, or have carried enough, to be replaced.
    pub fn needs_rekey(&self, now: i64, rekey_ms: i64, rekey_bytes: u64) -> bool {
        let bytes = |r: &Option<Rx>| r.as_ref().map_or(0, |r| r.cipher.bytes);
        let busy = self.rekey_init.is_some() || self.rekey_resp.is_some();
        !busy
            && (now - self.keyed_at >= rekey_ms || bytes(&self.tx) + bytes(&self.rx) >= rekey_bytes)
    }

    pub fn rekeying(&self) -> bool {
        self.rekey_init.is_some() || self.rekey_resp.is_some()
    }

    /// Starts a rekey as the initiator: the first handshake message, sent as `rk1`.
    pub fn rekey(&mut self, rng: &impl Rng) -> Option<Vec<u8>> {
        if self.role != Role::Initiator || self.rekeying() {
            return None;
        }
        let mut init = Initiator::new(
            self.me.clone(),
            &self.peer,
            Purpose::Rekey,
            self.version.unwrap_or(2),
            rng,
        );
        let h1 = init.h1();
        self.rekey_init = Some(init);
        self.rekey_gen += 1;
        Some(h1)
    }

    /// A rekey message `t` with its handshake bytes `h`.
    pub fn on_rekey(&mut self, t: &str, h: &[u8], rng: &impl Rng) -> Rekey {
        let same = |me: &SessionCore, r: &Remote| {
            me.remote
                .as_ref()
                .is_some_and(|x| x.dk == r.dk && x.hk == r.hk)
        };
        match t {
            "rk1" if self.role == Role::Responder && !self.rekeying() => {
                let versions = [self.version.unwrap_or(2)];
                let mut resp =
                    Responder::new(self.me.clone(), &self.peer, Purpose::Rekey, &versions, rng);
                let out = resp.h1(h, rng);
                self.rekey_resp = Some(resp);
                self.rekey_gen += 1;
                match out {
                    Ok(h2) => Rekey::Send("rk2", h2),
                    Err(_) => Rekey::Fail,
                }
            }
            "rk2" if self.rekey_init.is_some() => {
                let r = self.rekey_init.as_mut().expect("a rekey").h2(h);
                match r {
                    Ok((est, h3)) if same(self, &est.remote) => {
                        self.rekeyed = Some(est);
                        Rekey::Done(Some(("rk3", h3)))
                    }
                    _ => Rekey::Fail,
                }
            }
            "rk3" if self.rekey_resp.is_some() => {
                let r = self.rekey_resp.as_mut().expect("a rekey").h3(h);
                match r {
                    Ok(est) if same(self, &est.remote) => {
                        self.rekeyed = Some(est);
                        Rekey::Done(None)
                    }
                    _ => Rekey::Fail,
                }
            }
            _ => Rekey::Unentitled,
        }
    }

    /// Puts the keys of the finished rekey in force: frames go out under the next epoch, and
    /// frames of the next epoch open (the old one still opens until the first of them).
    pub fn switch_keys(&mut self, now: i64) {
        let Some(est) = self.rekeyed.take() else {
            return;
        };
        let epoch = self.tx.as_ref().map_or(0, |t| t.epoch).wrapping_add(1);
        self.tx = Some(Rx {
            epoch,
            cipher: Cipher::new(est.keys.send),
        });
        self.next_rx = Some(Rx {
            epoch,
            cipher: Cipher::new(est.keys.recv),
        });
        self.keep_bulk(&est, epoch);
        self.keyed_at = now;
        self.rekey_init = None;
        self.rekey_resp = None;
    }

    /// Drops every key: the session is over.
    pub fn end(&mut self) {
        self.tx = None;
        self.rx = None;
        self.next_rx = None;
        for (_, send, recv) in &mut self.bulk {
            send.fill(0);
            recv.fill(0);
        }
        self.bulk.clear();
        self.rekey_init = None;
        self.rekey_resp = None;
        self.rekeyed = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handshake::Keys;
    use crate::keys::KeyPair;
    use serde_json::json;

    fn core() -> SessionCore {
        let me = Me {
            dk: KeyPair::from_seed([7; 32]),
            cert: json!({}),
            peer: "rcp-me".into(),
            hybrid: None,
        };
        let rate = Rate {
            frames_per_sec: 50.0,
            frame_burst: 100.0,
        };
        SessionCore::new(Role::Initiator, me, "rcp-them", 2, rate, 0)
    }

    fn est(n: u8) -> Established {
        Established {
            remote: Remote {
                cert: json!({}),
                ik: String::new(),
                dk: String::new(),
                hk: None,
            },
            keys: Keys {
                send: [n; 32],
                recv: [n; 32],
                bulk_send: [n; 32],
                bulk_recv: [n.wrapping_add(1); 32],
            },
            version: 2,
        }
    }

    #[test]
    fn bulk_keys_of_the_two_newest_epochs_stay_across_the_wrap() {
        let mut c = core();
        for epoch in [254u8, 255, 0, 1] {
            c.keep_bulk(&est(epoch), epoch);
        }
        assert_eq!(c.bulk_keys(1), Some(([1; 32], [2; 32])));
        assert_eq!(c.bulk_keys(0), Some(([0; 32], [1; 32])));
        assert_eq!(c.bulk_keys(255), None);
        assert_eq!(c.bulk_keys(254), None);
        c.keep_bulk(&est(9), 1);
        assert_eq!(c.bulk_keys(1), Some(([9; 32], [10; 32])));
        assert_eq!(c.bulk_keys(0), Some(([0; 32], [1; 32])));
    }
}
