//! Each negotiation and data pump is independent. Slow ICE or a full data
//! channel must not prevent signaling, heartbeats or progress on other links.
use super::{Plan, QUEUE, Remote, Shared, Slot};
use crate::rtc::{self, DataPipe, PipeEvent};
use rchat_p2p::host::{Channel, LinkId, LinkInput, Local};
use rchat_wire::peerjs::{ANSWER, Incoming, OFFER};
use serde_json::json;
use std::{rc::Rc, time::Duration};
use tokio::{
    sync::{mpsc, oneshot},
    time::{sleep, timeout},
};

pub(super) enum Start {
    Dial(
        oneshot::Sender<Result<LinkId, Local>>,
        Option<serde_json::Value>,
    ),
    Answer(String),
}

struct Job {
    state: Shared,
    plan: Rc<Plan>,
    link: LinkId,
    peer: String,
    connection: String,
    channel: Channel,
    remote: mpsc::Receiver<Remote>,
    output: mpsc::Receiver<Vec<u8>>,
    events: mpsc::Sender<LinkInput>,
}

pub(super) fn start(
    state: &Shared,
    peer: String,
    connection: String,
    channel: Channel,
    action: Start,
) -> Result<(), Local> {
    let mut s = state.borrow_mut();
    let events = s
        .events
        .clone()
        .ok_or_else(|| Local::new("PeerJS offline"))?;
    let limits = &s.plan.limits;
    let negotiating = s.links.values().filter(|slot| !slot.open).count();
    if negotiating >= limits.whole("node.handshakes") as usize
        || s.links.len()
            >= 2 * (limits.whole("node.sessions") + limits.whole("node.memberSessionsMax")) as usize
    {
        return Err(Local::new("too many PeerJS connections"));
    }
    s.next += 1;
    let link = LinkId(s.next);
    let (remote, rx) = mpsc::channel(32);
    let (send, output) = mpsc::channel(QUEUE);
    let (keep, stop) = oneshot::channel();
    s.links.insert(
        link,
        Slot {
            peer: peer.clone(),
            connection: connection.clone(),
            remote,
            send,
            _keep: keep,
            open: false,
            queued: 0,
            buffered: 0,
        },
    );
    let mut job = Job {
        state: state.clone(),
        plan: s.plan.clone(),
        link,
        peer,
        connection,
        channel,
        remote: rx,
        output,
        events,
    };
    tokio::task::spawn_local(async move {
        tokio::select! {
            biased;
            _ = stop => return,
            _ = job.run(action) => (),
        }
        let slot = job.state.borrow_mut().links.remove(&link);
        if slot.is_some_and(|slot| slot.open) {
            let _ = job.events.send(LinkInput::Closed { link }).await;
        }
    });
    Ok(())
}

impl Job {
    async fn open(
        &mut self,
        offer: Option<&str>,
        hosted: Option<serde_json::Value>,
    ) -> Result<DataPipe, Local> {
        let mut pipe = self.plan.pipe(self.channel).await?;
        let (kind, payload) = match offer {
            Some(sdp) => {
                let answer = pipe.answer(sdp)?;
                pipe.resolve_hosts(sdp).await?;
                (
                    ANSWER,
                    json!({"type":"data","connectionId":self.connection,"sdp":{"type":"answer","sdp":answer}}),
                )
            }
            None => (
                OFFER,
                json!({"type":"data","connectionId":self.connection,
                "serialization":if hosted.is_some() {"binary"}else{"raw"},"reliable":true,"label":rtc::label(self.channel),
                "metadata":hosted.unwrap_or_else(||json!({"relays":self.plan.declared})),
                "sdp":{"type":"offer","sdp":pipe.offer()?}}),
            ),
        };
        self.state
            .borrow()
            .signal
            .try_send(Incoming {
                kind: kind.into(),
                dst: Some(self.peer.clone()),
                payload: Some(payload),
            })
            .map_err(|_| Local::new("PeerJS signaling unavailable"))?;
        let mut answered = offer.is_some();
        let mut candidates = 0;
        loop {
            tokio::select! {
                event = pipe.recv() => match event? {
                    PipeEvent::Opened if answered => return Ok(pipe),
                    _ => return Err(Local::new("WebRTC closed during negotiation")),
                },
                message = self.remote.recv() => match message {
                    Some(Remote::Answer(sdp)) if !answered => {
                        pipe.accept(&sdp)?;
                        pipe.resolve_hosts(&sdp).await?;
                        answered = true;
                    }
                    Some(Remote::Candidate(line)) if candidates < 32 => {
                        candidates += 1;
                        if line.contains(".local ") {
                            pipe.resolve_hosts(&line).await?;
                        } else {
                            // PeerJS can also send candidates for an unsupported
                            // transport or address family alongside usable ones.
                            let _ = pipe.candidate(&line);
                        }
                    }
                    None => return Err(Local::new("PeerJS link closed")),
                    _ => (),
                }
            }
        }
    }

    fn mark_open(&self) -> Result<(), Local> {
        let mut s = self.state.borrow_mut();
        let slot = s
            .links
            .get_mut(&self.link)
            .ok_or_else(|| Local::new("PeerJS link closed"))?;
        slot.open = true;
        Ok(())
    }

    async fn run(&mut self, action: Start) -> Result<(), Local> {
        let wait = self.plan.wait;
        let link = self.link;
        let mut pipe = match action {
            Start::Dial(mut reply, hosted) => {
                let result = tokio::select! {
                    _ = reply.closed() => return Ok(()),
                    res = timeout(wait, self.open(None, hosted)) => res
                        .map_err(|_| Local::new("PeerJS dial timed out")).and_then(|r| r)
                };
                match result {
                    Ok(pipe) => {
                        if reply.send(Ok(link)).is_err() {
                            return Ok(());
                        }
                        self.mark_open()?;
                        pipe
                    }
                    Err(e) => {
                        let _ = reply.send(Err(e));
                        return Ok(());
                    }
                }
            }
            Start::Answer(sdp) => {
                let pipe = timeout(wait, self.open(Some(&sdp), None))
                    .await
                    .map_err(|_| Local::new("PeerJS answer timed out"))??;
                if !self.state.borrow().listening {
                    return Ok(());
                }
                let permit = self
                    .events
                    .reserve()
                    .await
                    .map_err(|_| Local::new("PeerJS receiver closed"))?;
                self.mark_open()?;
                permit.send(LinkInput::Opened {
                    link,
                    peer: self.peer.clone(),
                    channel: self.channel,
                });
                pipe
            }
        };
        let low = self.plan.limits.whole("transport.lowMark") as usize;
        let mut pending = None;
        let mut buffered = 0;
        loop {
            let mut accepted = 0;
            tokio::select! {
                event = pipe.recv() => match event? {
                    PipeEvent::Closed => return Ok(()),
                    PipeEvent::Opened => return Err(Local::new("duplicate open")),
                    PipeEvent::Data(frame) => {
                        self.emit(LinkInput::Data { link, frames: vec![frame] }).await?;
                    }
                    PipeEvent::Drained => (),
                },
                next = self.output.recv(), if pending.is_none() => {
                    let Some(frame) = next else { return Ok(()) };
                    pending = Some(frame);
                }
                // A queue and SCTP together can pass the application's threshold
                // without SCTP alone ever crossing its low mark.
                _ = sleep(Duration::from_millis(25)), if buffered != 0 || pending.is_some() => (),
            }
            if let Some(frame) = pending.as_ref()
                && pipe.send(frame)?
            {
                accepted = frame.len();
                pending = None;
            }
            buffered = pipe.buffered()?;
            let drained = {
                let mut s = self.state.borrow_mut();
                let Some(slot) = s.links.get_mut(&link) else {
                    return Ok(());
                };
                let before = slot.queued + slot.buffered;
                slot.queued -= accepted;
                slot.buffered = buffered;
                before > low && slot.queued + buffered <= low
            };
            if drained {
                self.emit(LinkInput::Drained { link }).await?;
            }
        }
    }

    async fn emit(&self, input: LinkInput) -> Result<(), Local> {
        self.events
            .send(input)
            .await
            .map_err(|_| Local::new("PeerJS receiver closed"))
    }
}
