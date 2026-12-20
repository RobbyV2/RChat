//! One bounded sync request at a time per linked room. ACL history comes
//! first, including the code grant. A device cannot receive room data merely
//! by knowing a room id or answering a dial.
use super::*;
use rchat_p2p::proto::{bytes::bytes_of, event2};
use rchat_p2p::sync::heads::{Frontiers, Received};

#[derive(Default)]
pub(super) struct Pull {
    peer: Frontiers,
    request: Option<(u64, bool, Instant)>,
    missing: BTreeSet<String>,
}

impl Pull {
    pub(super) fn timed_out(&self, now: Instant) -> bool {
        self.request.is_some_and(|(_, _, deadline)| deadline <= now)
    }
}

fn digests(v: &Value, max: usize) -> Option<Vec<String>> {
    let xs = v.as_array().filter(|xs| xs.len() <= max)?;
    xs.iter()
        .map(|x| {
            let s = x.as_str()?;
            bytes_of::<32>(s)?;
            Some(s.into())
        })
        .collect()
}

impl Connection<'_> {
    fn may_link(&self, id: LinkId, room: &str) -> bool {
        let Some(r) = self.node.rooms.get(room) else {
            return false;
        };
        let p = &self.pipes[&id];
        let Some(peer) = p.session.remote() else {
            return false;
        };
        if self.node.published.published(room) {
            return r.member(&peer.ik, &peer.dk) || (r.view.is_none() && r.peers.contains(&p.peer));
        }
        self.joins
            .get(room)
            .is_some_and(|j| j.grant.is_some() && j.requested.contains(&p.peer))
    }

    fn announce(&mut self, id: LinkId, room: &str, ask: bool) {
        let Some(r) = self.node.rooms.get(room) else {
            return;
        };
        let Some(peer) = self.pipes[&id].session.remote() else {
            return;
        };
        let message = if r.member(&peer.ik, &peer.dk) {
            json!({"t":"sheads","room":room,"heads":r.heads(),"state":r.state(),"ask":ask})
        } else {
            json!({"t":"sheads","room":room,"heads":[],"state":[],"ask":ask})
        };
        self.send(id, &message)
    }

    fn pull(&mut self, id: LinkId, room: &str) {
        let Some(r) = self.node.rooms.get(room) else {
            return;
        };
        let Some(p) = self.pipes.get_mut(&id) else {
            return;
        };
        let Some(state) = p.rooms.get_mut(room) else {
            return;
        };
        if state.request.is_some() {
            return;
        }
        let grant = self.joins.get(room).and_then(|j| j.grant.as_ref());
        let acl: Vec<_> = grant
            .into_iter()
            .chain(&state.peer.peer.state)
            .filter(|i| !r.known(i))
            .take(20)
            .collect();
        let asking_state = !acl.is_empty();
        let mut have = if asking_state { r.state() } else { r.heads() };
        have.truncate(20);
        let from = if asking_state {
            acl
        } else {
            if !r.view.as_ref().is_some_and(|v| v.joined()) {
                return;
            }
            state
                .peer
                .peer
                .heads
                .iter()
                .chain(&state.missing)
                .filter(|i| !r.known(i))
                .take(20)
                .collect()
        };
        if from.is_empty() {
            return;
        }
        self.rid += 1;
        let msg = json!({"t":"swant","room":room,"rid":self.rid,"state":asking_state,"from":from,"have":have,"limit":64});
        state.request = Some((
            self.rid,
            asking_state,
            Instant::now() + Duration::from_secs(30),
        ));
        self.send(id, &msg)
    }

    fn link_rooms(&mut self, id: LinkId, msg: &Value) {
        let Some(rooms) = digests(&msg["rooms"], 128) else {
            return;
        };
        if msg["t"] == "grlink_drop" {
            if let Some(p) = self.pipes.get_mut(&id) {
                for room in rooms {
                    p.rooms.remove(&room);
                }
            }
            return;
        }
        let (ok, busy): (Vec<_>, Vec<_>) =
            rooms.into_iter().partition(|room| self.may_link(id, room));
        if msg["t"] == "grlink" {
            self.send(id, &json!({"t":"grlink_ok","rooms":ok,"busy":busy}))
        }
        for room in ok {
            if let Some(p) = self.pipes.get_mut(&id)
                && !p.rooms.contains_key(&room)
            {
                p.rooms.insert(room.clone(), Pull::default());
                self.announce(id, &room, false);
                self.pull(id, &room);
            }
        }
    }

    async fn publish(&mut self, room: &str) -> Result<(), Local> {
        let r = self.node.rooms.get_mut(room).ok_or_else(invalid)?;
        if !self
            .joins
            .get(room)
            .and_then(|j| j.grant.as_ref())
            .is_some_and(|grant| r.known(grant))
        {
            return Ok(());
        }
        let ids = r
            .sign(
                &self.node.member,
                &self.node.eval,
                "join",
                &json!({}),
                now(),
            )
            .await?;
        if ids.is_empty()
            || !r
                .view
                .as_ref()
                .is_some_and(|v| self.node.published.joined(room, &self.node.me, v, now()))
        {
            return self.leave(room).await;
        }
        let join = self.joins.remove(room).ok_or_else(invalid)?;
        let name = r.name.clone();
        self.node.save(room).await?;
        for id in ids {
            self.push(room, &id).await?
        }
        // The instance reconciles the entire list against its database. A
        // room reported before its reply would be treated as a stray.
        self.tell(json!({"op":"reply","n":join.n,"ok":true,"room":room,"name":name}));
        self.report_rooms();
        Ok(())
    }

    async fn receive(&mut self, id: LinkId, room: &str, msg: &Value) -> Result<(), Local> {
        let Some(p) = self.pipes.get_mut(&id) else {
            return Ok(());
        };
        let Some(pull) = p.rooms.get_mut(room) else {
            return Ok(());
        };
        let live = msg["t"] == "spush";
        let frames = if live {
            std::slice::from_ref(&msg["ev"])
        } else {
            let Some((rid, _, _)) = pull.request else {
                return Ok(());
            };
            if msg["rid"] != rid {
                return Ok(());
            }
            pull.request = None;
            let Some(evs) = msg["evs"].as_array().filter(|evs| evs.len() <= 64) else {
                return Ok(());
            };
            evs.as_slice()
        };
        let r = self.node.rooms.get_mut(room).ok_or_else(invalid)?;
        let before = r.count();
        let mut state = false;
        let mut accepted = vec![];
        for w in frames {
            let n = r.count();
            if let Some(key) = r
                .ingest(Some(&self.node.member), &self.node.eval, w.clone(), now())
                .await?
            {
                if n != r.count() {
                    state |= w["ev"]["L"] == "a";
                    if w["ev"]["L"] == "c"
                        && let Some(parents) = digests(&w["ev"]["prev"], 64)
                    {
                        pull.missing.extend(
                            parents
                                .into_iter()
                                .filter(|p| !r.known(p))
                                .take(500usize.saturating_sub(pull.missing.len())),
                        );
                    }
                }
                accepted.push(key);
            }
        }
        pull.missing.retain(|i| !r.known(i));
        let moved = before != r.count();
        let restored = !live && r.restored(&pull.peer.peer.state);
        if state || restored {
            r.refresh(&self.node.eval, &self.node.me).await?
        }
        if restored {
            self.node.save(room).await?
        }
        if live {
            self.send(id, &json!({"t":"sack","room":room,"ids":accepted}))
        }
        if self.joins.contains_key(room) && state {
            self.publish(room).await?;
        } else if self.node.published.published(room) && (moved || restored) {
            if state || restored {
                self.voice.dirty = true;
                if restored || msg["more"] != true {
                    self.check(room).await?
                }
                self.report_rooms();
                self.tell(json!({"op":"content","kind":"updated","room":room}));
            } else if live {
                for key in accepted {
                    self.arrived(room, &key).await?
                }
            } else {
                self.tell(json!({"op":"content","kind":"updated","room":room}));
            }
        }
        if moved || restored {
            self.pull(id, room)
        }
        Ok(())
    }

    pub(super) async fn push(&mut self, room: &str, key: &str) -> Result<(), Local> {
        let Some(r) = self.node.rooms.get(room) else {
            return Ok(());
        };
        let Some(w) = r.wire(key).cloned() else {
            return Ok(());
        };
        let mut send = vec![];
        for (&id, p) in &self.pipes {
            let Some(peer) = p.session.remote() else {
                continue;
            };
            if p.rooms.contains_key(room)
                && r.member(&peer.ik, &peer.dk)
                && r.permitted(&self.node.eval, &peer.ik, key, now()).await?
            {
                send.push(id)
            }
        }
        let msg = json!({"t":"spush","room":room,"ev":w});
        for id in send {
            self.send(id, &msg);
            self.announce(id, room, false);
        }
        Ok(())
    }

    async fn serve(&mut self, id: LinkId, room: &str, msg: &Value) -> Result<(), Local> {
        let Some(rid) = msg["rid"].as_u64() else {
            return Ok(());
        };
        let r = &self.node.rooms[room];
        let Some(peer) = self.pipes[&id].session.remote() else {
            return Ok(());
        };
        if !r.member(&peer.ik, &peer.dk) {
            self.send(
                id,
                &json!({"t":"sevents","room":room,"rid":rid,"evs":[],"more":false,"denied":true}),
            );
            return Ok(());
        }
        let mut more = false;
        let ids = if msg["t"] == "sget" {
            digests(&msg["ids"], 100).unwrap_or_default()
        } else {
            let (Some(from), Some(have)) = (digests(&msg["from"], 20), digests(&msg["have"], 20))
            else {
                return Ok(());
            };
            let limit = msg["limit"].as_u64().unwrap_or(1).clamp(1, 200) as usize;
            if msg["state"] == true {
                let out = self
                    .node
                    .eval
                    .run(json!({"op":"diff","room":room,"from":from,"have":have,"limit":limit}))
                    .await?;
                let ids = digests(&out, limit).unwrap_or_default();
                more = ids.len() >= limit;
                ids
            } else {
                let (found, remaining) = r.walk(from, have, limit, now());
                more = remaining;
                found
            }
        };
        let mut evs = vec![];
        let mut size = 0;
        for key in ids {
            if !r.permitted(&self.node.eval, &peer.ik, &key, now()).await? {
                continue;
            }
            let Some(w) = r.wire(&key) else { continue };
            size += w.to_string().len();
            if !evs.is_empty() && size > 192 * 1024 {
                more = true;
                break;
            }
            evs.push(w);
        }
        let out = json!({"t":"sevents","room":room,"rid":rid,"evs":evs,"more":more});
        self.send(id, &out);
        Ok(())
    }

    pub(super) async fn message(&mut self, id: LinkId, msg: Value) -> Result<(), Local> {
        let kind = msg["t"].as_str().unwrap_or_default();
        if matches!(kind, "gvoice" | "gvrtc") {
            return self.member_voice(id, &msg).await;
        }
        if matches!(kind, "grlink" | "grlink_ok" | "grlink_drop") {
            self.link_rooms(id, &msg);
            return Ok(());
        }
        let Some(room) = msg["room"]
            .as_str()
            .filter(|r| self.node.rooms.contains_key(*r))
        else {
            return Ok(());
        };
        let Some(p) = self.pipes.get_mut(&id) else {
            return Ok(());
        };
        let Some(peer) = p.session.remote() else {
            return Ok(());
        };
        match kind {
            "gredeemed" => {
                let Some(j) = self.joins.get_mut(room) else {
                    return Ok(());
                };
                if !j.requested.contains(&p.peer) || j.grant.is_some() {
                    return Ok(());
                }
                let grant = &msg["ev"];
                if msg["ok"] != true
                    || grant["ev"]["t"] != "add"
                    || grant["c"]["to"] != self.node.me
                    || j.code
                        .get("code")
                        .is_some_and(|code| code != &grant["c"]["code"])
                {
                    if j.requested.len() == self.node.rooms[room].peers.len()
                        && j.requested.len() == 1
                    {
                        self.leave(room).await?;
                    }
                    return Ok(());
                }
                let Ok(checked) = event2::wire_checks(grant, Some(room), None, true) else {
                    return Ok(());
                };
                j.grant = Some(checked.id);
                self.send(id, &json!({"t":"grlink","rooms":[room]}))
            }
            "wbkey" => {
                if p.asks >= 60 {
                    return Ok(());
                }
                p.asks += 1;
                let keys = self.node.rooms[room].frame_keys(&peer.ik, &peer.dk);
                let answer = json!({"t":"wbkeyed","room":room,"ok":keys.is_some(),"frames":keys});
                self.send(id, &answer)
            }
            _ if !p.rooms.contains_key(room) => (),
            "sheads" => {
                let Ok(heads) = serde_json::from_value(msg.clone()) else {
                    return Ok(());
                };
                let pull = p.rooms.get_mut(room).ok_or_else(invalid)?;
                let answer = pull.peer.receive(heads, now() as f64, 50, 1000.);
                if !matches!(answer, Received::Malformed | Received::Ask)
                    && let Some(r) = self.node.rooms.get_mut(room)
                    && r.restored(&pull.peer.peer.state)
                {
                    // A crash after committing the last ACL event can leave
                    // the import marker in place with nothing left to pull.
                    r.refresh(&self.node.eval, &self.node.me).await?;
                    self.node.save(room).await?;
                    self.check(room).await?;
                    self.report_rooms();
                }
                match answer {
                    Received::Malformed => return Ok(()),
                    Received::Ask => self.announce(id, room, true),
                    Received::Answer => self.announce(id, room, false),
                    Received::Current => (),
                }
                self.pull(id, room)
            }
            "spush" | "sevents" => self.receive(id, room, &msg).await?,
            "swant" | "sget" => self.serve(id, room, &msg).await?,
            _ => (),
        }
        Ok(())
    }
}
