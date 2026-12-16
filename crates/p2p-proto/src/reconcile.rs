//! Range-based set reconciliation of event ids (in the manner of Negentropy). Both sides order
//! their ids the same way (as strings, by UTF-16 code units), and compare ranges [lo, hi) by a
//! fingerprint: the count and four 32-bit sums of the ids' first 16 bytes. The asking side
//! opens with [`BRANCH`] ranges over the whole set; the other answers each range whose
//! fingerprint differs with its ids when it holds at most [`LEAF`] of them there, or with
//! [`BRANCH`] smaller ranges of its own; the asking side asks again for the ranges that still
//! differ.

use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};

use rchat_crypto::hash::sha256;
use serde_json::{Map, Value, json};

use crate::bytes::{b64u, from_b64u};
use crate::content::is_event_id;

pub const BRANCH: usize = 16;
pub const LEAF: usize = 64;
/// Ranges per question, and per answer: each asked range answered with its ids or [`BRANCH`]
/// ranges.
pub const ASK_MAX: usize = BRANCH;
pub const RANGES_MAX: usize = ASK_MAX * BRANCH;
pub const IDS_MAX: usize = ASK_MAX * LEAF;

/// A range of ids: from `lo` ("" is the start) up to `hi` (none is the end), with the sender's
/// fingerprint over it, or its ids there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Range {
    pub lo: String,
    pub hi: Option<String>,
    pub fp: Option<String>,
    pub ids: Option<Vec<String>>,
}

impl Range {
    pub fn value(&self) -> Value {
        let mut out = json!({ "lo": self.lo, "hi": self.hi });
        if let Some(fp) = &self.fp {
            out["fp"] = fp.as_str().into();
        }
        if let Some(ids) = &self.ids {
            out["ids"] = json!(ids);
        }
        out
    }
}

fn units_cmp(a: &str, b: &str) -> Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// A sorted set of ids with the running sums of their fingerprints.
pub struct IdSet {
    pub ids: Vec<String>,
    sums: Vec<[u32; 4]>,
    members: HashSet<String>,
}

impl IdSet {
    pub fn new<I: IntoIterator<Item = String>>(ids: I) -> IdSet {
        let unique: BTreeSet<String> = ids.into_iter().collect();
        let mut ids: Vec<String> = unique.into_iter().collect();
        ids.sort_by(|a, b| units_cmp(a, b));
        let mut sums = vec![[0u32; 4]; ids.len() + 1];
        for (i, id) in ids.iter().enumerate() {
            // An id's bytes (event ids are hashes); anything else, hashed.
            let bytes = from_b64u(id)
                .filter(|b| b.len() >= 16)
                .unwrap_or_else(|| sha256(id.as_bytes()).to_vec());
            for l in 0..4 {
                let word = u32::from_le_bytes(bytes[l * 4..l * 4 + 4].try_into().expect("4 bytes"));
                sums[i + 1][l] = sums[i][l].wrapping_add(word);
            }
        }
        let members = ids.iter().cloned().collect();
        IdSet { ids, sums, members }
    }

    pub fn len(&self) -> usize {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn has(&self, id: &str) -> bool {
        self.members.contains(id)
    }

    /// The first index whose id is at or past `bound` (the end for none).
    pub fn at(&self, bound: Option<&str>) -> usize {
        match bound {
            None => self.ids.len(),
            Some(b) => self
                .ids
                .partition_point(|id| units_cmp(id, b) == Ordering::Less),
        }
    }

    pub fn fp(&self, a: usize, b: usize) -> String {
        let mut out = Vec::with_capacity(20);
        out.extend(((b - a) as u32).to_le_bytes());
        for l in 0..4 {
            out.extend(self.sums[b][l].wrapping_sub(self.sums[a][l]).to_le_bytes());
        }
        b64u(&out)
    }

    /// The shortest prefix of id `j` above id `j - 1`, in UTF-16 units.
    fn bound(&self, j: usize) -> String {
        let id: Vec<u16> = self.ids[j].encode_utf16().collect();
        let prev: Vec<u16> = match j {
            0 => Vec::new(),
            _ => self.ids[j - 1].encode_utf16().collect(),
        };
        let mut k = 0;
        while k < id.len() && Some(&id[k]) == prev.get(k) {
            k += 1;
        }
        String::from_utf16_lossy(&id[..(k + 1).min(id.len())])
    }

    /// [`BRANCH`] ranges covering [lo, hi) by this set's ids in it, with their fingerprints.
    pub fn split(&self, lo: &str, hi: Option<&str>) -> Vec<Range> {
        let (a, b) = (self.at(Some(lo)), self.at(hi));
        let n = b - a;
        let parts = BRANCH.min(n.max(1));
        let mut out = Vec::with_capacity(parts);
        let mut start = lo.to_string();
        let mut i = a;
        for p in 1..=parts {
            let j = match p == parts {
                true => b,
                false => a + (n * p) / parts,
            };
            let end = match p == parts {
                true => hi.map(str::to_string),
                false => Some(self.bound(j)),
            };
            out.push(Range {
                lo: start.clone(),
                hi: end.clone(),
                fp: Some(self.fp(i, j)),
                ids: None,
            });
            start = end.unwrap_or_default();
            i = j;
        }
        out
    }
}

/// The asking side's first frame.
pub fn opening(set: &IdSet) -> Vec<Range> {
    set.split("", None)
}

/// The answering side: each range that differs, as its ids or as smaller ranges.
pub fn answer(set: &IdSet, ranges: &[Range]) -> Vec<Range> {
    let mut out = Vec::new();
    for r in ranges {
        let (a, b) = (set.at(Some(&r.lo)), set.at(r.hi.as_deref()));
        if r.fp.as_deref() == Some(set.fp(a, b).as_str()) {
            continue;
        }
        match b - a <= LEAF {
            true => out.push(Range {
                lo: r.lo.clone(),
                hi: r.hi.clone(),
                fp: None,
                ids: Some(set.ids[a..b].to_vec()),
            }),
            false => out.extend(set.split(&r.lo, r.hi.as_deref())),
        }
    }
    out
}

/// What the asking side learned: the ids it lacks, and the ids the other side lacks.
#[derive(Default)]
pub struct Learned {
    pub need: Vec<String>,
    pub have: Vec<String>,
}

fn add(list: &mut Vec<String>, id: &str) {
    if !list.iter().any(|x| x == id) {
        list.push(id.to_string());
    }
}

/// The asking side takes an answer: ids lists settle their ranges into `need` and `have`; the
/// ranges whose fingerprints still differ are asked about again.
pub fn follow(set: &IdSet, ranges: &[Range], out: &mut Learned) -> Vec<Range> {
    let mut next = Vec::new();
    for r in ranges {
        let (a, b) = (set.at(Some(&r.lo)), set.at(r.hi.as_deref()));
        if let Some(ids) = &r.ids {
            let theirs: HashSet<&str> = ids.iter().map(String::as_str).collect();
            for id in ids.iter().filter(|id| !set.has(id)) {
                add(&mut out.need, id);
            }
            for id in set.ids[a..b]
                .iter()
                .filter(|id| !theirs.contains(id.as_str()))
            {
                add(&mut out.have, id);
            }
            continue;
        }
        let fp = set.fp(a, b);
        if r.fp.as_deref() != Some(fp.as_str()) {
            next.push(Range {
                lo: r.lo.clone(),
                hi: r.hi.clone(),
                fp: Some(fp),
                ids: None,
            });
        }
    }
    next
}

/// The asking side over a run: the ranges still to ask about, [`ASK_MAX`] at a time, and how
/// deep the splitting went.
pub struct Reconciler {
    pub set: IdSet,
    pub learned: Learned,
    pub levels: usize,
    pub frames: usize,
    queue: Vec<(Range, usize)>,
    asked: Vec<usize>,
}

impl Reconciler {
    pub fn new(set: IdSet) -> Reconciler {
        let queue = opening(&set).into_iter().map(|r| (r, 1)).collect();
        Reconciler {
            set,
            learned: Learned::default(),
            levels: 1,
            frames: 0,
            queue,
            asked: Vec::new(),
        }
    }

    /// The next question, or none once every range agrees or is settled.
    pub fn question(&mut self) -> Option<Vec<Range>> {
        if self.queue.is_empty() {
            return None;
        }
        let take = ASK_MAX.min(self.queue.len());
        let q: Vec<(Range, usize)> = self.queue.drain(..take).collect();
        self.asked = q.iter().map(|(_, level)| *level).collect();
        self.frames += 1;
        Some(q.into_iter().map(|(r, _)| r).collect())
    }

    /// The answer to the last question.
    pub fn take(&mut self, answer: &[Range]) {
        let level = self.asked.iter().copied().max().unwrap_or(0).max(1) + 1;
        for r in follow(&self.set, answer, &mut self.learned) {
            self.queue.push((r, level));
            self.levels = self.levels.max(level);
        }
    }
}

fn is_bound(x: &str) -> bool {
    (1..=64).contains(&x.len())
        && x.bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

fn is_fp(x: &str) -> bool {
    x.len() == 27 && from_b64u(x).is_some_and(|b| b.len() == 20)
}

fn range_of(x: &Map<String, Value>) -> Option<Range> {
    let lo = x
        .get("lo")?
        .as_str()
        .filter(|lo| lo.is_empty() || is_bound(lo))?;
    let hi = match x.get("hi")? {
        Value::Null => None,
        Value::String(h) if is_bound(h) => Some(h.clone()),
        _ => return None,
    };
    let fp = match x.get("fp") {
        None => None,
        Some(Value::String(f)) if is_fp(f) => Some(f.clone()),
        Some(_) => return None,
    };
    let ids = match x.get("ids") {
        None => None,
        Some(Value::Array(l)) if l.iter().all(is_event_id) => Some(
            l.iter()
                .filter_map(|i| i.as_str().map(str::to_string))
                .collect(),
        ),
        Some(_) => return None,
    };
    Some(Range {
        lo: lo.to_string(),
        hi,
        fp,
        ids,
    })
}

/// Ranges as a frame carries them: none when a known field is malformed (a strike); unknown
/// fields are left out.
pub fn parse_ranges(x: &Value, max: usize) -> Option<Vec<Range>> {
    let list = x.as_array().filter(|l| l.len() <= max)?;
    let mut ids = 0;
    let mut out = Vec::with_capacity(list.len());
    for item in list {
        let r = range_of(item.as_object()?)?;
        if r.hi
            .as_deref()
            .is_some_and(|hi| units_cmp(&r.lo, hi) != Ordering::Less)
        {
            return None;
        }
        ids += r.ids.as_ref().map_or(0, Vec::len);
        if ids > IDS_MAX {
            return None;
        }
        out.push(r);
    }
    Some(out)
}
