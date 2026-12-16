//! A room's current evaluation as stored next to its events, so a reload takes it instead of
//! evaluating again: the decisions of the stratum loop and the fork points, for the events of the
//! room in admission order. It is taken only for the same evaluator (`impl`), the same events and
//! records (`digest`, `n`) and after the restore's own sample check; anything else is worked out
//! again and stored over it.

use rchat_crypto::hash::sha256;
use rchat_p2p_proto::bytes::b64u;
use serde_json::{Value, json};

use crate::equivocation::Mark;
use crate::js::{self, Id};
use crate::rules::Rank;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedEval {
    pub f: Vec<(Id, i64)>,
    pub fi: Vec<(Id, i64)>,
    pub rf: Vec<Id>,
    pub pc: Vec<Id>,
    /// Bitsets over the index.
    pub x: Vec<u32>,
    pub tail: Vec<u32>,
    pub tail_by: Vec<(usize, Vec<usize>)>,
    pub marks: Vec<Mark>,
    /// The events whose cut ordinal isn't -1 or whose effective ordinal isn't -2, with their
    /// ranks.
    pub cut: Vec<(usize, i64, Option<Rank>)>,
    pub eff: Vec<(usize, i64, Option<Rank>)>,
    pub high_target: Vec<(Id, Vec<usize>)>,
    pub high_role: Vec<(Id, Vec<usize>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StoredEval {
    pub room: String,
    pub imp: i64,
    pub digest: String,
    pub n: usize,
    pub ev: SavedEval,
}

pub fn eval_key(room: &str) -> String {
    format!("eval:{room}")
}

/// The indexed events of a room in admission order, and the headers held.
pub fn digest_of(ids: &[Id], headers: &[Id]) -> String {
    let mut text = String::new();
    for id in ids {
        text.push_str(id);
        text.push('\n');
    }
    let mut h: Vec<&Id> = headers.iter().collect();
    h.sort_by(|a, b| js::cmp(a, b));
    for id in h {
        text.push_str("h:");
        text.push_str(id);
        text.push('\n');
    }
    b64u(&sha256(text.as_bytes()))
}

fn rank_json(r: &Option<Rank>) -> Value {
    match r {
        None => Value::Null,
        Some(Rank(p, t)) => json!([num(*p), &**t]),
    }
}

/// Infinite rank positions as stored: ±2^53, which no position (a safe integer) can be.
const BIG: f64 = 9_007_199_254_740_992.0;

/// A rank position as stored, infinities as ±2^53.
fn num(p: f64) -> Value {
    if p == f64::INFINITY {
        json!(BIG as i64)
    } else if p == f64::NEG_INFINITY {
        json!(-BIG as i64)
    } else if p.fract() == 0.0 && p.abs() < 9e15 {
        json!(p as i64)
    } else {
        serde_json::Number::from_f64(p).map_or(Value::Null, Value::Number)
    }
}

impl SavedEval {
    pub fn to_json(&self) -> Value {
        let pairs =
            |l: &[(Id, i64)]| -> Value { l.iter().map(|(k, v)| json!([&**k, v])).collect() };
        let lists =
            |l: &[(Id, Vec<usize>)]| -> Value { l.iter().map(|(k, v)| json!([&**k, v])).collect() };
        let decided = |l: &[(usize, i64, Option<Rank>)]| -> Value {
            l.iter()
                .map(|(i, o, r)| json!([i, o, rank_json(r)]))
                .collect()
        };
        json!({
            "F": pairs(&self.f),
            "FI": pairs(&self.fi),
            "RF": self.rf.iter().map(|x| &**x).collect::<Vec<_>>(),
            "PC": self.pc.iter().map(|x| &**x).collect::<Vec<_>>(),
            "X": self.x.iter().map(|&w| w as i32).collect::<Vec<_>>(),
            "tail": self.tail.iter().map(|&w| w as i32).collect::<Vec<_>>(),
            "tailBy": self.tail_by.iter().map(|(o, l)| json!([o, l])).collect::<Vec<_>>(),
            "marks": self.marks.iter().map(|m| json!({ "r": m.r, "dev": &*m.dev, "seen": m.seen })).collect::<Vec<_>>(),
            "cut": decided(&self.cut),
            "eff": decided(&self.eff),
            "high": { "target": lists(&self.high_target), "role": lists(&self.high_role) },
        })
    }
}

impl StoredEval {
    pub fn to_json(&self) -> Value {
        json!({
            "room": self.room,
            "impl": self.imp,
            "digest": self.digest,
            "n": self.n,
            "ev": self.ev.to_json(),
        })
    }
}

fn int(x: &Value) -> Option<i64> {
    let f = x.as_f64()?;
    (f.fract() == 0.0 && f.is_finite()).then_some(f as i64)
}

fn rank_of(x: &Value) -> Option<Option<Rank>> {
    match x {
        Value::Null => Some(None),
        Value::Array(p) if p.len() == 2 => {
            let pos = match &p[0] {
                Value::String(s) if s == "Infinity" => f64::INFINITY,
                Value::String(s) if s == "-Infinity" => f64::NEG_INFINITY,
                v => match v.as_f64()? {
                    BIG => f64::INFINITY,
                    p if p == -BIG => f64::NEG_INFINITY,
                    p => p,
                },
            };
            let tie = p[1].as_str()?;
            Some(Some(Rank(pos, js::id(tie))))
        }
        _ => None,
    }
}

fn pairs(x: Option<&Value>) -> Option<Vec<(Id, i64)>> {
    x?.as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [k, v] => Some((js::id(k.as_str()?), int(v)?)),
            _ => None,
        })
        .collect()
}

fn ints(x: &Value) -> Option<Vec<i64>> {
    x.as_array()?.iter().map(int).collect()
}

fn strs(x: Option<&Value>) -> Option<Vec<Id>> {
    x?.as_array()?
        .iter()
        .map(|s| s.as_str().map(js::id))
        .collect()
}

fn decided(x: Option<&Value>, n: usize) -> Option<Vec<(usize, i64, Option<Rank>)>> {
    x?.as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [i, o, r] => {
                let i = int(i)?;
                if i < 0 || i as usize >= n {
                    return None;
                }
                Some((i as usize, int(o)?, rank_of(r)?))
            }
            _ => None,
        })
        .collect()
}

fn lists(x: Option<&Value>) -> Option<Vec<(Id, Vec<usize>)>> {
    x?.as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [k, l] => Some((
                js::id(k.as_str()?),
                ints(l)?.into_iter().map(|v| v as usize).collect(),
            )),
            _ => None,
        })
        .collect()
}

/// A stored evaluation as read back: none unless every field has its shape for `n` events.
pub fn parse_stored_eval(x: &Value, room: &str, imp: i64, n: usize) -> Option<StoredEval> {
    let s = x.as_object()?;
    if s.get("room")?.as_str()? != room
        || int(s.get("impl")?)? != imp
        || int(s.get("n")?)? != n as i64
    {
        return None;
    }
    let digest = s.get("digest")?.as_str()?.to_string();
    let e = s.get("ev")?.as_object()?;
    let words = (n + 31) >> 5;
    let bits = |k: &str| -> Option<Vec<u32>> {
        let l = ints(e.get(k)?)?;
        (l.len() == words).then(|| l.into_iter().map(|w| w as u32).collect())
    };
    let tail_by = e
        .get("tailBy")?
        .as_array()?
        .iter()
        .map(|p| match p.as_array()?.as_slice() {
            [o, l] => {
                let o = int(o)?;
                (o >= 0 && (o as usize) < n).then_some(())?;
                Some((
                    o as usize,
                    ints(l)?.into_iter().map(|v| v as usize).collect(),
                ))
            }
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let marks = e
        .get("marks")?
        .as_array()?
        .iter()
        .map(|m| {
            let m = m.as_object()?;
            let r = int(m.get("r")?)?;
            (r >= 0 && (r as usize) < n).then_some(())?;
            Some(Mark {
                r: r as usize,
                dev: js::id(m.get("dev")?.as_str()?),
                seen: int(m.get("seen")?)?,
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let high = e.get("high")?.as_object()?;
    Some(StoredEval {
        room: room.to_string(),
        imp,
        digest,
        n,
        ev: SavedEval {
            f: pairs(e.get("F"))?,
            fi: pairs(e.get("FI"))?,
            rf: strs(e.get("RF"))?,
            pc: strs(e.get("PC"))?,
            x: bits("X")?,
            tail: bits("tail")?,
            tail_by,
            marks,
            cut: decided(e.get("cut"), n)?,
            eff: decided(e.get("eff"), n)?,
            high_target: lists(high.get("target"))?,
            high_role: lists(high.get("role"))?,
        },
    })
}
