//! Direct and server conversations share a local receipt order. Signed IDs,
//! parent pointers and device sequence numbers stay in the original envelope.
use super::{
    device::{Device, now},
    *,
};
use rchat_p2p_native::{
    EvalPool,
    core::{
        acl::binding::sign_device_cert2,
        dm::{send, views},
        history::{
            dag::{Chain, Head, Insertion, Parent, Position},
            expires_ms,
        },
        host::Eval,
        node,
        proto::{event1, event2, keys},
        server::emit::Plan,
    },
};
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

pub(super) fn strings(values: &Value) -> impl Iterator<Item = &str> {
    values
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
}

struct Entry {
    wire: Value,
    position: Position,
    arrived: i64,
    expires: Option<i64>,
    sequence: i64,
}
impl Entry {
    fn live(&self) -> bool {
        self.wire["c"].is_object() && self.expires.is_none_or(|end| now() < end)
    }
}

pub(super) struct Room {
    pub info: Info,
    pub contact: Option<Value>,
    pub summary: Value,
    limits: limits::Local,
    eval: Rc<EvalPool>,
    rules: Option<Value>,
    chain: Option<Chain>,
    heads: Vec<Head>,
    parents: HashSet<String>,
    entries: HashMap<String, Entry>,
    order: Vec<String>,
    marks: HashMap<String, Vec<String>>,
    bytes: usize,
    me: String,
}

impl Room {
    pub fn new(id: &str, me: &str, limits: &limits::Local, eval: Rc<EvalPool>) -> Self {
        Self {
            info: Info {
                id: id.into(),
                name: id.into(),
                kind: PlaceKind::Room,
                channels: vec![],
            },
            contact: None,
            summary: rchat_p2p_native::core::acl::summary::no_summary(),
            limits: limits.clone(),
            eval,
            rules: None,
            chain: None,
            heads: Vec::new(),
            parents: HashSet::new(),
            entries: HashMap::new(),
            order: vec![],
            marks: HashMap::new(),
            bytes: 0,
            me: me.into(),
        }
    }
    pub fn set_contact(&mut self, mut card: Value) -> Result<()> {
        if card["ik"] == self.me
            || node::room_id(&self.me, card["ik"].as_str().ok_or(Error::Content)?).as_ref()
                != Some(&self.info.id)
        {
            return Err(Error::Content);
        }
        if let Some(previous) = &self.contact
            && card.get("revs").is_none()
        {
            card["revs"] = previous["revs"].clone();
        }
        let certs = card["certs"].as_array().ok_or(Error::Content)?;
        let revs = card["revs"].as_array().map_or(&[][..], Vec::as_slice);
        if certs.is_empty() || keys::live_certs(certs, revs).len() != certs.len() {
            return Err(Error::Content);
        }
        let name = card["name"].as_str().ok_or(Error::Content)?.to_owned();
        self.info.channels = vec![(self.info.id.clone(), name.clone())];
        self.info.name = name;
        self.info.kind = PlaceKind::PeerDm;
        self.contact = Some(card);
        Ok(())
    }

    pub fn active(&self) -> bool {
        self.contact.is_some() || self.summary["members"][&self.me]["m"] == "join"
    }

    pub fn channel(&self, id: &str) -> bool {
        self.active() && self.info.channels.iter().any(|(ch, _)| ch == id)
    }

    pub fn member(&self, ik: &str, dk: &str) -> bool {
        let row = &self.summary["members"][ik];
        row["m"] == "join" && strings(&row["devs"]).any(|d| d == dk)
    }

    fn author(&self, id: &str, device: &Device) -> Author {
        let profile = &self.summary["members"][id]["profile"];
        let name = if id == self.me {
            device.hello["profile"]["name"].as_str()
        } else if let Some(card) = &self.contact {
            card["name"].as_str()
        } else {
            profile["nick"]
                .as_str()
                .or_else(|| profile["name"].as_str())
        };
        Author {
            username: id.into(),
            display_name: name.unwrap_or(id).into(),
        }
    }

    pub fn members(
        &self,
        device: &Device,
        cursor: Option<String>,
        online: impl Fn(&str) -> bool,
    ) -> Result<Response<Vec<Member>>> {
        if !self.active() {
            return Err(Error::Peer);
        }
        let mut ids = if let Some(card) = &self.contact {
            vec![self.me.as_str(), card["ik"].as_str().ok_or(Error::Content)?]
        } else {
            self.summary["members"]
                .as_object()
                .ok_or(Error::Peer)?
                .iter()
                .filter(|(_, row)| row["m"] == "join")
                .map(|(id, _)| id.as_str())
                .collect()
        };
        ids.sort_unstable();
        let start = match cursor {
            Some(key) => ids.binary_search(&key.as_str()).map_err(|_| Error::Path)? + 1,
            None => 0,
        };
        let end = (start + 50).min(ids.len());
        let value = ids[start..end]
            .iter()
            .map(|id| Member {
                author: self.author(id, device),
                online: *id == self.me || online(id),
            })
            .collect();
        Ok(Response {
            value,
            next_cursor: (end < ids.len()).then(|| ids[end - 1].into()),
        })
    }

    async fn query(&self, request: Value) -> Result<Value> {
        self.eval.run(request).await.map_err(|_| Error::Peer)
    }

    async fn refresh(&mut self) -> Result<()> {
        let delta = self
            .query(json!({"op":"delta","room":self.info.id}))
            .await?;
        if let Some(top) = delta["top"].as_object() {
            for (key, value) in top {
                self.summary[key] = value.clone();
            }
        }
        for field in ["members", "channels"] {
            let map = self.summary[field].as_object_mut().ok_or(Error::Peer)?;
            if let Some(put) = delta["put"][field].as_object() {
                map.extend(put.clone());
            }
            for removed in strings(&delta["del"][field]) {
                map.remove(removed);
            }
        }
        if let Some(name) = self.summary["settings"]["name"].as_str() {
            self.info.name = name.to_owned();
        }
        let mut items: Vec<_> = self.summary["channels"]
            .as_object()
            .ok_or(Error::Peer)?
            .iter()
            .filter(|(_, c)| c["gone"] != true && c["kind"].as_str().unwrap_or("text") == "text")
            .collect();
        items.sort_by_key(|(id, c)| (c["pos"].as_i64().unwrap_or(0), *id));
        let ids: Vec<_> = items.iter().map(|(id, _)| id).collect();
        let visible = self
            .query(json!({"op":"viewable","room":self.info.id,"ik":self.me,"chs":ids}))
            .await?;
        self.info.channels = items
            .into_iter()
            .enumerate()
            .filter(|(i, _)| visible[*i] == true)
            .filter_map(|(_, (id, c))| Some((id.clone(), c["name"].as_str()?.into())))
            .collect();
        Ok(())
    }

    pub async fn may_send(&self, ik: &str, dk: &str, ch: &str) -> bool {
        if let Some(contact) = &self.contact {
            return contact["ik"] == ik
                && contact["certs"]
                    .as_array()
                    .is_some_and(|certs| certs.iter().any(|c| c["dk"] == dk));
        }
        self.member(ik, dk)
            && self
                .query(json!({"op":"viewable","room":self.info.id,"ik":ik,"chs":[ch]}))
                .await
                .is_ok_and(|v| v[0] == true)
    }

    pub fn known(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }
    pub async fn may_share(&self, ik: &str, dk: &str, channel: &str, id: &str) -> bool {
        self.may_send(ik, dk, channel).await
            && (self.contact.is_some()
                || self
                    .entries
                    .get(id)
                    .is_some_and(|e| e.wire["ev"]["L"] == "a")
                || self
                    .query(json!({"op":"history","room":self.info.id,"ik":ik,"ids":[id]}))
                    .await
                    .is_ok_and(|v| v[0] == true))
    }

    /// Replay the original signed event only while the sender can still
    /// see it. A server may also need the signed chain mark preceding it.
    pub async fn outbound(&self, device: &Device, id: &str) -> Option<Value> {
        let entry = self.entries.get(id).filter(|e| e.live())?;
        if self.contact.is_none() && entry.wire["ev"]["t"] == "mark" {
            return Some(entry.wire.clone());
        }
        self.post(device, id, true)
            .await
            .ok()
            .flatten()
            .map(|p| p.raw)
    }

    pub fn has_file(&self, id: &str, root: &str) -> bool {
        self.contact.is_some()
            && self.entries.get(id).is_some_and(|e| {
                e.live()
                    && e.wire["c"]["att"]
                        .as_array()
                        .is_some_and(|atts| atts.iter().any(|a| a["h"] == root))
                    && self
                        .marks
                        .get(id)
                        .into_iter()
                        .flatten()
                        .all(|m| self.entries[m].wire["ev"]["type"] != "redact")
            })
    }

    pub async fn sign(&self, device: &Device, kind: &str, body: &Value) -> Result<Value> {
        if self.contact.is_some() {
            let last = self
                .order
                .last()
                .and_then(|id| self.entries[id].wire["ev"]["ts"].as_i64());
            let header = send::header(&self.heads, now(), last);
            let prev: Vec<String> = header.prev.into_iter().map(String::from).collect();
            return event1::build_event(
                &device.ik,
                &device.dk,
                &self.info.id,
                kind,
                body,
                &prev,
                header.depth,
                header.signed_ms,
            )
            .map(|(_, w)| w)
            .ok_or(Error::Content);
        }
        let dk = device.dk.id();
        let content = !matches!(kind, "join" | "mark");
        let side = if content { "c" } else { "a" };
        let raw=self.query(json!({"op":"plan","room":self.info.id,"q":{"t":kind,"L":side,"a":self.me,"dev":dk}})).await?;
        let ts = now().max(raw["ts"].as_i64().unwrap_or(0));
        let plan: Plan = serde_json::from_value(raw).map_err(|_| Error::Peer)?;
        match plan.action(self.chain.as_ref(), content) {
            "sign" => (),
            "mark" => return Box::pin(self.sign(device, "mark", &json!({}))).await,
            _ => return Err(Error::Peer),
        }
        let prior = self.chain.as_ref().map(|chain| Chain {
            seq: chain.seq,
            aprev: chain.aprev.clone(),
            cprev: chain.cprev.clone(),
        });
        let fields = plan.fields(
            prior,
            content.then(|| self.heads.iter().map(|h| h.id.clone()).collect()),
        );
        let mut value = body.clone();
        if kind == "join" {
            let cert = sign_device_cert2(
                &device.ik,
                &self.info.id,
                &self.me,
                &dk,
                fields.iprev.as_deref().unwrap_or(""),
            );
            value = json!({"idb":{"ik":self.me,"dcert":cert},"profile":device.hello["profile"],"cert":device.hello["certs"][0]});
        }
        event2::build_event2(
            &device.ik,
            &device.dk,
            Some(&self.info.id),
            kind,
            side,
            &value,
            &fields,
            ts,
            self.rules.as_ref(),
        )
        .map(|(_, wire)| wire)
        .ok_or(Error::Content)
    }

    fn direct_id(
        &self,
        device: &Device,
        wire: &Value,
        local: bool,
        restoring: bool,
    ) -> Result<String> {
        let contact = self.contact.as_ref().ok_or(Error::Peer)?;
        let own = wire["ev"]["sender"] == self.me;
        if own != local && !restoring {
            return Err(Error::Peer);
        }
        let source = if own { &device.hello } else { contact };
        let ik = if own {
            &self.me
        } else {
            contact["ik"].as_str().ok_or(Error::Peer)?
        };
        let auth = event1::RoomAuth {
            room: &self.info.id,
            members: Some(&[ik.to_owned()]),
            certs: source["certs"].as_array().ok_or(Error::Peer)?,
            revocations: source["revs"].as_array().map_or(&[], Vec::as_slice),
            known: true,
        };
        let checked = event1::validate(wire, &auth).map_err(|_| Error::Content)?;
        let target = wire["c"]["target"]
            .as_str()
            .and_then(|id| self.entries.get(id))
            .map(|e| &e.wire);
        if (checked.revoked && !restoring) || !event1::authorize_target(&wire["ev"], target) {
            return Err(Error::Content);
        }
        Ok(checked.id)
    }

    /// Only an authenticated, admitted event reaches the log. Restored events
    /// never reach handlers. Duplicate IDs can be acknowledged without delivery.
    pub async fn ingest(
        &mut self,
        device: &Device,
        wire: &Value,
        at: i64,
        local: bool,
        restoring: bool,
    ) -> Result<(String, bool)> {
        let ev = &wire["ev"];
        let direct = self.contact.is_some();
        let genesis = ev["t"] == "genesis";
        let acl = !direct && ev["L"] == "a";
        let id = if direct {
            self.direct_id(device, wire, local, restoring)?
        } else {
            event2::wire_checks(
                wire,
                (!genesis).then_some(&self.info.id),
                self.rules.as_ref(),
                true,
            )
            .map_err(|_| Error::Content)?
            .id
        };
        if self.known(&id) {
            return Ok((id, false));
        }
        if !direct && ((genesis && id != self.info.id) || (!genesis && self.rules.is_none())) {
            return Err(Error::Content);
        }
        let size = serde_json::to_vec(wire).map_err(|_| Error::Encode)?.len();
        let (cap, bytes) = if direct {
            ("dag.roomCap", "dag.roomBytes")
        } else {
            ("dag.serverCap", "dag.serverBytes")
        };
        if self.entries.len() >= self.limits.whole(cap) as usize
            || self.bytes + size > self.limits.whole(bytes) as usize
        {
            return Err(Error::TooLarge);
        }
        let mut admission = None;
        let mut timer = wire["c"]["exp"].as_f64();
        if !direct {
            let out=self.query(json!({"op":if acl{"acl"}else{"content"},"room":self.info.id,"ev":id,"w":wire,"now":at,"later":true})).await?;
            let result = if acl { &out["out"] } else { &out };
            if result["s"] != if acl { "A" } else { "C" } {
                return Err(Error::Content);
            }
            admission = result["rec"]["depth"].as_i64();
            timer = result["timer"].as_f64();
            if genesis {
                self.rules = Some(wire["c"]["rules"].clone());
            }
            if acl {
                self.refresh().await?;
            }
            if ev["dev"] == device.dk.id() {
                let seq = ev["seq"].as_i64().ok_or(Error::Content)?;
                self.chain = Some(self.chain.take().unwrap_or_default().insert(
                    id.clone(),
                    seq,
                    acl,
                ));
            }
        }
        let prev: Vec<_> = strings(&ev["prev"]).collect();
        let sent = ev["ts"].as_i64().ok_or(Error::Content)?;
        let position = Insertion {
            id: id.clone(),
            sent,
            received: at,
            own: local,
            depth: ev["depth"].as_i64(),
            admission,
            parent_count: prev.len(),
            parents: prev
                .iter()
                .filter_map(|parent| self.entries.get(*parent))
                .map(|e| Parent {
                    depth: e.position.depth,
                    eff_ts: e.position.eff_ts,
                })
                .collect(),
        }
        .position()
        .ok_or(Error::Content)?;
        if !acl {
            self.heads.retain(|head| !prev.contains(&head.id.as_str()));
            if !self.parents.contains(&id) {
                self.heads.insert(
                    0,
                    Head {
                        id: id.clone(),
                        depth: position.depth,
                    },
                );
            }
            self.heads.truncate(self.limits.whole("dag.heads") as usize);
            self.parents.extend(prev.into_iter().map(String::from));
        }
        let expires = timer
            .and_then(|secs| expires_ms(sent as f64, at as f64, secs))
            .map(|end| end as i64);
        let sequence = self.order.len() as i64 + 1;
        if let Some(target) = wire["c"]["target"].as_str() {
            self.marks
                .entry(target.into())
                .or_default()
                .push(id.clone());
        }
        self.order.push(id.clone());
        self.bytes += size;
        self.entries.insert(
            id.clone(),
            Entry {
                wire: wire.clone(),
                position,
                arrived: at,
                expires,
                sequence,
            },
        );
        Ok((id, true))
    }

    pub async fn post(&self, device: &Device, id: &str, local: bool) -> Result<Option<PeerPost>> {
        let Some(entry) = self.entries.get(id).filter(|e| e.live()) else {
            return Ok(None);
        };
        let wire = &entry.wire;
        let ev = &wire["ev"];
        let direct = self.contact.is_some();
        if ev[if direct { "type" } else { "t" }] != "msg" {
            return Ok(None);
        }
        let sender = ev[if direct { "sender" } else { "a" }]
            .as_str()
            .ok_or(Error::Content)?;
        let mut content = &wire["c"];
        if direct {
            let ids = self.marks.get(id).map_or(&[][..], Vec::as_slice);
            let marks=ids.iter().map(|mark|{
                let m=&self.entries[mark];
                let e=&m.wire["ev"];
                serde_json::from_value(json!({"id":mark,"sender":e["sender"],"type":e["type"],"ts":e["ts"],"effTs":m.position.eff_ts,"c":m.wire["c"]}))
            }).collect::<std::result::Result<Vec<_>,_>>().map_err(|_|Error::Content)?;
            let state = views::view(&marks, sender, &self.me, false, true);
            if state.redacted {
                return Ok(None);
            }
            if let Some(i) = state.edit {
                content = &self.entries[&ids[i]].wire["c"];
            }
        } else {
            if !content["ch"].as_str().is_some_and(|ch| self.channel(ch)) {
                return Ok(None);
            }
            let history = self
                .query(json!({"op":"history","room":self.info.id,"ik":self.me,"ids":[id]}))
                .await?;
            if history[0] != true {
                return Ok(None);
            }
            let display = self
                .query(json!({"op":"display","room":self.info.id,"me":self.me,"ids":[id]}))
                .await?;
            if !display[0].is_object() || !display[0]["hidden"].is_null() {
                return Ok(None);
            }
            if let Some(mark) = display[0]["edit"]
                .as_str()
                .and_then(|mark| self.entries.get(mark))
            {
                content = &mark.wire["c"];
            }
        }
        Ok(Some(PeerPost {
            id: id.into(),
            author: self.author(sender, device),
            text: content["body"].as_str().unwrap_or_default().into(),
            raw: wire.clone(),
            sequence: entry.sequence,
            expires: entry.expires,
            local,
        }))
    }

    pub async fn history(
        &self,
        device: &Device,
        channel: &str,
        thread: Option<&str>,
        before: Option<i64>,
    ) -> Result<Vec<PeerPost>> {
        if !self.channel(channel) {
            return Err(Error::Peer);
        }
        let mut page = vec![];
        for id in self.order.iter().rev() {
            let entry = &self.entries[id];
            if before.is_some_and(|end| entry.sequence >= end)
                || entry.wire["c"]["thread"].as_str() != thread
                || (self.contact.is_none() && entry.wire["c"]["ch"] != channel)
            {
                continue;
            }
            if let Some(post) = self.post(device, id, false).await? {
                page.push(post);
                if page.len() == 50 {
                    break;
                }
            }
        }
        page.reverse();
        Ok(page)
    }

    pub fn export(&self, rows: &mut Vec<(String, Value, Option<Value>)>) {
        let peer = self.contact.as_ref().and_then(|card| card["ik"].as_str());
        if let Some(card) = &self.contact {
            let contact = json!({
                "ik":card["ik"], "certs":card["certs"], "name":card["name"],
                "state":"mutual", "revocations":card["revs"].as_array().cloned().unwrap_or_default(),
                "host":card["sig_host"],
                "ignored":false, "added":now(), "petname":null, "profile":null,
                "intros":[], "verified":false, "verifiedAt":null, "warning":null,
                "notice":null, "lastSeen":null,
            });
            rows.push(("contacts".into(), contact, None));
        }
        let mut row = json!({
            "id":self.info.id, "kind":if peer.is_some(){"dm"}else{"server"},
            "peer":peer.unwrap_or_default(), "name":self.info.name,
            "heads":self.heads, "count":self.entries.len(), "lastSeq":self.order.len(),
            "maxDepth":self.heads.iter().map(|h|h.depth).max().unwrap_or(0),
            "lastTs":self.entries.values().map(|e|e.position.eff_ts).max().unwrap_or(0),
            "missing":[], "readSeq":0, "unread":0, "pings":0, "full":false,
            "created":self.order.first().map_or_else(now,|id|self.entries[id].arrived),
            "bytes":self.bytes,
        });
        if peer.is_none() {
            // A different device replays the signed ACL before exposing a room.
            row["server"] = Value::Null;
            row["chans"] = json!({});
        }
        rows.push(("rooms".into(), row, None));
        // DMs keep a signed header for a removed post. An edit carries a
        // second copy of its text, even if it arrived before the post.
        let mut stripped = HashSet::new();
        if peer.is_some() {
            for (id, entry) in &self.entries {
                if !entry.live()
                    || entry.expires.is_some()
                    || self.marks.get(id).into_iter().flatten().any(|mark| {
                        let op = &self.entries[mark].wire["ev"];
                        op["type"] == "redact" && op["sender"] == entry.wire["ev"]["sender"]
                    })
                {
                    stripped.insert(id.as_str());
                }
            }
        }
        for id in &self.order {
            let e = &self.entries[id];
            let w = &e.wire;
            let mut row = json!({"id":id,"room":self.info.id,"wire":w,"receivedAt":e.arrived,
                "depth":e.position.depth,"effTs":e.position.eff_ts,"sortKey":e.position.sort_key,
                "seq":e.sequence,"redacted":false,"type":w["ev"]["type"],"sender":w["ev"]["sender"]});
            if peer.is_none() {
                for (k, f) in [
                    ("type", "t"),
                    ("sender", "a"),
                    ("layer", "L"),
                    ("dev", "dev"),
                    ("dseq", "seq"),
                ] {
                    row[k] = w["ev"][f].clone();
                }
                if let Some(ch) = w["c"].get("ch") {
                    row["chan"] = ch.clone();
                }
            }
            for k in ["reply", "thread", "target"] {
                if let Some(v) = w["c"].get(k) {
                    row[k] = v.clone();
                }
            }
            if let Some(end) = e.expires {
                row["disappearAt"] = end.into();
            }
            if stripped.contains(id.as_str())
                || (peer.is_some()
                    && w["ev"]["type"] == "edit"
                    && w["c"]["target"].as_str().is_none_or(|target| {
                        stripped.contains(target) || !self.entries.contains_key(target)
                    }))
            {
                row["redacted"] = true.into();
                row["wire"]["c"] = Value::Null;
            }
            rows.push(("events".into(), row, None));
        }
    }
}
