//! Guest media never passes through the bridge. Negotiation goes only
//! between a currently seated guest and the signed-in device of a participant.
use super::*;
use rchat_p2p::{
    bridge::voice::{LIST_MAX, Seats},
    proto::{signal, voice::verify},
    voice::{Arrival, Roster},
};

pub(super) struct Voice {
    pub(super) members: Roster,
    guests: Seats,
    refresh: Instant,
    pub(super) dirty: bool,
}
impl Voice {
    pub(super) fn new(limits: &limits::Local) -> Self {
        Self {
            members: Roster::new(limits.get("voice.ttlMs")),
            guests: Seats::default(),
            refresh: Instant::now(),
            dirty: false,
        }
    }
}
impl Connection<'_> {
    async fn views_voice(&self, room: &str, ch: &str, ik: &str) -> Result<bool, Local> {
        let out = self
            .node
            .eval
            .run(json!({"op":"viewable","room":room,"ik":ik,"chs":[ch]}))
            .await?;
        Ok(out[0] == true)
    }

    async fn announce_guest(&mut self, frame: Value) -> Result<(), Local> {
        let Some(room) = frame["room"].as_str() else {
            return Ok(());
        };
        let Some(r) = self.node.rooms.get(room) else {
            return Ok(());
        };
        let Some(ch) = frame["ch"].as_str() else {
            return Ok(());
        };
        let mut send = vec![];
        for (&id, p) in &self.pipes {
            if p.rooms.contains_key(room)
                && let Some(peer) = p.session.remote()
                && r.member(&peer.ik, &peer.dk)
                && self.views_voice(room, ch, &peer.ik).await?
            {
                send.push(id)
            }
        }
        for id in send {
            self.send(id, &frame)
        }
        self.voice.dirty = true;
        Ok(())
    }

    pub(super) async fn seat_guest(
        &mut self,
        room: &str,
        ask: &Value,
    ) -> Result<Option<Value>, Local> {
        let Some(view) = self.node.rooms.get(room).and_then(|r| r.view.as_ref()) else {
            return Ok(None);
        };
        let Some(ch) = ask["ch"].as_str() else {
            return Ok(None);
        };
        let at = now();
        let count = self.voice.members.entries(room, ch, at as f64).count();
        let Some(frames) = self.voice.guests.join(view, ask, count, at) else {
            return Ok(None);
        };
        for frame in frames {
            self.announce_guest(frame).await?
        }
        Ok(Some(json!({})))
    }

    pub(super) async fn voice_control(&mut self, room: &str, msg: &Value) -> Result<(), Local> {
        let Some(g) = msg["g"].as_str() else {
            return Ok(());
        };
        let Some(seat) = self.voice.guests.get(room, g) else {
            return Ok(());
        };
        let at = now();
        let frame = match msg["op"].as_str() {
            Some("vleave") => self.voice.guests.leave(room, g, at),
            Some("vhush") => self.voice.guests.refresh(room, g, msg["on"].as_bool(), at),
            Some("vrtc") => {
                if let Some(to) = msg["to"].as_str()
                    && let Some(payload) = signal::payload(&msg["payload"])
                    && let Some(m) = self.voice.members.state(room, to, at as f64)
                    && m.channel() == seat.ch
                    && let Some(r) = self.node.rooms.get(room)
                    && r.member(to, m.device())
                    && r.view
                        .as_ref()
                        .and_then(|v| v.voice(&seat.ch, g, at))
                        .is_some()
                    && self.views_voice(room, &seat.ch, to).await?
                    && let Some((&id, _)) = self.pipes.iter().find(|(_, p)| {
                        p.rooms.contains_key(room)
                            && p.session
                                .remote()
                                .is_some_and(|peer| peer.ik == to && peer.dk == m.device())
                    })
                {
                    let out = json!({"t":"gvrtc","to":to,"g":g,"target":{"p2pRoom":room,"ch":seat.ch},"payload":payload});
                    self.send(id, &out)
                }
                None
            }
            _ => None,
        };
        if let Some(frame) = frame {
            self.announce_guest(frame).await?
        }
        Ok(())
    }

    pub(super) async fn member_voice(&mut self, id: LinkId, msg: &Value) -> Result<(), Local> {
        let rtc = msg["t"] == "gvrtc";
        let Some(frame) = signal::read(if rtc { "gvrtc" } else { "gvoice" }, msg)
            .ok()
            .and_then(|r| r.known())
        else {
            return Ok(());
        };
        let target = if rtc { &frame["target"] } else { &frame };
        let Some(room) = target[if rtc { "p2pRoom" } else { "room" }].as_str() else {
            return Ok(());
        };
        let Some(ch) = target["ch"].as_str() else {
            return Ok(());
        };
        let Some(r) = self.node.rooms.get(room) else {
            return Ok(());
        };
        let Some(view) = r.view.as_ref() else {
            return Ok(());
        };
        let Some(p) = self.pipes.get_mut(&id) else {
            return Ok(());
        };
        let Some(peer) = p.session.remote().cloned() else {
            return Ok(());
        };
        if !self.node.published.published(room)
            || !p.rooms.contains_key(room)
            || !r.member(&peer.ik, &peer.dk)
            || !view.channel(ch).is_some_and(|c| c["kind"] == "voice")
        {
            return Ok(());
        }
        let at = now();
        if rtc {
            if let Some(g) = msg["g"].as_str()
                && msg["to"] == self.node.me
                && self.voice.guests.get(room, g).is_some_and(|s| s.ch == ch)
                && view.voice(ch, g, at).is_some()
                && self
                    .voice
                    .members
                    .state(room, &peer.ik, at as f64)
                    .is_some_and(|m| m.channel() == ch && m.device() == peer.dk)
                && self.views_voice(room, ch, &peer.ik).await?
            {
                self.tell(json!({"op":"vrtc","room":room,"g":g,"from":peer.ik,"payload":frame["payload"]}))
            }
            return Ok(());
        }
        let limits = &self.node.limits;
        if !p.voice_budget.receive(
            at as f64,
            limits.get("voice.inPerSec"),
            limits.get("voice.inBurst"),
        ) {
            return Ok(());
        }
        let direct = frame.get("ik").is_none();
        let ik = frame["ik"].as_str().unwrap_or(&peer.ik).to_owned();
        let Some(dk) = frame["dk"].as_str() else {
            return Ok(());
        };
        let skew = limits.get("voice.skewMs");
        if ik == self.node.me
            || !r.member(&ik, dk)
            || (direct && dk != peer.dk)
            || (!direct
                && frame["n"]
                    .as_f64()
                    .is_none_or(|n| n < at as f64 - limits.get("voice.ttlMs") - skew))
            || !self.views_voice(room, ch, &peer.ik).await?
            || (ik != peer.ik && !self.views_voice(room, ch, &ik).await?)
        {
            return Ok(());
        }
        if frame["on"] == true
            && self
                .voice
                .members
                .state(room, &ik, at as f64)
                .is_none_or(|m| m.channel() != ch)
            && self.voice.members.entries(room, ch, at as f64).count() >= LIST_MAX
        {
            return Ok(());
        }
        if let (Some(checked), _) = verify(&ik, frame.clone())
            && let Ok(f) = serde_json::from_value(checked)
        {
            let arrival = Arrival {
                now: at as f64,
                skew,
                observed_start: at as f64,
                direct,
            };
            self.voice.dirty |= self.voice.members.apply(room.into(), ik, f, arrival);
        }
        Ok(())
    }

    pub(super) async fn voice_tick(&mut self) -> Result<(), Local> {
        let at = now();
        let refresh = Instant::now() >= self.voice.refresh;
        if refresh {
            self.voice.refresh =
                Instant::now() + Duration::from_millis(self.node.limits.whole("voice.refreshMs"));
        }
        self.voice.dirty |= !self.voice.members.prune(at as f64).is_empty();
        let seats: Vec<_> = self
            .voice
            .guests
            .all()
            .map(|(g, s)| (g.clone(), s.room.clone(), s.ch.clone()))
            .collect();
        let mut channels = BTreeSet::new();
        for (g, room, ch) in seats {
            let live = self
                .node
                .rooms
                .get(&room)
                .and_then(|r| r.view.as_ref())
                .and_then(|v| v.voice(&ch, &g, at));
            if live.is_none() {
                if let Some(frame) = self.voice.guests.leave(&room, &g, at) {
                    self.announce_guest(frame).await?
                }
                self.tell(json!({"op":"vout","room":room,"g":g}));
                continue;
            }
            if refresh && let Some(frame) = self.voice.guests.refresh(&room, &g, None, at) {
                self.announce_guest(frame).await?
            }
            channels.insert((room, ch));
        }
        if !self.voice.dirty && !refresh {
            return Ok(());
        }
        self.voice.dirty = false;
        self.reports.retain(|key, _| {
            !key.starts_with("vstate/")
                || channels
                    .iter()
                    .any(|(room, ch)| key == &format!("vstate/{room}/{ch}"))
        });
        for (room, ch) in channels {
            let r = &self.node.rooms[&room];
            let Some(view) = r.view.as_ref() else {
                continue;
            };
            let mut users = vec![];
            for (ik, m) in self.voice.members.entries(&room, &ch, at as f64) {
                if !r.member(ik, m.device()) || !self.views_voice(&room, &ch, ik).await? {
                    continue;
                }
                let mut user = json!({"id":ik,"name":r.name_of(ik)});
                if m.muted() {
                    user["muted"] = true.into()
                }
                if m.deafened() {
                    user["deafened"] = true.into()
                }
                users.push(user);
            }
            users.extend(self.voice.guests.users(view, &room, &ch, at));
            self.report(
                format!("vstate/{room}/{ch}"),
                json!({"op":"vstate","room":room,"ch":ch,"users":users}),
            )
        }
        Ok(())
    }
}
