//! One device's PeerJS registration and its reliable data links. Signaling carries
//! descriptions and ICE candidates only. Session and bulk bytes go over WebRTC.
mod config;
mod link;
mod register;
#[cfg(test)]
mod tests;

use crate::{rtc, socket::Socket};
use config::Plan;
pub use config::{Config, MediaPlan};
use futures_util::{SinkExt, StreamExt};
use rchat_p2p::{
    host::{Channel, LinkId, LinkInput, Links, Local, Signal},
    proto::{
        bytes::hex,
        keys::KeyPair,
        rng::{Rng, SystemRng},
        signal::{CANDIDATE_MAX, relay_hosts},
    },
};
use rchat_wire::peerjs::{ANSWER, CANDIDATE, EXPIRE, HEARTBEAT, Incoming, LEAVE, OFFER, Relayed};
use serde_json::Value;
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::{MissedTickBehavior, interval, timeout},
};
use tokio_tungstenite::tungstenite::Message;

const FRAME_MAX: usize = 64 * 1024;
const QUEUE: usize = 128;

#[derive(Clone)]
pub struct Peer {
    state: Shared,
    // Dropping the last handle cancels the signaling task and its links.
    _keep: Rc<oneshot::Sender<()>>,
}
type Shared = Rc<RefCell<State>>;
struct State {
    local: String,
    plan: Rc<Plan>,
    listening: bool,
    next: u64,
    links: HashMap<LinkId, Slot>,
    events: Option<mpsc::Sender<LinkInput>>,
    signal: mpsc::Sender<Incoming>,
}

enum Remote {
    Answer(String),
    Candidate(String),
}
struct Slot {
    peer: String,
    connection: String,
    remote: mpsc::Sender<Remote>,
    send: mpsc::Sender<Vec<u8>>,
    _keep: oneshot::Sender<()>,
    open: bool,
    queued: usize,
    buffered: usize,
}

impl Peer {
    /// Run on the identity's LocalSet. A new connection gets fresh link handles
    /// and a new event receiver. The old receiver ends when signaling is lost.
    pub async fn connect(
        config: Config,
        key: &KeyPair,
    ) -> Result<(Self, mpsc::Receiver<LinkInput>), Local> {
        let plan = config.prepare().await?;
        let (id, socket) = register::register(&plan, key).await?;
        Ok(Self::start(plan, id, socket))
    }

    fn start(plan: Plan, id: String, socket: Socket) -> (Self, mpsc::Receiver<LinkInput>) {
        let (events, rx) = mpsc::channel(QUEUE);
        let (signal, out) = mpsc::channel(QUEUE);
        let (keep, stop) = oneshot::channel();
        let state = Rc::new(RefCell::new(State {
            local: id,
            plan: Rc::new(plan),
            listening: false,
            next: 0,
            links: HashMap::new(),
            events: Some(events.clone()),
            signal,
        }));
        let peer = Self {
            state: state.clone(),
            _keep: Rc::new(keep),
        };
        tokio::task::spawn_local(async move {
            tokio::select! {
                _ = stop => (),
                _ = events.closed() => (),
                _ = signaling(&state, socket, out) => (),
            }
            let links = {
                let mut s = state.borrow_mut();
                s.events.take();
                std::mem::take(&mut s.links)
            };
            let opened: Vec<_> = links
                .into_iter()
                .filter_map(|(id, slot)| slot.open.then_some(id))
                .collect();
            for link in opened {
                if events.send(LinkInput::Closed { link }).await.is_err() {
                    break;
                }
            }
        });
        (peer, rx)
    }

    pub fn id(&self) -> String {
        self.state.borrow().local.clone()
    }

    /// Relay names to declare on the encrypted call, never their credentials.
    pub fn call_relays(&self) -> Vec<String> {
        self.state.borrow().plan.declared.clone()
    }

    /// Direct calls use the exact interface, permission list and resolved ICE
    /// helpers of this identity. Never substitute a direct plan if TURN fails.
    pub fn call_media(&self, relays: &[String]) -> Result<MediaPlan, Local> {
        self.state.borrow().plan.call_media(relays)
    }

    /// Hosted attachments use a random per-transfer id, unrelated to any
    /// local P2P identity. This peer never answers incoming offers.
    pub(crate) async fn download(
        config: Config,
        local: String,
        source: &crate::hosted::Source,
        file: &str,
    ) -> Result<(Self, mpsc::Receiver<LinkInput>, LinkId), Local> {
        let plan = config.prepare().await?;
        let hosts = relay_hosts(source.relays.clone()).map_err(Local::new)?;
        if !plan.relay_only && hosts.iter().any(|h| !plan.allowed.contains(h)) {
            return Err(Local::new("unapproved relay for hosted attachment"));
        }
        let socket = register::reserve(&plan, &local, &hex(&SystemRng.bytes::<16>()))
            .await?
            .ok_or_else(|| Local::new("PeerJS download id already in use"))?;
        let metadata = serde_json::json!({"f":file,"t":source.token,"r":plan.declared});
        let (peer, events) = Self::start(plan, local, socket);
        let (tx, rx) = oneshot::channel();
        let id = format!("dc_{}", hex(&SystemRng.bytes::<16>()));
        link::start(
            &peer.state,
            source.peer_id.clone(),
            id,
            Channel::Bulk,
            link::Start::Dial(tx, Some(metadata)),
        )?;
        let link = rx
            .await
            .map_err(|_| Local::new("attachment host unavailable"))??;
        Ok((peer, events, link))
    }
}

async fn signaling(state: &Shared, mut socket: Socket, mut outgoing: mpsc::Receiver<Incoming>) {
    let mut beat = interval(Duration::from_secs(5));
    beat.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let wait = state.borrow().plan.wait;
    loop {
        let frame = tokio::select! {
            _ = beat.tick() => Incoming { kind: HEARTBEAT.into(), dst: None, payload: None },
            sent = outgoing.recv() => match sent { Some(frame) => frame, None => return },
            message = socket.next() => {
                match message {
                    Some(Ok(Message::Text(text))) => {
                        if let Ok(frame) = serde_json::from_str::<Relayed>(&text) {
                            receive(state, frame);
                        }
                    }
                    None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                    _ => (),
                }
                continue;
            }
        };
        let Ok(text) = serde_json::to_string(&frame) else {
            return;
        };
        if text.len() > FRAME_MAX
            || !matches!(
                timeout(wait, socket.send(Message::Text(text.into()))).await,
                Ok(Ok(()))
            )
        {
            return;
        }
    }
}

fn offer(plan: &Plan, payload: &Value) -> Option<(Channel, String)> {
    if payload["serialization"] != "raw"
        || payload["reliable"] != true
        || payload["sdp"]["type"] != "offer"
    {
        return None;
    }
    let channel = match payload["label"].as_str()? {
        "rcp1" => Channel::Session,
        "rcp1b" => Channel::Bulk,
        _ => return None,
    };
    // Native has no prompt. Accept only already approved relay hosts, unless
    // a relay-only plan keeps our interface hidden from the other endpoint.
    let hosts = &payload["metadata"]["relays"];
    if !hosts.is_null() {
        let hosts = relay_hosts(serde_json::from_value(hosts.clone()).ok()?).ok()?;
        if !plan.relay_only && hosts.iter().any(|h| !plan.allowed.contains(h)) {
            return None;
        }
    }
    Some((channel, payload["sdp"]["sdp"].as_str()?.to_owned()))
}

fn receive(state: &Shared, frame: Relayed) {
    let Relayed {
        kind,
        src,
        dst,
        payload,
    } = frame;
    let mut s = state.borrow_mut();
    if dst != s.local || src == dst || src.is_empty() || src.len() > 128 {
        return;
    }
    if matches!(kind.as_str(), LEAVE | EXPIRE) {
        // Losing signaling for a peer does not invalidate an established data channel.
        s.links.retain(|_, slot| slot.open || slot.peer != src);
        return;
    }
    let Some(payload) = payload else { return };
    let Some(id) = payload["connectionId"].as_str() else {
        return;
    };
    if payload["type"] != "data" || id.is_empty() || id.len() > 128 {
        return;
    }
    let existing = s
        .links
        .values()
        .find(|slot| slot.peer == src && slot.connection == id);
    if kind == OFFER {
        if !s.listening || existing.is_some() {
            return;
        }
        let Some((channel, sdp)) = offer(&s.plan, &payload) else {
            return;
        };
        drop(s);
        let _ = link::start(state, src, id.into(), channel, link::Start::Answer(sdp));
    } else if let Some(slot) = existing.filter(|slot| !slot.open) {
        let message = match kind.as_str() {
            ANSWER if payload["sdp"]["type"] == "answer" => payload["sdp"]["sdp"]
                .as_str()
                .map(|s| Remote::Answer(s.into())),
            CANDIDATE => payload["candidate"]["candidate"]
                .as_str()
                .filter(|s| s.len() <= CANDIDATE_MAX && s.starts_with("candidate:"))
                .map(|s| Remote::Candidate(s.into())),
            _ => None,
        };
        if let Some(msg) = message {
            let _ = slot.remote.try_send(msg);
        }
    }
}

impl Signal for Peer {
    fn listen(&self, id: &str) -> impl Future<Output = Result<(), Local>> + 'static {
        let mut s = self.state.borrow_mut();
        std::future::ready(if s.local == id && s.events.is_some() {
            s.listening = true;
            Ok(())
        } else {
            Err(Local::new("PeerJS identity unavailable"))
        })
    }
    fn unlisten(&self, id: &str) {
        let mut s = self.state.borrow_mut();
        if s.local == id {
            s.listening = false;
        }
    }
}

impl Links for Peer {
    fn dial(
        &self,
        from: &str,
        to: &str,
        channel: Channel,
    ) -> impl Future<Output = Result<LinkId, Local>> + 'static {
        let peer = self.clone();
        let (from, to) = (from.to_owned(), to.to_owned());
        async move {
            if from != peer.id() || to == from || to.is_empty() || to.len() > 128 {
                return Err(Local::new("invalid PeerJS dial"));
            }
            let (tx, rx) = oneshot::channel();
            let id = format!("dc_{}", hex(&SystemRng.bytes::<16>()));
            link::start(&peer.state, to, id, channel, link::Start::Dial(tx, None))?;
            rx.await.map_err(|_| Local::new("peer-unavailable"))?
        }
    }
    fn send(&self, link: LinkId, bytes: Vec<u8>) -> Result<(), Local> {
        let mut s = self.state.borrow_mut();
        let capacity = s.plan.limits.whole("session.frameBacklogBytes") as usize;
        let slot = s
            .links
            .get_mut(&link)
            .filter(|slot| slot.open)
            .ok_or_else(|| Local::new("PeerJS link closed"))?;
        let n = bytes.len();
        if n == 0 || n > rtc::MAX_FRAME || slot.queued + n > capacity {
            return Err(Local::new("invalid or excessive PeerJS data"));
        }
        slot.send
            .try_send(bytes)
            .map_err(|_| Local::new("PeerJS queue unavailable"))?;
        slot.queued += n;
        Ok(())
    }
    fn buffered(&self, link: LinkId) -> usize {
        self.state
            .borrow()
            .links
            .get(&link)
            .map_or(0, |slot| slot.queued + slot.buffered)
    }
    fn close(&self, link: LinkId) {
        self.state.borrow_mut().links.remove(&link);
    }
}
