//! Only a ready, mutually authenticated contact pipe can carry a call.
//! A ring is not permission to create a media transport. Hold exactly one
//! foreground handle and bind its entire lifetime to the selected pipe.
use super::*;
use crate::peer::call::{Command, Control};
use PeerCallEvent as Event;
use rchat_p2p_native::core::{
    calls::{Admission, Call},
    proto::{parse::Read, signal},
};

#[derive(Default)]
pub(super) struct Calls {
    admission: Admission,
    live: Option<Live>,
}

struct Live {
    room: String,
    peer: String,
    commands: mpsc::Receiver<Control>,
    events: mpsc::Sender<Event>,
    // None only while waiting for this one contact to ring.
    bound: Option<Bound>,
}

struct Bound {
    id: String,
    link: LinkId,
    incoming: bool,
    relays: Vec<String>,
    deadline: Option<Instant>,
    call: Call<()>,
}

impl Calls {
    pub(super) async fn next(&mut self) -> Option<Control> {
        match self.live.as_mut() {
            Some(live) => live.commands.recv().await,
            None => std::future::pending().await,
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        self.live.as_ref()?.bound.as_ref()?.deadline
    }

    fn end(&mut self, event: Event) {
        if let Some(live) = self.live.take() {
            let _ = live.events.try_send(event);
        }
    }

    fn notify(&self, event: Event) -> Result<()> {
        self.live
            .as_ref()
            .ok_or(Error::Peer)?
            .events
            .try_send(event)
            .map_err(|_| Error::Peer)
    }
}

fn frame(room: &str, id: &str, op: &str) -> Value {
    json!({"t":"call","room":room,"id":id,"op":op})
}

impl Node {
    fn call_device(&self, link: LinkId, room: &str) -> Option<&str> {
        let pipe = self.pipes.get(&link)?;
        if pipe.intent.is_some() || pipe.dm.as_deref() != Some(room) {
            return None;
        }
        let remote = pipe.session.remote()?;
        let card = self.rooms.get(room)?.contact.as_ref()?;
        if card["ik"] != remote.ik
            || !card["certs"].as_array()?.contains(&remote.cert)
            || card["revs"]
                .as_array()
                .is_some_and(|rows| rows.iter().any(|r| r["dk"] == remote.dk))
        {
            return None;
        }
        Some(&remote.dk)
    }

    pub(super) fn begin_call(&mut self, room: String, answer_only: bool) -> Result<PeerCall> {
        if self.calls.live.is_some() {
            return Err(Error::Peer);
        }
        let card = self
            .rooms
            .get(&room)
            .and_then(|r| r.contact.as_ref())
            .ok_or(Error::Peer)?;
        let peer = card["ik"].as_str().ok_or(Error::Peer)?.to_owned();
        if node::room_id(&self.device.ik.id(), &peer).as_ref() != Some(&room) {
            return Err(Error::Peer);
        }
        let bound = if answer_only {
            None
        } else {
            let link = self
                .pipes
                .keys()
                .copied()
                .find(|&id| self.call_device(id, &room).is_some())
                .ok_or(Error::Peer)?;
            let id = b64u(
                &rchat_crypto::random::array::<{ content::CALL_ID_LEN }>()
                    .map_err(|_| Error::Peer)?,
            );
            let mut ring = frame(&room, &id, "ring");
            ring["video"] = false.into();
            ring["relays"] = json!(self.peer.call_relays());
            self.write(link, ring)?;
            Some(Bound {
                call: Call::new(
                    id.clone(),
                    room.clone(),
                    peer.clone(),
                    false,
                    now() as f64,
                    None,
                ),
                link,
                id,
                incoming: false,
                relays: vec![],
                deadline: Some(
                    Instant::now() + Duration::from_millis(self.limits.whole("calls.ringMs")),
                ),
            })
        };
        let (events, rx) = mpsc::channel(48);
        let (tx, commands) = mpsc::channel(8);
        self.calls.live = Some(Live {
            room,
            peer: peer.clone(),
            bound,
            events,
            commands,
        });
        Ok(PeerCall {
            peer,
            commands: tx,
            events: rx,
            incoming: false,
            active: false,
        })
    }

    pub(super) fn check_call(&mut self) {
        let Some(live) = self.calls.live.as_ref() else {
            return;
        };
        if let Some(bound) = &live.bound {
            if self.call_device(bound.link, &live.room).is_none() {
                self.calls.live = None;
                return;
            }
            if bound
                .deadline
                .is_some_and(|deadline| Instant::now() >= deadline)
            {
                let _ = self.finish_call(Event::TimedOut);
                return;
            }
        }
        if live.events.is_closed() {
            let _ = self.finish_call(Event::Ended);
        }
    }

    fn finish_call(&mut self, event: Event) -> Result<()> {
        let Some(live) = self.calls.live.take() else {
            return Ok(());
        };
        let _ = live.events.try_send(event);
        if let Some(bound) = live.bound {
            let op = if bound.incoming && !bound.call.active() {
                "decline"
            } else {
                "end"
            };
            self.write(bound.link, frame(&live.room, &bound.id, op))?;
        }
        Ok(())
    }

    pub(super) fn call_control(&mut self, control: Option<Control>) {
        self.check_call();
        let Some((cmd, reply)) = control else {
            let _ = self.finish_call(Event::Ended);
            return;
        };
        if reply.is_closed() {
            return;
        }
        let result = match cmd {
            Command::Hangup => {
                let link = self
                    .calls
                    .live
                    .as_ref()
                    .and_then(|live| live.bound.as_ref())
                    .map(|b| b.link);
                let result = self.finish_call(Event::Ended);
                if let Some(link) = link
                    && result.is_ok()
                {
                    // A one-shot client closes the entire identity as soon as
                    // hangup returns. Let the link drain its final sealed frame
                    // first, without blocking the identity or delaying mic stop.
                    let peer = self.peer.clone();
                    tokio::task::spawn_local(async move {
                        let deadline = Instant::now() + Duration::from_millis(350);
                        while peer.buffered(link) > 0 && Instant::now() < deadline {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        let _ = reply.send(result);
                    });
                    return;
                }
                result
            }
            Command::Accept => self.activate_call(true),
            Command::Signal(payload) => self.send_signal(payload),
        };
        if result.is_err() {
            let _ = self.finish_call(Event::Ended);
        }
        let _ = reply.send(result);
    }

    fn activate_call(&mut self, incoming: bool) -> Result<()> {
        let live = self.calls.live.as_mut().ok_or(Error::Peer)?;
        let bound = live.bound.as_mut().ok_or(Error::Peer)?;
        if bound.incoming != incoming || !bound.call.bound() || bound.call.active() {
            return Err(Error::Peer);
        }
        let Ok(plan) = self.peer.call_media(&bound.relays) else {
            return self.finish_call(Event::RelayDenied);
        };
        let _ = bound.call.activate(now() as f64);
        bound.deadline = None;
        if incoming {
            let link = bound.link;
            let mut accept = frame(&live.room, &bound.id, "accept");
            accept["relays"] = json!(self.peer.call_relays());
            self.write(link, accept)?;
        }
        self.calls.notify(Event::Accepted(Box::new(plan)))
    }

    fn send_signal(&mut self, payload: Value) -> Result<()> {
        let live = self.calls.live.as_ref().ok_or(Error::Peer)?;
        let bound = live
            .bound
            .as_ref()
            .filter(|b| b.call.active())
            .ok_or(Error::Peer)?;
        let payload = signal::payload(&payload).ok_or(Error::Content)?;
        let msg = json!({"t":"rtc","call":bound.id,"target":{"p2pRoom":live.room},"to":live.peer,"payload":payload});
        self.write(bound.link, msg)
    }

    fn call_strike(&mut self, link: LinkId) -> Result<()> {
        self.pipes
            .get_mut(&link)
            .ok_or(Error::Peer)?
            .session
            .strike()
            .map_err(|_| Error::Peer)
    }

    pub(super) fn call_message(&mut self, link: LinkId, msg: &Value) -> Result<()> {
        self.check_call();
        let rtc = msg["t"] == "rtc";
        let msg = match signal::read(if rtc { "rtc" } else { "call" }, msg) {
            Ok(Read::Known(frame)) => frame,
            Ok(Read::Newer) => return Ok(()),
            Err(_) => return self.call_strike(link),
        };
        let (room, id) = if rtc {
            if msg["to"] != self.device.ik.id() {
                return self.call_strike(link);
            }
            (&msg["target"]["p2pRoom"], &msg["call"])
        } else {
            (&msg["room"], &msg["id"])
        };
        let room = room.as_str().ok_or(Error::Peer)?;
        let id = id.as_str().ok_or(Error::Peer)?;
        let Some(dk) = self.call_device(link, room).map(str::to_owned) else {
            return self.call_strike(link);
        };
        let op = msg["op"].as_str().unwrap_or_default();
        if op == "ring" {
            let ik = self.pipes[&link]
                .session
                .remote()
                .ok_or(Error::Peer)?
                .ik
                .clone();
            if !self.calls.admission.ring(
                ik,
                now() as f64,
                self.limits.whole("calls.ringsPerMin") as usize,
            ) {
                return Ok(());
            }
            let Some(live) = &mut self.calls.live else {
                return self.write(link, frame(room, id, "decline"));
            };
            if live.room != room || live.bound.is_some() {
                if live
                    .bound
                    .as_ref()
                    .is_some_and(|b| b.link == link && b.id == id)
                {
                    return Ok(());
                }
                return self.write(link, frame(room, id, "busy"));
            }
            let video = msg["video"] == true;
            let ring = self.limits.whole("calls.ringMs") + self.limits.whole("calls.ringGraceMs");
            live.bound = Some(Bound {
                id: id.into(),
                link,
                incoming: true,
                relays: strings(&msg["relays"]).map(str::to_owned).collect(),
                call: Call::new(
                    id.into(),
                    room.into(),
                    live.peer.clone(),
                    video,
                    now() as f64,
                    Some(dk),
                ),
                deadline: Some(Instant::now() + Duration::from_millis(ring)),
            });
            return self.calls.notify(Event::Incoming { video });
        }
        let Some(live) = self.calls.live.as_mut().filter(|c| c.room == room) else {
            return Ok(());
        };
        let Some(bound) = live.bound.as_mut().filter(|b| b.link == link && b.id == id) else {
            return Ok(());
        };
        if rtc {
            if bound.call.rtc(id, &live.peer, &dk, (), 0) == "deliver" {
                let mut payload = msg["payload"].clone();
                // This audio client does not negotiate optional encoded transforms.
                if let Some(fields) = payload.as_object_mut() {
                    fields.remove("fk");
                }
                self.calls.notify(Event::Signal(payload))?;
            }
            return Ok(());
        }
        match bound.call.control(id, &live.peer, &dk, op) {
            "accept" => {
                bound.relays = strings(&msg["relays"]).map(str::to_owned).collect();
                self.activate_call(false)?;
            }
            "busy" => self.calls.end(Event::Busy),
            "decline" => self.calls.end(Event::Declined),
            "missed" | "end" | "dismiss" => self.calls.end(Event::Ended),
            _ => (),
        }
        Ok(())
    }
}
