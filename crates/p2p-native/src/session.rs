//! Drive the common session core on the identity runtime. Each link is processed
//! in order. The node admits a particular authenticated device before it sends
//! a hello, then decides whether the checked hello permits a continuing session.
use rchat_p2p::{
    host::{LinkId, Links, Local},
    node::hello,
    proto::{
        application::Format,
        bytes::{b64u, from_b64u},
        frames::{self, FrameError},
        handshake::{Me, Remote},
        limits,
        rng::SystemRng,
        session::{Rate, Rekey, Role, SessionCore, Step},
    },
};
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::{Instant, sleep};

#[cfg(test)]
mod tests;

pub enum Incoming {
    /// The checked fields include only verified certificates, revocations and
    /// profile data. Fields carried by newer extensions are in the original.
    Hello {
        checked: Value,
        original: Value,
    },
    Message(Value),
    Closed,
}

#[derive(PartialEq)]
enum Phase {
    Handshake,
    Waiting,
    Admitting,
    Ready,
    Closed,
}

pub struct Session<T: Links> {
    core: SessionCore,
    links: T,
    link: LinkId,
    peer: String,
    phase: Phase,
    offered_protobuf: bool,
    format: Format,
    limits: limits::Local,
    start: Instant,
    deadline: Instant,
    ping: Instant,
    rekey: Option<Instant>,
    strikes: u64,
}

fn failure(error: FrameError) -> Local {
    Local::new(error.text())
}

impl<T: Links> Session<T> {
    pub fn start(
        links: T,
        link: LinkId,
        role: Role,
        me: Me,
        peer: &str,
        version: u8,
        limits: limits::Local,
    ) -> Result<Self, Local> {
        let start = Instant::now();
        let rate = Rate {
            frames_per_sec: limits.get("session.framesPerSec"),
            frame_burst: limits.get("session.frameBurst"),
        };
        let mut session = Self {
            core: SessionCore::new(role, me, peer, version, rate, 0),
            links,
            link,
            peer: peer.into(),
            phase: Phase::Handshake,
            offered_protobuf: false,
            format: Format::Legacy,
            deadline: start + Duration::from_millis(limits.whole("session.handshakeMs")),
            start,
            ping: start,
            rekey: None,
            strikes: 0,
            limits,
        };
        if let Some(frame) = session.core.start(&SystemRng) {
            session.links.send(link, frame)?;
        }
        Ok(session)
    }

    /// Bind an incoming attachment link to a fully admitted session on this
    /// connection. PeerJS identifies the opposite endpoint on both links.
    pub fn holder(&self, link: LinkId, peer: &str) -> Result<crate::Holder<T>, Local>
    where
        T: Clone,
    {
        if self.phase != Phase::Ready || self.peer != peer || link == self.link {
            return Err(Local::new("no matching P2P session"));
        }
        Ok(crate::Holder::new(
            self.links.clone(),
            self.link,
            link,
            self.limits.clone(),
            self.format,
        ))
    }

    pub(crate) fn ready(&self, link: LinkId) -> bool {
        self.phase == Phase::Ready && self.link == link
    }

    pub fn remote(&self) -> Option<&Remote> {
        self.core.remote.as_ref()
    }

    pub fn epoch(&self) -> Option<u8> {
        self.core.epoch()
    }

    pub fn format(&self) -> Format {
        self.format
    }

    pub fn bulk_keys(&self, epoch: u8) -> Option<([u8; 32], [u8; 32])> {
        if self.phase != Phase::Ready {
            return None;
        }
        self.core.bulk_keys(epoch)
    }

    fn now(&self) -> i64 {
        self.start.elapsed().as_millis() as i64
    }

    fn after(&self, name: &str) -> Instant {
        Instant::now() + Duration::from_millis(self.limits.whole(name))
    }

    /// The caller drives tick() by this instant, including during negotiation.
    pub fn wake(&self) -> Option<Instant> {
        match self.phase {
            Phase::Closed => None,
            Phase::Ready => Some(
                self.deadline
                    .min(self.ping)
                    .min(self.rekey.unwrap_or(self.deadline)),
            ),
            _ => Some(self.deadline),
        }
    }

    pub fn tick(&mut self) -> Result<(), Local> {
        let now = Instant::now();
        if self.phase == Phase::Closed {
            return Ok(());
        }
        if now >= self.deadline || self.rekey.is_some_and(|t| now >= t) {
            self.close();
            return Err(Local::new("P2P session timed out"));
        }
        if self.phase == Phase::Ready && now >= self.ping {
            self.send(&json!({"t":"ping"}))?;
            self.ping = self.after("session.pingMs");
            if self.core.needs_rekey(
                self.now(),
                self.limits.whole("session.rekeyMs") as i64,
                self.limits.whole("session.rekeyBytes"),
            ) {
                self.rekey()?;
            }
        }
        Ok(())
    }

    pub fn rekey(&mut self) -> Result<(), Local> {
        if self.phase == Phase::Ready
            && let Some(h) = self.core.rekey(&SystemRng)
        {
            self.rekey = Some(self.after("session.handshakeMs"));
            self.send(&json!({"t":"rk1","h":b64u(&h)}))?;
        }
        Ok(())
    }

    pub fn send(&mut self, msg: &Value) -> Result<(), Local> {
        if self.phase != Phase::Ready {
            return Err(Local::new("P2P session not ready"));
        }
        self.send_inner(msg)
    }

    fn send_inner(&mut self, msg: &Value) -> Result<(), Local> {
        let bytes = self.format.encode(msg).map_err(failure)?;
        for frame in self.core.seal(&bytes).map_err(failure)? {
            // The counter already advanced. A lost frame makes further sends unsafe.
            if let Err(e) = self.links.send(self.link, frame) {
                self.close();
                return Err(e);
            }
        }
        Ok(())
    }

    pub fn accept_hello(&mut self) -> Result<(), Local> {
        if self.phase != Phase::Admitting {
            return Err(Local::new("no P2P hello awaiting admission"));
        }
        self.phase = Phase::Ready;
        self.ping = self.after("session.pingMs");
        self.deadline = self.after("session.deadMs");
        Ok(())
    }

    pub fn strike(&mut self) -> Result<(), Local> {
        self.strikes += 1;
        if self.strikes >= self.limits.whole("session.strikes") {
            self.close();
            return Err(Local::new("P2P session strike limit"));
        }
        Ok(())
    }

    /// Call in wire order on one task per link. Admission returns the local hello
    /// only for a device which passes the node's identity, version and trust checks.
    pub async fn receive(
        &mut self,
        frame: &[u8],
        admit: impl FnOnce(&Remote, u8) -> Option<Value>,
    ) -> Result<Option<Incoming>, Local> {
        let result = self.read(frame, admit).await;
        if result.is_err() {
            self.close();
        }
        result
    }

    async fn read(
        &mut self,
        frame: &[u8],
        admit: impl FnOnce(&Remote, u8) -> Option<Value>,
    ) -> Result<Option<Incoming>, Local> {
        self.tick()?;
        if self.phase == Phase::Closed {
            return Ok(Some(Incoming::Closed));
        }
        let decoded = self.core.frame(frame);
        if self.phase == Phase::Handshake {
            let (kind, body) = decoded.map_err(failure)?;
            match self.core.handshake(kind, body, &SystemRng) {
                Step::Send(data) => self.links.send(self.link, data)?,
                Step::Fail => return Err(Local::new("P2P handshake failed")),
                Step::Done(last, established) => {
                    let mut msg = admit(&established.remote, established.version)
                        .filter(|m| m["t"] == "hello")
                        .ok_or_else(|| Local::new("P2P peer refused"))?;
                    self.offered_protobuf = Format::advertise(&mut msg);
                    if let Some(data) = last {
                        self.links.send(self.link, data)?;
                    }
                    self.core.install(self.now());
                    self.phase = Phase::Waiting;
                    self.deadline = self.after("session.handshakeMs");
                    self.send_inner(&msg)?;
                }
            }
            return Ok(None);
        }
        loop {
            let delay = self.core.throttle(self.now());
            if delay <= 0.0 {
                break;
            }
            sleep(Duration::from_millis(delay as u64)).await;
            self.tick()?;
        }
        let body = match decoded {
            Ok((kind, _)) if !frames::known_frame(kind) => return Ok(None),
            Ok((frames::DATA, body)) => body,
            _ => {
                self.strike()?;
                return Ok(None);
            }
        };
        let pt = self.core.open(body).map_err(failure)?;
        if self.phase == Phase::Ready {
            self.deadline = self.after("session.deadMs");
        }
        let msg = match self.core.assemble_bytes(&pt).and_then(|bytes| match bytes {
            Some(bytes) => self.format.decode(&bytes),
            None => Ok(None),
        }) {
            Ok(Some(msg)) => msg,
            Ok(None) => return Ok(None),
            Err(_) => {
                self.strike()?;
                return Ok(None);
            }
        };
        match msg["t"].as_str().unwrap_or("") {
            "bye" => {
                self.close();
                return Ok(Some(Incoming::Closed));
            }
            "hello" if self.phase == Phase::Waiting => {
                let remote = self
                    .remote()
                    .ok_or_else(|| Local::new("P2P peer missing"))?;
                let checked = hello::read(
                    &msg,
                    &remote.ik,
                    &remote.dk,
                    remote.cert.clone(),
                    self.limits.whole("node.helloCerts") as usize,
                )
                .filter(|_| msg.get("moved").is_none())
                .ok_or_else(|| Local::new("P2P hello refused"))?;
                if self.offered_protobuf && Format::advertises(&msg) {
                    self.format = Format::Protobuf;
                }
                self.phase = Phase::Admitting;
                return Ok(Some(Incoming::Hello {
                    checked,
                    original: msg,
                }));
            }
            "hello" => self.strike()?,
            _ if self.phase != Phase::Ready => return Err(Local::new("P2P data before hello")),
            "ping" => self.send(&json!({"t":"pong"}))?,
            "pong" => (),
            kind @ ("rk1" | "rk2" | "rk3") => self.on_rekey(kind, &msg["h"])?,
            _ => return Ok(Some(Incoming::Message(msg))),
        }
        Ok(None)
    }

    fn on_rekey(&mut self, kind: &str, h: &Value) -> Result<(), Local> {
        let Some(data) = h.as_str().and_then(from_b64u) else {
            return self.strike();
        };
        match self.core.on_rekey(kind, &data, &SystemRng) {
            Rekey::Fail => return Err(Local::new("P2P rekey failed")),
            Rekey::Unentitled => return self.strike(),
            Rekey::Send(t, h) => {
                self.rekey = Some(self.after("session.handshakeMs"));
                self.send(&json!({"t":t,"h":b64u(&h)}))?;
            }
            Rekey::Done(last) => {
                if let Some((t, h)) = last {
                    self.send(&json!({"t":t,"h":b64u(&h)}))?;
                }
                self.core.switch_keys(self.now());
                self.rekey = None;
            }
        }
        Ok(())
    }

    pub fn close(&mut self) {
        if self.phase != Phase::Closed {
            self.phase = Phase::Closed;
            self.core.end();
            self.links.close(self.link);
        }
    }
}

impl<T: Links> Drop for Session<T> {
    fn drop(&mut self) {
        self.close();
    }
}
