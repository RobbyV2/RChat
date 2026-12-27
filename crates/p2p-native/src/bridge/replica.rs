//! One verified server replica. A row becomes eligible for a widget only after
//! the shared evaluator admits the event and returns its current display state.
use super::member::{Member, event_key, invalid};
use crate::{EvalPool, local};
use rchat_p2p::{
    acl::{binding::sign_device_cert2, rules::SERVER},
    bridge::View,
    history::{
        dag::{Chain, Insertion, Parent, Position},
        expires_ms,
    },
    host::{Eval, Local},
    proto::{event2, limits},
    server::emit::Plan,
    store::Table,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod forum;
mod onboarding;

struct Entry {
    wire: Value,
    position: Position,
    expires: Option<i64>,
}

impl Entry {
    fn live(&self, now: i64) -> bool {
        self.expires.is_none_or(|t| t > now) && self.wire["c"].is_object()
    }
}

pub struct Replica {
    pub room: String,
    pub view: Option<View>,
    // Imported rooms must reconstruct their ACL before they are available
    // to visitors. Keep paging from the partial frontier across restarts.
    restoring: bool,
    state: Vec<String>,
    pub name: String,
    pub peers: BTreeSet<String>,
    pub frames: Option<Vec<Value>>,
    own_id: String,
    names: HashMap<String, (i64, String)>,
    chain_key: String,
    chain: Option<Chain>,
    rules: Option<Value>,
    events: HashMap<String, Entry>,
    bytes: usize,
    heads: BTreeSet<String>,
    parents: BTreeSet<String>,
    messages: BTreeMap<(String, String), String>,
    docs: Vec<String>,
    limits: limits::Local,
}

fn ids(v: &Value) -> impl Iterator<Item = &str> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str)
}

fn clipped(text: &str, max: usize) -> String {
    let mut left = max;
    text.chars()
        .take_while(|c| {
            let Some(n) = left.checked_sub(c.len_utf16()) else {
                return false;
            };
            left = n;
            true
        })
        .collect()
}

impl Replica {
    pub async fn open(
        member: &Member,
        eval: &EvalPool,
        room: &str,
        limits: limits::Local,
    ) -> Result<Self, Local> {
        let row = member.get(Table::Rooms, room).await?.unwrap_or(Value::Null);
        let chain_key = format!("chain2\n{room}\n{}", member.dk.id());
        let chain = member
            .get(Table::Meta, &chain_key)
            .await?
            .map(serde_json::from_value)
            .transpose()
            .map_err(local)?;
        let mut replica = Self {
            room: room.to_owned(),
            view: None,
            restoring: !row.is_null() && row["verified"] != true,
            state: vec![],
            name: row["name"].as_str().unwrap_or_default().into(),
            peers: ids(&row["peers"]).map(String::from).collect(),
            frames: None,
            own_id: member.dk.id(),
            names: HashMap::new(),
            chain_key,
            chain,
            rules: None,
            events: HashMap::new(),
            bytes: 0,
            heads: BTreeSet::new(),
            parents: BTreeSet::new(),
            messages: BTreeMap::new(),
            docs: Vec::new(),
            limits,
        };
        for mut row in member.events(room).await? {
            let at = row["at"].as_i64().ok_or_else(invalid)?;
            if replica
                .ingest(None, eval, row["w"].take(), at)
                .await?
                .is_none()
            {
                return Err(invalid());
            }
        }
        if !replica.events.is_empty() {
            replica.refresh(eval, &member.ik.id()).await?
        }
        Ok(replica)
    }

    pub fn count(&self) -> usize {
        self.events.len()
    }
    pub fn known(&self, id: &str) -> bool {
        self.events.contains_key(id)
    }
    pub fn wire(&self, id: &str) -> Option<&Value> {
        self.events.get(id).map(|e| &e.wire)
    }

    pub fn record(&self) -> Value {
        json!({"id":self.room,"kind":"server","name":self.name,"peers":self.peers,"verified":!self.restoring})
    }

    pub fn member(&self, ik: &str, dk: &str) -> bool {
        self.view.as_ref().is_some_and(|v| {
            let person = &v.summary["members"][ik];
            person["m"] == "join" && ids(&person["devs"]).any(|d| d == dk)
        })
    }

    pub fn frame_keys(&self, ik: &str, dk: &str) -> Option<Vec<&Value>> {
        let view = self.view.as_ref()?;
        if !view.listed()
            || !self.member(ik, dk)
            || view.summary["members"][ik]["perms"].as_u64()? & u64::from(SERVER) == 0
        {
            return None;
        }
        Some(
            self.frames
                .as_ref()?
                .iter()
                .filter(|link| view.frames().iter().any(|f| f["id"] == link["frame"]))
                .collect(),
        )
    }

    pub fn state(&self) -> Vec<&str> {
        self.state.iter().map(String::as_str).collect()
    }

    pub fn restored(&mut self, tips: &[String]) -> bool {
        if !self.restoring
            || tips.is_empty()
            || !tips
                .iter()
                .all(|id| self.wire(id).is_some_and(|w| w["ev"]["L"] == "a"))
        {
            return false;
        }
        self.restoring = false;
        true
    }

    pub fn heads(&self) -> Vec<&str> {
        self.heads.iter().take(50).map(String::as_str).collect()
    }

    pub(super) fn walk(
        &self,
        from: Vec<String>,
        have: Vec<String>,
        limit: usize,
        now: i64,
    ) -> (Vec<String>, bool) {
        use rchat_p2p::history::dag::{Head, Walk};
        let mut walk = Walk::new(
            from,
            have.into_iter().collect(),
            None,
            self.limits.whole("dag.walk") as usize,
            limit,
            usize::MAX,
        );
        while let Some(id) = walk.request() {
            let Some(e) = self.events.get(&id).filter(|e| e.wire["ev"]["L"] == "c") else {
                continue;
            };
            let prev = ids(&e.wire["ev"]["prev"]).map(String::from).collect();
            walk.visit(
                Head {
                    id,
                    depth: e.position.depth,
                },
                prev,
                e.live(now).then_some(0),
            );
        }
        walk.finish()
    }

    pub(super) async fn permitted(
        &self,
        eval: &EvalPool,
        ik: &str,
        id: &str,
        now: i64,
    ) -> Result<bool, Local> {
        let Some(e) = self.events.get(id) else {
            return Ok(false);
        };
        if e.wire["ev"]["L"] == "a" {
            return Ok(true);
        }
        if !e.live(now) {
            return Ok(false);
        }
        let ch = &e.wire["c"]["ch"];
        let visible = eval
            .run(json!({"op":"viewable","room":self.room,"ik":ik,"chs":[ch]}))
            .await?;
        if visible[0] != true {
            return Ok(false);
        }
        let history = eval
            .run(json!({"op":"history","room":self.room,"ik":ik,"ids":[id]}))
            .await?;
        Ok(history[0] == true)
    }

    pub async fn refresh(&mut self, eval: &EvalPool, me: &str) -> Result<(), Local> {
        self.view = eval
            .bridge_view(&self.room, me, self.limits.clone())
            .await?;
        self.state = self
            .view
            .as_ref()
            .map(|v| {
                ids(&v.summary["heads"])
                    .take(50)
                    .map(String::from)
                    .collect()
            })
            .unwrap_or_default();
        if self.restoring {
            self.view = None;
        }
        if let Some(name) = self.view.as_ref().map(View::name).filter(|n| !n.is_empty()) {
            self.name = name
        }
        Ok(())
    }

    pub async fn ingest(
        &mut self,
        store: Option<&Member>,
        eval: &EvalPool,
        w: Value,
        at: i64,
    ) -> Result<Option<String>, Local> {
        let ev = &w["ev"];
        let genesis = ev["t"] == "genesis";
        let Ok(check) = event2::wire_checks(
            &w,
            (!genesis).then_some(&self.room),
            self.rules.as_ref(),
            true,
        ) else {
            return Ok(None);
        };
        let id = check.id;
        if self.known(&id) {
            return Ok(Some(id));
        }
        if genesis && id != self.room || !genesis && self.rules.is_none() {
            return Ok(None);
        }
        let size = serde_json::to_vec(&w).map_err(local)?.len();
        if self.count() >= self.limits.whole("dag.serverCap") as usize
            || self.bytes + size > self.limits.whole("dag.serverBytes") as usize
        {
            return Ok(None);
        }
        let acl = ev["L"] == "a";
        let result = eval
            .run(json!({"op":if acl{"acl"}else{"content"},"room":self.room,
            "ev":id,"w":w,"now":at,"later":true}))
            .await?;
        let admitted = if acl { &result["out"] } else { &result };
        if admitted["s"] != if acl { "A" } else { "C" } {
            return Ok(None);
        }
        let own = ev["dev"] == self.own_id;
        let prev: Vec<_> = ids(&ev["prev"]).collect();
        let sent = ev["ts"].as_i64().ok_or_else(invalid)?;
        let pos = Insertion {
            id: id.clone(),
            sent,
            received: at,
            own,
            depth: None,
            admission: admitted["rec"]["depth"].as_i64(),
            parent_count: prev.len(),
            parents: prev
                .iter()
                .filter_map(|p| self.events.get(*p))
                .map(|e| Parent {
                    depth: e.position.depth,
                    eff_ts: e.position.eff_ts,
                })
                .collect(),
        }
        .position()
        .ok_or_else(invalid)?;
        let expires = admitted["timer"]
            .as_f64()
            .and_then(|s| expires_ms(sent as f64, at as f64, s))
            .map(|t| t as i64);
        if let Some(member) = store {
            let key = event_key(&self.room, self.count());
            let record = json!({"at":at,"w":w});
            let mut updates = vec![(Table::Meta, key.as_str(), &record)];
            let watermark;
            if own {
                let seq = ev["seq"].as_i64().ok_or_else(invalid)?;
                self.chain = Some(self.chain.take().unwrap_or_default().insert(
                    id.clone(),
                    seq,
                    acl,
                ));
                watermark = json!(self.chain);
                updates.push((Table::Meta, &self.chain_key, &watermark));
            }
            member.save(&updates).await?;
        }
        if genesis {
            self.rules = Some(w["c"]["rules"].clone())
        }
        if !acl {
            for p in prev {
                self.heads.remove(p);
                self.parents.insert(p.into());
            }
            if !self.parents.contains(&id) {
                self.heads.insert(id.clone());
            }
            if matches!(ev["t"].as_str(), Some("onb" | "auto")) {
                self.docs.push(id.clone());
            }
            if matches!(ev["t"].as_str(), Some("msg" | "fcopy"))
                && w["c"]["thread"].is_null()
                && let Some(ch) = w["c"]["ch"].as_str()
            {
                self.messages
                    .insert((ch.into(), pos.sort_key.clone()), id.clone());
            }
        }
        if acl && let Some(ik) = ev["a"].as_str() {
            let profile = &w["c"]["profile"];
            if rchat_p2p::proto::keys::verify_profile(profile, Some(ik))
                && let (Some(updated), Some(name)) =
                    (profile["updated"].as_i64(), profile["name"].as_str())
                && self.names.get(ik).is_none_or(|(at, _)| *at < updated)
            {
                self.names.insert(ik.into(), (updated, name.into()));
            }
        }
        self.bytes += size;
        self.events.insert(
            id.clone(),
            Entry {
                wire: w,
                position: pos,
                expires,
            },
        );
        Ok(Some(id))
    }

    /// The signature, event and local sequence are persisted before a push
    /// leaves the bridge. If the chain needs a marker, send it first.
    pub async fn sign(
        &mut self,
        member: &Member,
        eval: &EvalPool,
        kind: &str,
        body: &Value,
        now: i64,
    ) -> Result<Vec<String>, Local> {
        let ik = member.ik.id();
        let dk = member.dk.id();
        let mut out = vec![];
        let mut t = kind;
        loop {
            let content = t == "msg";
            let side = if content { "c" } else { "a" };
            let raw = eval
                .run(json!({"op":"plan","room":self.room,"q":{"t":t,"L":side,"a":ik,"dev":dk}}))
                .await?;
            let ts = raw["ts"].as_i64().unwrap_or(0).max(now);
            let Ok(plan) = serde_json::from_value::<Plan>(raw) else {
                return Ok(out);
            };
            match plan.action(self.chain.as_ref(), content) {
                "sign" => (),
                "mark" if out.is_empty() => {
                    t = "mark";
                    continue;
                }
                _ => return Ok(out),
            }
            let chain = self.chain.as_ref().map(|c| Chain {
                seq: c.seq,
                aprev: c.aprev.clone(),
                cprev: c.cprev.clone(),
            });
            let fields = plan.fields(
                chain,
                content.then(|| self.heads().into_iter().map(String::from).collect()),
            );
            let value = match t {
                "join" => {
                    let cert = sign_device_cert2(
                        &member.ik,
                        &self.room,
                        &ik,
                        &dk,
                        fields.iprev.as_deref().unwrap_or(""),
                    );
                    json!({"idb":{"ik":ik,"dcert":cert},"profile":member.hello["profile"],"cert":member.hello["cert"]})
                }
                "mark" => json!({}),
                _ => body.clone(),
            };
            let Some((_, wire)) = event2::build_event2(
                &member.ik,
                &member.dk,
                Some(&self.room),
                t,
                side,
                &value,
                &fields,
                ts,
                self.rules.as_ref(),
            ) else {
                return Ok(out);
            };
            let Some(id) = self.ingest(Some(member), eval, wire, now).await? else {
                return Ok(out);
            };
            out.push(id);
            if !content {
                self.refresh(eval, &ik).await?
            }
            if t == kind {
                return Ok(out);
            }
            t = kind;
        }
    }

    async fn shown(&self, eval: &EvalPool, id: &str, now: i64) -> Result<Option<Value>, Local> {
        let Some(e) = self.events.get(id).filter(|e| e.live(now)) else {
            return Ok(None);
        };
        let result = eval
            .run(json!({"op":"display","room":self.room,"ids":[id]}))
            .await?;
        let shown = &result[0];
        if !shown.is_object() || !shown["hidden"].is_null() {
            return Ok(None);
        }
        if !matches!(e.wire["ev"]["t"].as_str(), Some("msg" | "fcopy"))
            || !e.wire["c"]["thread"].is_null()
        {
            return Ok(None);
        }
        Ok(self.display_message(id, e, shown))
    }

    fn display_message(&self, id: &str, e: &Entry, shown: &Value) -> Option<Value> {
        let wire = &e.wire;
        let c = &wire["c"];
        let edit = shown["edit"].as_str().and_then(|k| self.wire(k));
        if shown["edit"].is_string() && edit.is_none() {
            return None;
        }
        let body = edit.map(|w| &w["c"]["body"]).unwrap_or_else(|| {
            if c["fwd"].is_object() {
                &c["fwd"]["body"]
            } else {
                &c["body"]
            }
        });
        let author = if let Some(g) = shown["guest"].as_str() {
            json!({"id":format!("guest:{g}"),"name":format!("Guest {}",clipped(g,4)),"hook":false,"guest":true})
        } else if let Some(hook) = shown["hook"]["id"].as_str() {
            json!({"id":format!("hook:{hook}"),"name":shown["hook"]["name"],"hook":true})
        } else if shown["follow"].is_object() {
            json!({"id":shown["follow"]["author"],"name":shown["follow"]["name"],"hook":false})
        } else {
            let ik = wire["ev"]["a"].as_str().unwrap_or_default();
            json!({"id":ik,"name":self.name_of(ik),"hook":false})
        };
        let mut message = json!({"id":id,"author":author,"content":clipped(body.as_str().unwrap_or_default(),16384),
            "created_at":e.position.eff_ts/1000,"edited_at":edit.and_then(|w|w["ev"]["ts"].as_i64()).map(|t|t/1000),"reply_to":null});
        if let Some(end) = e.expires {
            message["expires_at"] = json!(end / 1000)
        }
        Some(message)
    }

    pub fn name_of(&self, ik: &str) -> String {
        let profile = self
            .view
            .as_ref()
            .map(|v| &v.summary["members"][ik]["profile"]);
        let name = profile.and_then(|p| p["nick"].as_str().or_else(|| p["name"].as_str()));
        name.or_else(|| self.names.get(ik).map(|(_, name)| name.as_str()))
            .map(|s| clipped(s, 100))
            .unwrap_or_else(|| clipped(ik, 8))
    }

    pub async fn message(
        &self,
        eval: &EvalPool,
        id: &str,
        now: i64,
    ) -> Result<Option<Value>, Local> {
        let Some(mut msg) = self.shown(eval, id, now).await? else {
            return Ok(None);
        };
        let content = &self.events[id].wire["c"];
        if let Some(reply) = content["reply"].as_str() {
            let target = if self
                .wire(reply)
                .is_some_and(|w| w["c"]["ch"] == content["ch"])
                && self
                    .view
                    .as_ref()
                    .and_then(|v| v.page(content["ch"].as_str()?, None))
                    == Some(true)
            {
                self.shown(eval, reply, now).await?
            } else {
                None
            };
            msg["reply_to"] = json!({"id":reply,"author":target.as_ref().map(|t|&t["author"]["name"]),
                "content":target.as_ref().and_then(|t|t["content"].as_str()).map(|b|clipped(&b.split_whitespace().collect::<Vec<_>>().join(" "),300))});
        }
        Ok(Some(msg))
    }

    pub async fn page(
        &self,
        eval: &EvalPool,
        ch: &str,
        frame: Option<&str>,
        before: Option<&str>,
        now: i64,
    ) -> Result<Option<Value>, Local> {
        let Some(history) = self.view.as_ref().and_then(|v| v.page(ch, frame)) else {
            return Ok(None);
        };
        let mut messages = vec![];
        let mut oldest = None;
        let mut more = false;
        if history {
            let end = (ch.to_owned(), before.unwrap_or("\u{10ffff}").to_owned());
            for ((_, key), id) in self
                .messages
                .range((ch.to_owned(), String::new())..end)
                .rev()
            {
                if let Some(m) = self.message(eval, id, now).await? {
                    if messages.len() == 50 {
                        more = true;
                        break;
                    }
                    oldest = Some(key);
                    messages.push(m);
                }
            }
        }
        messages.reverse();
        Ok(Some(
            json!({"messages":messages,"next":if more {oldest}else{None}}),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn browser_room_replays_in_order_and_a_ban_takes_effect_after_restarting() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../../assets/p2p/rooms.json")).unwrap();
        let requests: Vec<_> = fixture["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["suite"] == "bridge_rooms")
            .unwrap()["requests"]
            .as_array()
            .unwrap()
            .iter()
            .map(|pair| &pair[0])
            .filter(|q| q["op"] == "acl")
            .collect();
        let room = requests[0]["room"].as_str().unwrap();
        let owner = requests[0]["w"]["ev"]["a"].as_str().unwrap();
        let device = requests[0]["w"]["ev"]["dev"].as_str().unwrap();
        let me = requests[6]["w"]["ev"]["a"].as_str().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let member = Member::open(dir.path()).await.unwrap();
        let limits = limits::registry().local([]);
        let hint = format!("summ\n{room}\n{owner}");
        member
            .save(&[
                (Table::Rooms, room, &json!({"id":room,"kind":"server"})),
                (Table::Meta, &hint, &json!({"devs":[device]})),
            ])
            .await
            .unwrap();
        for restart in [false, true] {
            let eval = EvalPool::new(&limits).unwrap();
            let mut r = Replica::open(&member, &eval, room, limits.clone())
                .await
                .unwrap();
            if !restart {
                let mut tampered = requests[0]["w"].clone();
                tampered["c"]["name"] = json!("changed in transit");
                assert!(
                    r.ingest(Some(&member), &eval, tampered, 1700000000150)
                        .await
                        .unwrap()
                        .is_none()
                );
                for q in &requests[..7] {
                    let id = r
                        .ingest(
                            Some(&member),
                            &eval,
                            q["w"].clone(),
                            q["now"].as_i64().unwrap(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(id, q["ev"]);
                }
            }
            r.refresh(&eval, me).await.unwrap();
            assert!(r.view.is_none());
            assert!(!r.state().is_empty());
            assert!(!r.restored(&[]));
            assert!(!r.restored(&[requests[7]["ev"].as_str().unwrap().into()]));
            assert!(r.restored(&[requests[6]["ev"].as_str().unwrap().into()]));
            r.refresh(&eval, me).await.unwrap();
            assert!(r.view.as_ref().unwrap().listed());
            let public = r.view.as_ref().unwrap().public().unwrap();
            assert_eq!(public["channels"][0]["name"], "general");
            assert_eq!(public["members"], 1);
            assert_eq!(public["channels"][0]["send"], false);
            assert_eq!(r.name, "Book club");
            assert_eq!(r.name_of(owner), "Owner");
            assert_eq!(r.count(), 7);
            r.frames = Some(vec![]);
            assert_eq!(r.frame_keys(owner, device), Some(vec![]));
            assert!(r.frame_keys(me, device).is_none());
            if restart {
                let ban = requests[7];
                r.ingest(
                    Some(&member),
                    &eval,
                    ban["w"].clone(),
                    ban["now"].as_i64().unwrap(),
                )
                .await
                .unwrap()
                .unwrap();
                r.refresh(&eval, me).await.unwrap();
                assert!(!r.view.as_ref().unwrap().joined());
                assert!(r.frame_keys(owner, device).is_none());
                member.forget(room, r.count(), &json!([])).await.unwrap();
                assert!(member.events(room).await.unwrap().is_empty());
                assert!(member.hints(room).await.unwrap().is_empty());
            }
        }
    }
}
