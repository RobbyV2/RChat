use crate::{
    acl::{
        room::AclRoom,
        rules,
        switches::{RoomSwitches, resolved_choices},
    },
    proto::{
        bytes::bytes_of,
        limits,
        registers::{frame_of, guest_mod_of, is_guest_id, parse_visitors},
    },
};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub struct View {
    pub summary: Value,
    me: String,
    visitors: Value,
    // Channel visibility is computed on the evaluator thread, from the same
    // facts as member reads. Private read links also need bridge-only channels.
    channels: Vec<Channel>,
    frames: Vec<Value>,
}

struct Channel {
    shown: Value,
    visible: bool,
}

fn text(v: &Value, max: usize) -> Option<String> {
    let s = v.as_str()?;
    (!s.trim().is_empty()).then(|| s.chars().take(max).collect())
}

impl View {
    pub fn evaluated(room: &mut AclRoom, me: &str, limits: &limits::Local) -> Option<Self> {
        if room.r.acl.ix.genesis.is_none() || room.r.unknown_rules.is_some() {
            return None;
        }
        let sum = room.summary();
        let state = room.r.state();
        let facts = state.facts(&room.r.acl.ix);
        let history = sum["settings"]
            .get("history")
            .is_some_and(|h| h != "shared");
        let visitors = parse_visitors(&sum["visitors"]);
        let choices = resolved_choices(sum["features"].as_object());
        let voice = visitors["voice"] == true
            && RoomSwitches::of(choices.as_ref(), None, false)
                .off_parts(&["calls"])
                .is_none();
        let mut channels = vec![];
        for (id, c) in sum["channels"].as_object()? {
            let kind = c["kind"].as_str().unwrap_or("text");
            if !matches!(kind, "text" | "forum" | "voice")
                || bytes_of::<8>(id).is_none()
                || c["gone"] == true
                || !rules::can_view(&*facts, me, id, None)
            {
                continue;
            }
            let Some(name) = text(&c["name"], limits.whole("display.name") as usize) else {
                continue;
            };
            let topic =
                text(&c["topic"], limits.whole("display.topic") as usize).unwrap_or_default();
            let mut shown = json!({"id":id,"name":name,"kind":kind,"topic":topic,"sensitive":c["sensitive"]==true,"history":false,"send":false});
            if kind == "voice" {
                let (connect, speak) = rules::visitor_voice(&*facts, id);
                shown["connect"] = json!(voice && connect);
                shown["speak"] = json!(voice && speak);
            } else {
                shown["history"] = json!(
                    rules::visitor_reads_history(&*facts, id, history)
                        && rules::reads_history(&*facts, me, id, history, None)
                );
                shown["send"] = json!(
                    kind == "text"
                        && visitors["chat"] == true
                        && rules::visitor_sends(&*facts, id)
                        && rules::can_send(&*facts, me, id, None)
                );
                if c["disappear_seconds"]
                    .as_f64()
                    .is_some_and(rchat_content::timers::is_timer)
                {
                    shown["disappear_seconds"] = c["disappear_seconds"].clone();
                }
            }
            let visible =
                rules::visitor_sees(&*facts, id) && (kind != "voice" || visitors["voice"] == true);
            channels.push(Channel { shown, visible });
        }
        channels.sort_by_key(|c| {
            let id = c.shown["id"].as_str().unwrap();
            (
                sum["channels"][id]["pos"].as_i64().unwrap_or(0),
                id.to_owned(),
            )
        });
        Some(Self::new(sum, me, channels))
    }

    fn new(summary: Value, me: &str, channels: Vec<Channel>) -> Self {
        let visitors = parse_visitors(&summary["visitors"]);
        let mut frames: Vec<_> = summary["frames"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(|v| frame_of(v.as_object()?))
            .collect();
        frames.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        Self {
            summary,
            me: me.into(),
            visitors,
            channels,
            frames,
        }
    }

    pub fn joined(&self) -> bool {
        self.summary["members"][&self.me]["m"] == "join"
    }

    pub fn listed(&self) -> bool {
        self.joined()
            && self.visitors["bridges"]
                .as_array()
                .is_some_and(|l| l.iter().any(|v| v == &self.me))
    }

    pub fn name(&self) -> String {
        text(
            &self.summary["settings"]["name"],
            rchat_place::listing::NAME_MAX,
        )
        .unwrap_or_default()
    }

    pub fn fact(&self, room: &str) -> Value {
        let on = self.listed();
        json!({"room":room,"name":self.name(),"read":on && self.visitors["read"]==true,
            "chat":on && self.visitors["chat"]==true,"voice":on && self.visitors["voice"]==true})
    }

    pub fn frames(&self) -> &[Value] {
        if self.listed() { &self.frames } else { &[] }
    }

    pub fn open(&self) -> bool {
        self.listed() && self.visitors["read"] == true
    }

    pub fn public(&self) -> Option<Value> {
        if !self.open() {
            return None;
        }
        let color = self.summary["settings"]["color"]
            .as_u64()
            .filter(|&c| c <= 0xffffff);
        let count = self.summary["members"]
            .as_object()?
            .values()
            .filter(|v| v["m"] == "join")
            .count()
            .saturating_sub(1);
        let members = (self.visitors["members"] == true).then_some(count);
        let channels: Vec<_> = self
            .channels
            .iter()
            .filter(|c| c.visible && c.shown["kind"] != "forum")
            .map(|c| &c.shown)
            .collect();
        Some(json!({"name":self.name(),"color":color,"members":members,"channels":channels}))
    }

    pub fn channel(&self, ch: &str) -> Option<&Value> {
        self.channels
            .iter()
            .find(|c| c.visible && c.shown["id"] == ch && c.shown["kind"] != "forum" && self.open())
            .map(|c| &c.shown)
    }

    pub fn frame(&self, id: &str) -> Option<Value> {
        let f = self
            .frames()
            .iter()
            .find(|f| f["id"] == id && f["on"] == true)?;
        let c = self.channels.iter().find(|c| c.shown["id"] == f["ch"])?;
        let voice = c.shown["kind"] == "voice";
        let forum = c.shown["kind"] == "forum";
        let seen = self.open() && c.visible;
        let allowed = match f["mode"].as_str()? {
            "read_link" => !voice,
            "voice" => voice && seen,
            "public_read" | "public_chat" => !voice && seen,
            _ => false,
        };
        allowed.then(|| {
            json!({"ch":f["ch"],"name":c.shown["name"],"kind":c.shown["kind"],
            "sensitive":c.shown["sensitive"],"mode":f["mode"],"composer":!forum && f["composer"] == true,
            "send":if voice {&c.shown["connect"]} else {&c.shown["send"]}})
        })
    }

    /// The bridge member whose history bounds a forum frame, and whether the viewer
    /// may read it. A read link never grants access to another channel or plain chat.
    pub fn forum(&self, id: &str, ch: &str) -> Option<(&str, bool)> {
        let frame = self.frame(id)?;
        if frame["ch"] != ch || frame["kind"] != "forum" {
            return None;
        }
        let channel = self.channels.iter().find(|c| c.shown["id"] == ch)?;
        Some((
            &self.me,
            frame["mode"] == "read_link" || channel.shown["history"] == true,
        ))
    }

    /// None denies the request. A live-only channel gives a successful empty page.
    pub fn page(&self, ch: &str, frame: Option<&str>) -> Option<bool> {
        if let Some(id) = frame {
            let f = self.frame(id)?;
            if f["ch"] != ch || f["kind"] != "text" {
                return None;
            }
            if f["mode"] == "read_link" {
                return Some(true);
            }
        }
        let c = self.channel(ch)?;
        (c["kind"] == "text").then(|| c["history"] == true)
    }

    fn moderation(&self, g: &str, field: &str, now: i64) -> Option<i64> {
        let m = guest_mod_of(self.summary["guestMods"][g].as_object()?)?;
        if m["g"] != g {
            return None;
        }
        m[field].as_i64().filter(|&t| t > now)
    }

    pub fn moderated(&self, voice: bool, now: i64) -> Vec<Value> {
        if !self.listed() {
            return vec![];
        }
        let mut rows: Vec<_> = self.summary["guestMods"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.keys())
            .filter_map(|g| {
                let mut row = json!({"g":g});
                if voice {
                    let out = self.moderation(g, "voice_until", now);
                    let muted = self.moderation(g, "muted_until", now);
                    if out.is_none() && muted.is_none() {
                        return None;
                    }
                    if let Some(t) = out {
                        row["out"] = json!(t / 1000)
                    }
                    if let Some(t) = muted {
                        row["muted"] = json!(t / 1000)
                    }
                } else {
                    row["until"] = json!(seconds(self.moderation(g, "chat_until", now)?));
                }
                Some(row)
            })
            .collect();
        rows.sort_by(|a, b| a["g"].as_str().cmp(&b["g"].as_str()));
        if voice {
            rows.truncate(100)
        }
        rows
    }

    pub fn voice(&self, ch: &str, g: &str, now: i64) -> Option<bool> {
        let channel = self.channel(ch)?;
        if channel["connect"] != true
            || !is_guest_id(Some(&json!(g)))
            || self.moderation(g, "voice_until", now).is_some()
        {
            return None;
        }
        Some(channel["speak"] == true && self.moderation(g, "muted_until", now).is_none())
    }
}

fn seconds(ms: i64) -> i64 {
    ms.saturating_add(999) / 1000
}

#[derive(Default)]
pub struct Posts(BTreeMap<(String, String, String), i64>);

#[derive(Debug, PartialEq)]
pub enum Post {
    Denied,
    Refused(Value),
    Send(Value),
}

impl Posts {
    /// A bridge signs under one device. Reserve the guest's slow-mode slot
    /// before signing and release it on failure.
    pub fn reserve(&mut self, view: &View, ask: &Value, now: i64) -> Post {
        let (Some(room), Some(ch), Some(body), Some(g)) = (
            ask["room"].as_str(),
            ask["ch"].as_str(),
            ask["body"].as_str(),
            ask["g"].as_str(),
        ) else {
            return Post::Denied;
        };
        if !view.channel(ch).is_some_and(|c| c["send"] == true)
            || !is_guest_id(ask.get("g"))
            || body.trim().is_empty()
            || body.encode_utf16().count() > 16_384
        {
            return Post::Denied;
        }
        if let Some(t) = view.moderation(g, "chat_until", now) {
            return Post::Refused(json!({"refused":"paused","until":seconds(t)}));
        }
        let key = (room.to_owned(), ch.to_owned(), g.to_owned());
        let slow = view.summary["channels"][ch]["slow"].as_i64().unwrap_or(0);
        if let Some(last) = self.0.get(&key)
            && slow > 0
        {
            let until = last.saturating_add(slow.saturating_mul(1000));
            if until > now {
                return Post::Refused(json!({"refused":"slow","until":seconds(until)}));
            }
        }
        if self.0.len() >= 10_000 {
            self.0.retain(|_, at| now.saturating_sub(*at) <= 3_600_000);
            if self.0.len() >= 10_000 && !self.0.contains_key(&key) {
                return Post::Denied;
            }
        }
        let mut msg = json!({"ch":ch,"body":body,"g":g});
        if let Some(reply) = ask["reply"].as_str().filter(|s| !s.is_empty()) {
            if bytes_of::<32>(reply).is_none() {
                return Post::Denied;
            }
            msg["reply"] = json!(reply);
        }
        self.0.insert(key, now);
        Post::Send(msg)
    }

    pub fn release(&mut self, ask: &Value) {
        if let (Some(room), Some(ch), Some(g)) =
            (ask["room"].as_str(), ask["ch"].as_str(), ask["g"].as_str())
        {
            self.0.remove(&(room.into(), ch.into(), g.into()));
        }
    }
}

#[cfg(test)]
pub(super) fn fixture(me: &str, listed: bool, read: bool) -> View {
    let frame = |id: &str, ch: &str, mode: &str| json!({"id":id,"ch":ch,"mode":mode,"on":true,"composer":true,"origins":["https://example.org"],"rev":1});
    let bridges = if listed { vec![me] } else { vec![] };
    let sum = json!({
        "members":{(me):{"m":"join","code":"issuer","joinTs":25},"issuer":{"m":"join","perms":super::SERVER}},
        "settings":{"name":"Book club","color":42},
        "channels":{"chat":{"slow":10}},
        "frames":{"private":frame("private","secret","read_link"),"bad":frame("bad","secret","public_chat"),"public":frame("public","chat","public_read"),
            "forum":frame("forum","questions","public_read"),"faq":frame("faq","questions","read_link")},
        "visitors":{"bridges":bridges,"read":read,"chat":true,"voice":true}
    });
    let channels = vec![
        Channel {
            shown: json!({"id":"questions","kind":"forum","send":false,"history":false}),
            visible: true,
        },
        Channel {
            shown: json!({"id":"chat","kind":"text","send":true,"history":false}),
            visible: true,
        },
        Channel {
            shown: json!({"id":"voice","kind":"voice","connect":true,"speak":true}),
            visible: true,
        },
        Channel {
            shown: json!({"id":"secret","kind":"text","send":false,"history":true}),
            visible: false,
        },
    ];
    View::new(sum, me, channels)
}
