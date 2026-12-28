//! The bridge end of the instance's relay. One private WebSocket carries negotiated
//! controls and opaque binary frames prefixed with a big-endian 32-bit pipe number.
use crate::socket::{self, Socket};
use futures_util::{SinkExt, StreamExt};
use rchat_p2p::{
    host::{Channel, LinkId, LinkInput, Links, Local, Signal},
    proto::{bridge as wire, limits},
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};
use tokio::{
    sync::{Notify, mpsc, oneshot},
    time::timeout,
};
use tokio_tungstenite::tungstenite::Message;
use url::Url;

#[cfg(feature = "widget-bridge")]
mod config;
#[cfg(feature = "widget-bridge")]
mod legacy;
#[cfg(feature = "widget-bridge")]
mod member;
#[cfg(feature = "widget-bridge")]
mod replica;
#[cfg(feature = "widget-bridge")]
mod service;
#[cfg(feature = "widget-bridge")]
pub use {config::Config, service::run};
#[cfg(test)]
mod tests;

const LINK_MAX: usize = wire::LINK_MAX;
const FRAME_MAX: usize = 64 * 1024;
const QUEUE_BYTES: usize = 8 * 1024 * 1024;
const QUEUE: usize = 256;

#[derive(Debug, PartialEq)]
pub enum Event {
    Link(LinkInput),
    Control(Value),
}

/// One connection. A reconnect creates a new transport so an old handle cannot send
/// to the new connection's pipes. The event stream ends on disconnection.
#[derive(Clone)]
pub struct BridgeLink(Arc<Mutex<State>>);

struct Dial {
    peer: String,
    channel: Channel,
    reply: oneshot::Sender<Result<LinkId, Local>>,
}

struct Out {
    wire: Message,
    link: Option<LinkId>,
}

struct State {
    peer: String,
    protobuf: bool,
    online: bool,
    serving: bool,
    listening: bool,
    out: mpsc::Sender<Out>,
    stop: Arc<Notify>,
    queued: usize,
    low: usize,
    wait: Duration,
    next: u64,
    dials: HashMap<u64, Dial>,
    answered: HashMap<u64, LinkId>,
    buffered: HashMap<LinkId, usize>,
}

impl State {
    fn send(&mut self, wire: Message, link: Option<LinkId>) -> Result<(), Local> {
        let size = wire.len();
        if !self.online || size > LINK_MAX || self.queued + size > QUEUE_BYTES {
            return Err(Local::new("bridge unavailable"));
        }
        self.out
            .try_send(Out { wire, link })
            .map_err(|_| Local::new("bridge queue full"))?;
        self.queued += size;
        Ok(())
    }

    fn say(&mut self, value: Value) -> Result<(), Local> {
        if self.protobuf
            && let Some(bytes) = wire::encode_client(&value)
        {
            return self.send(Message::Binary(bytes.into()), None);
        }
        self.send(Message::Text(value.to_string().into()), None)
    }

    fn shut(&mut self, link: LinkId) {
        self.buffered.remove(&link);
        if self.say(json!({"op":"close","pipe":link.0})).is_err() {
            // A close that cannot be queued must not strand a pipe at the instance.
            self.stop.notify_one();
        }
    }

    fn down(&mut self, online: bool) -> Vec<Event> {
        self.online = online;
        self.serving = false;
        self.dials.clear();
        self.answered.clear();
        let mut events = Vec::new();
        for link in self.buffered.keys().copied().collect::<Vec<_>>() {
            if online {
                self.shut(link);
            }
            events.push(Event::Link(LinkInput::Closed { link }));
        }
        self.buffered.clear();
        events
    }

    fn sent(&mut self, size: usize, id: Option<LinkId>) -> Option<Event> {
        self.queued -= size;
        let link = id?;
        let count = self.buffered.get_mut(&link)?;
        let before = *count;
        *count = count.saturating_sub(size - 4);
        (before > self.low && *count <= self.low)
            .then_some(Event::Link(LinkInput::Drained { link }))
    }

    fn opened(&mut self, link: LinkId, value: &Value) -> Option<Event> {
        if self.buffered.contains_key(&link) {
            return None;
        }
        let src = value["src"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 128)?;
        let channel = match value.get("kind") {
            Some(kind) if kind == "bulk" => Channel::Bulk,
            None => Channel::Session,
            _ => return None,
        };
        if !self.serving {
            self.shut(link);
            return None;
        }
        if let Some(answer) = value.get("answer") {
            let n = answer.as_u64()?;
            if self
                .dials
                .get(&n)
                .is_some_and(|d| d.peer == src && d.channel == channel)
            {
                let dial = self.dials.remove(&n).expect("matching dial");
                if dial.reply.send(Ok(link)).is_ok() {
                    self.answered.insert(n, link);
                    self.buffered.insert(link, 0);
                    return None;
                }
            }
            self.shut(link);
            return None;
        }
        if !self.listening {
            self.shut(link);
            return None;
        }
        self.buffered.insert(link, 0);
        Some(Event::Link(LinkInput::Opened {
            link,
            peer: src.to_owned(),
            channel,
        }))
    }

    fn control(&mut self, value: Value, events: &mut Vec<Event>) -> Option<Event> {
        let pipe = || {
            value["pipe"]
                .as_u64()
                .filter(|&n| u32::try_from(n).is_ok())
                .filter(|&n| !self.protobuf || n != u64::from(wire::CONTROL_PIPE))
                .map(LinkId)
        };
        match value["op"].as_str()? {
            "config" => {
                value["servers_max"].as_u64()?;
                if value["on"].as_bool()? {
                    self.serving = true;
                } else {
                    events.extend(self.down(true));
                }
                Some(Event::Control(value))
            }
            "open" => self.opened(pipe()?, &value),
            "close" => {
                let link = pipe()?;
                self.buffered.remove(&link)?;
                Some(Event::Link(LinkInput::Closed { link }))
            }
            "dialed" => {
                if value["ok"] == false {
                    let dial = self.dials.remove(&value["n"].as_u64()?)?;
                    let _ = dial.reply.send(Err(Local::new("peer-unavailable")));
                }
                None
            }
            "join" | "leave" | "ask" | "framed" | "vleave" | "vhush" | "vrtc" => {
                Some(Event::Control(value))
            }
            _ => None,
        }
    }

    fn incoming(&mut self, wire: Message) -> Vec<Event> {
        let mut events = Vec::new();
        let event = match wire {
            Message::Text(text) => serde_json::from_str(&text)
                .ok()
                .and_then(|v| self.control(v, &mut events)),
            Message::Binary(data) if self.protobuf && data.starts_with(&wire::PREFIX) => {
                wire::decode_server(&data).and_then(|v| self.control(v, &mut events))
            }
            Message::Binary(data) if (4..=FRAME_MAX + 4).contains(&data.len()) => {
                let link = LinkId(u32::from_be_bytes(data[..4].try_into().unwrap()).into());
                self.buffered.contains_key(&link).then(|| {
                    Event::Link(LinkInput::Data {
                        link,
                        frames: vec![data[4..].to_vec()],
                    })
                })
            }
            _ => None,
        };
        events.extend(event);
        events
    }
}

impl BridgeLink {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().expect("bridge state")
    }

    pub async fn connect(
        instance: &Url,
        secret: &str,
        ik: &str,
        peer: &str,
        limits: &limits::Local,
    ) -> Result<(Self, mpsc::Receiver<Event>), Local> {
        let url = socket::endpoint(instance, "/api/v1/internal/bridge/link")?;
        let wait = Duration::from_millis(limits.whole("transport.dialMs"));
        let (socket, protobuf) = socket::upgrade(url, Some(secret), LINK_MAX, wait).await?;
        let (out, writes) = mpsc::channel(QUEUE);
        let (events, input) = mpsc::channel(QUEUE);
        let link = Self(Arc::new(Mutex::new(State {
            peer: peer.into(),
            protobuf,
            online: true,
            serving: false,
            listening: false,
            out,
            stop: Arc::new(Notify::new()),
            queued: 0,
            low: limits.whole("transport.lowMark") as usize,
            wait,
            next: 1,
            dials: HashMap::new(),
            answered: HashMap::new(),
            buffered: HashMap::new(),
        })));
        link.say(json!({"op":"hello","ik":ik,"peer":peer}))?;
        tokio::spawn(link.clone().drive(socket, writes, events));
        Ok((link, input))
    }

    pub fn say(&self, value: Value) -> Result<(), Local> {
        self.state().say(value)
    }

    pub fn disconnect(&self) {
        self.state().stop.notify_one();
    }

    async fn drive(
        self,
        mut ws: Socket,
        mut out: mpsc::Receiver<Out>,
        events: mpsc::Sender<Event>,
    ) {
        let stop = self.state().stop.clone();
        'read: loop {
            let batch = tokio::select! {
                _ = stop.notified() => break,
                _ = events.closed() => break,
                message = ws.next() => match message {
                    None | Some(Err(_) | Ok(Message::Close(_))) => break,
                    Some(Ok(wire)) => self.state().incoming(wire),
                },
                message = out.recv() => {
                    let Some(Out { wire, link }) = message else { break };
                    let size = wire.len();
                    if !matches!(timeout(Duration::from_secs(10), ws.send(wire)).await, Ok(Ok(()))) { break; }
                    self.state().sent(size,link).into_iter().collect()
                }
            };
            for event in batch {
                if events.try_send(event).is_err() {
                    break 'read;
                }
            }
        }
        let closed = self.state().down(false);
        drop(ws);
        for event in closed {
            if events.send(event).await.is_err() {
                break;
            }
        }
    }
}

struct Pending(BridgeLink, u64);

impl Drop for Pending {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.dials.remove(&self.1);
        if let Some(id) = state.answered.remove(&self.1)
            && state.buffered.contains_key(&id)
        {
            state.shut(id);
        }
    }
}

impl Signal for BridgeLink {
    fn listen(&self, id: &str) -> impl Future<Output = Result<(), Local>> + 'static {
        let mut state = self.state();
        std::future::ready(if id != state.peer || !state.online {
            Err(Local::new("bridge identity unavailable"))
        } else {
            state.listening = true;
            Ok(())
        })
    }

    fn unlisten(&self, id: &str) {
        let mut state = self.state();
        if state.peer == id {
            state.listening = false;
        }
    }
}

impl Links for BridgeLink {
    fn dial(
        &self,
        from: &str,
        to: &str,
        channel: Channel,
    ) -> impl Future<Output = Result<LinkId, Local>> + 'static {
        let link = self.clone();
        let (from, to) = (from.to_owned(), to.to_owned());
        async move {
            let (reply, rx) = oneshot::channel();
            let (wait, n) = {
                let mut state = link.state();
                if from != state.peer
                    || !state.serving
                    || to.is_empty()
                    || to.len() > 128
                    || state.dials.len() >= QUEUE
                {
                    return Err(Local::new("bridge unavailable"));
                }
                let n = state.next;
                state.next += 1;
                let mut dial = json!({"op":"dial","n":n,"to":to});
                if channel == Channel::Bulk {
                    dial["kind"] = json!("bulk");
                }
                state.say(dial)?;
                state.dials.insert(
                    n,
                    Dial {
                        peer: to,
                        channel,
                        reply,
                    },
                );
                (state.wait, n)
            };
            let _pending = Pending(link.clone(), n);
            let id = timeout(wait, rx)
                .await
                .map_err(|_| Local::new("timeout"))?
                .map_err(|_| Local::new("bridge disconnected"))??;
            let mut state = link.state();
            if state.answered.remove(&n) != Some(id) || !state.buffered.contains_key(&id) {
                return Err(Local::new("bridge pipe closed"));
            }
            Ok(id)
        }
    }

    fn send(&self, link: LinkId, bytes: Vec<u8>) -> Result<(), Local> {
        let mut state = self.state();
        if bytes.len() > FRAME_MAX || !state.buffered.contains_key(&link) {
            return Err(Local::new("invalid bridge frame"));
        }
        let mut frame = Vec::with_capacity(4 + bytes.len());
        frame.extend((link.0 as u32).to_be_bytes());
        frame.extend_from_slice(&bytes);
        state.send(Message::Binary(frame.into()), Some(link))?;
        *state.buffered.get_mut(&link).expect("open pipe") += bytes.len();
        Ok(())
    }

    fn buffered(&self, link: LinkId) -> usize {
        self.state()
            .buffered
            .get(&link)
            .copied()
            .unwrap_or_default()
    }

    fn close(&self, link: LinkId) {
        let mut state = self.state();
        if state.buffered.contains_key(&link) {
            state.shut(link);
        }
    }
}
