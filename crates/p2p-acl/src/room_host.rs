//! The rooms a host keeps and the requests it serves: one JSON request in, one JSON reply out.
//! The page (or its worker) sends the account's evaluator limits first; each room is made with
//! them.

use serde_json::{Value, json};

use crate::js::{self, Id};
use crate::limits::EvalLimits;
use crate::reach::Map;
use crate::room::{AclItem, AclRoom, PlanReq, RoomOpts};
use crate::wire::content_event_of;

/// The rooms of one host, by server id.
#[derive(Default)]
pub struct Rooms {
    pub rooms: Map<Id, AclRoom>,
    pub opts: RoomOpts,
}

fn s<'a>(m: &'a Value, k: &str) -> Result<&'a str, String> {
    m.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("request field {k}"))
}

fn ids(v: Option<&Value>) -> Vec<Id> {
    v.and_then(Value::as_array)
        .map(|l| l.iter().filter_map(|x| x.as_str().map(js::id)).collect())
        .unwrap_or_default()
}

fn num(m: &Value, k: &str) -> f64 {
    match m.get(k) {
        Some(Value::String(t)) if t == "Infinity" => f64::INFINITY,
        Some(v) => v.as_f64().unwrap_or(f64::NAN),
        None => f64::NAN,
    }
}

fn bools(l: Vec<bool>) -> Value {
    Value::Array(l.into_iter().map(Value::Bool).collect())
}

fn ids_json(l: &[Id]) -> Value {
    Value::Array(l.iter().map(|x| json!(&**x)).collect())
}

fn strings(v: Option<&Value>) -> Map<String, String> {
    v.and_then(Value::as_object)
        .map(|o| {
            o.iter()
                .filter_map(|(k, x)| x.as_str().map(|x| (k.clone(), x.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// The account's evaluator limits as the page sends them (`{acl: {...}, cache: {...}}`, the
/// device limits' names), fitted to their ranges; the rest at their defaults.
pub fn limits_of(v: &Value) -> EvalLimits {
    let mut named: Vec<(String, f64)> = Vec::new();
    for group in ["acl", "cache"] {
        for (k, x) in v
            .get(group)
            .and_then(Value::as_object)
            .into_iter()
            .flatten()
        {
            if let Some(n) = x.as_f64() {
                named.push((format!("{group}.{k}"), n));
            }
        }
    }
    let local =
        rchat_p2p_proto::limits::registry().local(named.iter().map(|(k, n)| (k.as_str(), *n)));
    EvalLimits::of(&local)
}

impl Rooms {
    fn room(&mut self, room: &str) -> &mut AclRoom {
        if !self.rooms.contains_key(room) {
            self.rooms
                .insert(js::id(room), AclRoom::new(room, self.opts.clone()));
        }
        self.rooms.get_mut(room).expect("made")
    }

    /// Sets the account's evaluator limits, for every room made after it.
    pub fn set_local(&mut self, local: EvalLimits) {
        self.opts.local = Some(local);
    }

    /// One request against the rooms; its reply.
    pub fn run(&mut self, m: &Value) -> Result<Value, String> {
        let op = s(m, "op")?;
        let room = m.get("room").and_then(Value::as_str).unwrap_or("");
        Ok(match op {
            "load" => {
                let mut r = AclRoom::new(room, self.opts.clone());
                let items: Vec<AclItem> = m["acl"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|it| AclItem {
                        id: js::id(it["id"].as_str().unwrap_or("")),
                        w: it["w"].clone(),
                        rec: it.get("rec").cloned(),
                        hdr: it.get("hdr") == Some(&json!(true)),
                    })
                    .collect();
                let contents = m["contents"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(content_event_of)
                    .collect();
                let check: Vec<(Id, Value)> = m
                    .get("check")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .map(|c| (js::id(c["id"].as_str().unwrap_or("")), c["w"].clone()))
                    .collect();
                let (out, adopted) = r.restore(
                    &items,
                    contents,
                    &check,
                    &ids(m.get("bodiless")),
                    &ids(m.get("evicted")),
                    m.get("ev"),
                );
                let mut v = out.json();
                v["adopted"] = json!(adopted);
                v["delta"] = r.delta().unwrap_or(Value::Null);
                self.rooms.insert(js::id(room), r);
                v
            }
            "evalOut" => self
                .rooms
                .get_mut(room)
                .and_then(AclRoom::eval_out)
                .unwrap_or(Value::Null),
            "check" => match self.rooms.get(room) {
                Some(r) => {
                    Value::Array(r.check_wires(m["raws"].as_array().map_or(&[][..], Vec::as_slice)))
                }
                None => Value::Null,
            },
            "acl" => {
                let r = self.room(room);
                let out = r.receive_acl(s(m, "ev")?, &m["w"], num(m, "now"));
                let later = m.get("later") == Some(&json!(true));
                let moved = !later && matches!(out.s(), 'A' | 'U');
                let delta = match moved {
                    true => r.delta().unwrap_or(Value::Null),
                    false => Value::Null,
                };
                json!({ "out": out.json(), "delta": delta })
            }
            "delta" => self
                .rooms
                .get_mut(room)
                .and_then(AclRoom::delta)
                .unwrap_or(Value::Null),
            "content" => {
                let r = self.room(room);
                r.receive_content(s(m, "ev")?, &m["w"], num(m, "now"))
                    .json()
            }
            "plan" => {
                let q = &m["q"];
                let req = PlanReq {
                    t: q["t"].as_str().unwrap_or("").into(),
                    l: q["L"]
                        .as_str()
                        .and_then(|l| l.chars().next())
                        .unwrap_or('a'),
                    a: q["a"].as_str().unwrap_or("").into(),
                    dev: q["dev"].as_str().unwrap_or("").into(),
                    to: q.get("to").and_then(Value::as_str).map(str::to_string),
                    ap: q.get("ap").map(|a| ids(Some(a))),
                };
                self.room(room).plan(&req)
            }
            "followReports" => {
                let versions = strings(m.get("versions"));
                self.room(room).follow_reports(&versions)
            }
            "stageAuthority" => {
                let r = self.room(room);
                let rows = m["records"].as_array().ok_or("expected stage records")?;
                Value::Array(
                    rows.iter()
                        .map(|row| json!(r.stage_authority(&content_event_of(row))))
                        .collect(),
                )
            }
            "display" => {
                let me = m.get("me").and_then(Value::as_str);
                Value::Array(self.room(room).display(&ids(m.get("ids")), me))
            }
            "history" => {
                let ik = s(m, "ik")?.to_string();
                bools(self.room(room).history(&ik, &ids(m.get("ids"))))
            }
            "diff" => {
                let limit = m["limit"].as_f64().unwrap_or(0.0).max(0.0) as usize;
                ids_json(
                    &self
                        .room(room)
                        .acl_diff(&ids(m.get("from")), &ids(m.get("have")), limit),
                )
            }
            "drops" => {
                let r = self.room(room);
                let mut d = r.drops(m.get("mine").and_then(Value::as_str));
                let moved = d["acl"].as_array().is_some_and(|l| !l.is_empty());
                d["delta"] = match moved {
                    true => r.delta().unwrap_or(Value::Null),
                    false => Value::Null,
                };
                d
            }
            "proofs" => {
                let devs = m.get("devs").map(|d| ids(Some(d)));
                Value::Array(self.room(room).proofs(
                    s(m, "a")?,
                    s(m, "dev")?,
                    s(m, "ikh")?,
                    devs.as_deref(),
                ))
            }
            "purgeable" => {
                let only = m.get("only").map(|o| ids(Some(o)));
                self.room(room).purgeable(only.as_deref())
            }
            "wanted" => ids_json(&self.room(room).wanted()),
            "bodies" => {
                let have = m.get("have") == Some(&json!(true));
                let evicted = m.get("evicted") == Some(&json!(true));
                self.room(room).bodies(&ids(m.get("ids")), have, evicted);
                Value::Null
            }
            "acks" => ids_json(&self.room(room).acks(s(m, "me")?)),
            "unhold" => {
                self.room(room).unhold(&ids(m.get("ids")));
                Value::Null
            }
            "restorable" => {
                let viewed = m.get("viewed") == Some(&json!(true));
                bools(self.room(room).restorable(&ids(m.get("ids")), viewed))
            }
            "viewable" => {
                let chs: Vec<Option<String>> = m["chs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|c| c.as_str().map(str::to_string))
                    .collect();
                bools(self.room(room).viewable(s(m, "ik")?, &chs))
            }
            "last" => json!(self.room(room).last_sent(s(m, "a")?, s(m, "ch")?)),
            "reapply" => {
                let me = s(m, "me")?.to_string();
                let exclude = ids(m.get("exclude"));
                let mut own = self.room(room).reapply(&me, &exclude);
                let from_room = m.get("from").and_then(|f| f["room"].as_str()).map(js::id);
                let from_up = m
                    .get("from")
                    .and_then(|f| f["up"].as_str())
                    .map(str::to_string);
                if let (Some(fr), Some(up)) = (from_room, from_up)
                    && let Some(old) = self.rooms.get(&fr)
                {
                    let list = old.outside(&me, &up, &exclude);
                    own.extend(self.room(room).admissible(&me, &list));
                }
                Value::Array(own)
            }
            "counted" => bools(self.room(room).counted(&ids(m.get("ids")))),
            "stopped" => bools(self.room(room).stopped(&ids(m.get("ids")))),
            "carried" => self.room(room).carried(s(m, "up")?).unwrap_or(Value::Null),
            "disown" => {
                let own = m.get("own").and_then(Value::as_f64).unwrap_or(-1.0) as i64;
                let witnesses = ids(m.get("witnesses"));
                self.room(room)
                    .disown(s(m, "ik")?, s(m, "dk")?, &witnesses, own)
            }
            "checkpoint" => {
                let sigs = strings(m.get("sigs"));
                self.rooms
                    .get_mut(room)
                    .and_then(|r| r.checkpoint_form(&sigs))
                    .unwrap_or(Value::Null)
            }
            "adopt" => {
                let mut r = AclRoom::new(room, self.opts.clone());
                let mut why = r.adopt_checkpoint(&m["t"]);
                if why.is_none()
                    && let Some(cur) = self.rooms.get(room)
                    && !cur.replaceable_by(&r)
                {
                    why = Some(crate::checkpoint::CpRefusal::Shape);
                }
                match why {
                    Some(why) => json!({ "why": why.as_str(), "ids": null, "delta": null }),
                    None => {
                        let adopted = ids_json(&r.r.order);
                        let delta = r.delta().unwrap_or(Value::Null);
                        self.rooms.insert(js::id(room), r);
                        json!({ "why": null, "ids": adopted, "delta": delta })
                    }
                }
            }
            "verifyStep" => {
                let budget = m["budget"].as_f64().unwrap_or(0.0).max(0.0) as usize;
                match self.rooms.get_mut(room) {
                    None => json!({ "done": null, "state": null, "delta": null }),
                    Some(r) => {
                        let done = r.verify_step(num(m, "now"), budget);
                        let delta = match done.is_some() {
                            true => r.delta().unwrap_or(Value::Null),
                            false => Value::Null,
                        };
                        json!({
                            "done": done.unwrap_or(Value::Null),
                            "state": r.verify_state().unwrap_or(Value::Null),
                            "delta": delta,
                        })
                    }
                }
            }
            "drop" => {
                self.rooms.shift_remove(room);
                Value::Null
            }
            "sets" => match self.rooms.get(room) {
                Some(r) => r.sets(),
                None => Value::Null,
            },
            "local" => {
                self.set_local(limits_of(&m["local"]));
                Value::Null
            }
            _ => return Err(format!("unknown request {op}")),
        })
    }
}
