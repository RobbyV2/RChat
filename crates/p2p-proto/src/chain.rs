//! The key chain of an identity made with a recovery key: the creation record (`n = 0`, signed
//! by the identity key and the recovery key) and up to [`CHAIN_MAX`] records after it, each
//! signed by the recovery key in force. Creation and chain records are closed formats, and a
//! record's identity is the SHA-256 of its canonical JSON without its signatures.
//!
//! Keys are named by their Ed25519 ids. Every signature is a hybrid one by the hybrid key of the
//! same seed, which the chain carries: the creation record the identity's, the recovery key's
//! and the primary's (`ikh`, `rkh`, `pkh`), a chain record its primary's and a reset's next
//! recovery key's.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};

use rchat_crypto::hash::sha256;
use rchat_crypto::sig::VerifyingKey;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::bytes::{b64u, bytes_of, from_b64u};
use crate::canonical::{canonical, int_at_least, is_int};
use crate::keys::{
    KeyPair, hybrid_key_of, hybrid_sign_tagged, hybrid_text, is_hybrid_of, is_hybrid_sig,
    is_key_id, key_id_of, only_keys, verify_hybrid_tagged,
};
use crate::limits::registry;

/// Most records that follow a creation record on one line.
pub const CHAIN_MAX: u64 = 8;
/// Most device keys a chain record keeps.
pub const KEEP_MAX: usize = 8;
/// Most records of a `{cr, chain}` that travels in a request: the creation record and the chain.
pub const KEYS_RECORDS: usize = CHAIN_MAX as usize + 1;
/// Most bytes of the canonical JSON of a `{cr, chain}` that travels in a request.
pub const KEYS_BYTES: usize = 144 * 1024;

pub mod tag {
    pub const CREATE: &str = "rchat-p2p-create1\0";
    pub const CHAIN: &str = "rchat-p2p-chain1\0";
    pub const CERT: &str = "rchat-p2p-cert2\0";
    pub const CREVOKE: &str = "rchat-p2p-crevoke2\0";
    pub const PROFILE: &str = "rchat-p2p-profile2\0";
    pub const SUCC1: &str = "rchat-p2p-succ1\0";
    pub const SUCC2: &str = "rchat-p2p-succ2\0";
    pub const BIND: &str = "rchat-p2p-bind2\0";
}

/// A record of a key chain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(utoipa::ToSchema))]
pub struct Head {
    /// Its number: 0 for the creation record.
    pub n: u64,
    /// Its identity: the SHA-256 of its canonical JSON without its signatures, base64url without
    /// padding (43 characters).
    pub d: String,
}

/// A key of the chain: its id, and the hybrid key that signs for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainKey {
    pub id: String,
    pub h: String,
}

impl ChainKey {
    pub fn of(pair: &KeyPair) -> ChainKey {
        ChainKey {
            id: pair.id(),
            h: hybrid_text(&pair.sk),
        }
    }

    fn new(id: &str, h: &str) -> ChainKey {
        ChainKey {
            id: id.to_string(),
            h: h.to_string(),
        }
    }
}

/// Why a chain was refused: its creation record, or the chain record at this place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChainError {
    Creation,
    Record(usize),
}

fn digest(body: &str) -> String {
    b64u(&sha256(body.as_bytes()))
}

fn is_digest(x: &Value) -> bool {
    x.as_str().is_some_and(|d| bytes_of::<32>(d).is_some())
}

fn int(x: &Value) -> Option<u64> {
    int_at_least(x, 0).and_then(|i| u64::try_from(i).ok())
}

thread_local! {
    static CHECKS: RefCell<HashMap<[u8; 32], bool>> = RefCell::new(HashMap::new());
}

/// Whether hybrid key `keyh` signed `body` under `tag`. Signature checks repeat for every
/// reading of a chain, so their results are kept, by the digest of what was checked.
pub(crate) fn checked(keyh: &str, tag: &str, body: &Value, sig: &Value) -> bool {
    let (Some(text), Some(sig_text)) = (canonical(body), sig.as_str()) else {
        return false;
    };
    let key = sha256(format!("{keyh} {tag}{text} {sig_text}").as_bytes());
    if let Some(hit) = CHECKS.with_borrow(|checks| checks.get(&key).copied()) {
        return hit;
    }
    let ok = verify_hybrid_tagged(keyh, tag, body, sig);
    let most = registry()
        .range("misc.chainChecks")
        .map_or(4096.0, |r| r.default) as usize;
    CHECKS.with_borrow_mut(|checks| {
        if checks.len() >= most {
            checks.clear();
        }
        checks.insert(key, ok);
    });
    ok
}

fn creation_body(c: &Map<String, Value>) -> Value {
    json!({
        "v": c["v"], "ik": c["ik"], "n": c["n"], "rk": c["rk"], "pk": c["pk"],
        "ikh": c["ikh"], "rkh": c["rkh"], "pkh": c["pkh"], "at": c["at"],
    })
}

fn chain_body(r: &Map<String, Value>) -> Value {
    let mut body = json!({
        "v": r["v"], "ik": r["ik"], "n": r["n"], "prev": r["prev"], "pk": r["pk"],
        "pkh": r["pkh"], "keep": r["keep"], "at": r["at"],
    });
    for field in ["rk", "rkh"] {
        if let Some(value) = r.get(field) {
            body[field] = value.clone();
        }
    }
    body
}

const CREATION_KEYS: [&str; 11] = [
    "v", "ik", "n", "rk", "pk", "ikh", "rkh", "pkh", "at", "sig_ik", "sig_rk",
];
const RECORD_KEYS: [&str; 9] = ["v", "ik", "n", "prev", "pk", "pkh", "keep", "at", "sig"];

/// The identity of a creation or chain record that has the fields its body is made of. Nothing
/// when its body has no canonical form.
pub fn record_id(record: &Value) -> Option<String> {
    let r = record.as_object()?;
    let body = match r.contains_key("prev") {
        true => RECORD_KEYS[..8]
            .iter()
            .all(|k| r.contains_key(*k))
            .then(|| chain_body(r))?,
        false => CREATION_KEYS[..9]
            .iter()
            .all(|k| r.contains_key(*k))
            .then(|| creation_body(r))?,
    };
    canonical(&body).map(|text| digest(&text))
}

pub fn head_of(record: &Value) -> Option<Head> {
    Some(Head {
        n: int(record.get("n")?)?,
        d: record_id(record)?,
    })
}

pub fn make_creation(ik: &KeyPair, rk: &KeyPair, pk: &ChainKey, at: i64) -> Value {
    let mut body = json!({
        "v": 1, "ik": ik.id(), "n": 0, "rk": rk.id(), "pk": pk.id,
        "ikh": hybrid_text(&ik.sk), "rkh": hybrid_text(&rk.sk), "pkh": pk.h, "at": at,
    });
    let sign = |by: &KeyPair| hybrid_sign_tagged(&by.sk, tag::CREATE, &body).expect("canonical");
    let (sig_ik, sig_rk) = (sign(ik), sign(rk));
    body["sig_ik"] = sig_ik.into();
    body["sig_rk"] = sig_rk.into();
    body
}

fn chain_head(ik: &str, prev: &Head, pk: &ChainKey, keep: &[String], at: i64) -> Value {
    let keep: BTreeSet<&String> = keep.iter().collect();
    json!({
        "v": 1, "ik": ik, "n": prev.n + 1, "prev": prev.d, "pk": pk.id, "pkh": pk.h,
        "keep": keep, "at": at,
    })
}

/// A record by the recovery key in force that names a new primary and the devices it keeps.
pub fn make_recovery(
    ik: &str,
    rk: &KeyPair,
    prev: &Head,
    pk: &ChainKey,
    keep: &[String],
    at: i64,
) -> Value {
    let mut body = chain_head(ik, prev, pk, keep, at);
    body["sig"] = hybrid_sign_tagged(&rk.sk, tag::CHAIN, &body)
        .expect("canonical")
        .into();
    body
}

/// A recovery that also replaces the recovery key: the next key signs too.
pub fn make_reset(
    ik: &str,
    rk: &KeyPair,
    next: &KeyPair,
    prev: &Head,
    pk: &ChainKey,
    keep: &[String],
    at: i64,
) -> Value {
    let mut body = chain_head(ik, prev, pk, keep, at);
    body["rk"] = next.id().into();
    body["rkh"] = hybrid_text(&next.sk).into();
    let sign = |by: &KeyPair| hybrid_sign_tagged(&by.sk, tag::CHAIN, &body).expect("canonical");
    let (sig, sig_next) = (sign(rk), sign(next));
    body["sig"] = sig.into();
    body["sig_next"] = sig_next.into();
    body
}

/// A recovery that removes the recovery key: the new primary plays it from then on.
pub fn make_removal(
    ik: &str,
    rk: &KeyPair,
    prev: &Head,
    pk: &ChainKey,
    keep: &[String],
    at: i64,
) -> Value {
    let mut body = chain_head(ik, prev, pk, keep, at);
    body["rk"] = "".into();
    body["sig"] = hybrid_sign_tagged(&rk.sk, tag::CHAIN, &body)
        .expect("canonical")
        .into();
    body
}

/// A creation record: its shape, and the signatures of its identity key and its recovery key.
pub fn is_creation(x: &Value) -> bool {
    let Some(c) = x.as_object() else { return false };
    let shape = only_keys(c, &CREATION_KEYS, &[])
        && is_int(&c["v"], 1)
        && int(&c["n"]) == Some(0)
        && is_key_id(&c["ik"])
        && is_key_id(&c["rk"])
        && is_key_id(&c["pk"])
        && c["pk"] != c["ik"]
        && int(&c["at"]).is_some()
        && is_hybrid_sig(&c["sig_ik"])
        && is_hybrid_sig(&c["sig_rk"])
        && is_hybrid_of(&c["ik"], &c["ikh"])
        && is_hybrid_of(&c["rk"], &c["rkh"])
        && is_hybrid_of(&c["pk"], &c["pkh"]);
    if !shape {
        return false;
    }
    let body = creation_body(c);
    let by = |key: &str, sig: &str| {
        checked(
            c[key].as_str().expect("checked"),
            tag::CREATE,
            &body,
            &c[sig],
        )
    };
    by("ikh", "sig_ik") && by("rkh", "sig_rk")
}

/// A chain record of the right shape, signatures unchecked.
pub fn is_chain_record(x: &Value) -> bool {
    let Some(r) = x.as_object() else { return false };
    if !only_keys(r, &RECORD_KEYS, &["rk", "rkh", "sig_next"]) {
        return false;
    }
    let rk = r.get("rk");
    let reset = rk.and_then(Value::as_str).is_some_and(|rk| !rk.is_empty());
    is_int(&r["v"], 1)
        && is_key_id(&r["ik"])
        && int(&r["n"]).is_some_and(|n| (1..=CHAIN_MAX).contains(&n))
        && is_digest(&r["prev"])
        && is_key_id(&r["pk"])
        && r["pk"] != r["ik"]
        && is_hybrid_of(&r["pk"], &r["pkh"])
        && r["keep"]
            .as_array()
            .is_some_and(|keep| keep.len() <= KEEP_MAX && keep.iter().all(is_key_id))
        && rk.is_none_or(|rk| rk == &json!("") || is_key_id(rk))
        && match reset {
            true => r.get("rkh").is_some_and(|rkh| is_hybrid_of(&r["rk"], rkh)),
            false => !r.contains_key("rkh"),
        }
        && int(&r["at"]).is_some()
        && is_hybrid_sig(&r["sig"])
        && match reset {
            true => r.get("sig_next").is_some_and(is_hybrid_sig),
            false => !r.contains_key("sig_next"),
        }
}

/// What a chain record does to the recovery key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Recovery,
    Reset,
    Removal,
}

pub fn kind_of(record: &Value) -> Kind {
    match record.get("rk").and_then(Value::as_str) {
        None => Kind::Recovery,
        Some("") => Kind::Removal,
        Some(_) => Kind::Reset,
    }
}

struct Node {
    d: String,
    n: u64,
    par: Option<usize>,
    /// Its record; none for the creation record.
    rec: Option<Value>,
    /// The recovery key in force after it.
    key: ChainKey,
    /// The primary after it.
    prim: ChainKey,
    /// A reset or a removal.
    change: bool,
    alive: bool,
}

/// A creation record that verifies, with chain records read against it: a record counts when
/// its `prev` counts, its `n` follows and the key in force after `prev` signed it (a reset also
/// by its next key).
pub struct Chain {
    cr: Value,
    ik: String,
    nodes: Vec<Node>,
    by_d: HashMap<String, usize>,
    /// For each record as given: whether it verifies, and its identity when it is a record of
    /// this identity.
    given: Vec<(bool, Option<String>)>,
    frozen: bool,
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> &'a str {
    map.get(key).and_then(Value::as_str).unwrap_or("")
}

fn signed(r: &Map<String, Value>, key: &ChainKey) -> bool {
    let body = chain_body(r);
    checked(&key.h, tag::CHAIN, &body, &r["sig"])
        && (text(r, "rk").is_empty()
            || checked(
                text(r, "rkh"),
                tag::CHAIN,
                &body,
                r.get("sig_next").unwrap_or(&Value::Null),
            ))
}

/// Reads `chain` against the creation record `cr`. `Err` only for a creation record that does
/// not verify.
pub fn read<'a>(
    cr: &Value,
    chain: impl IntoIterator<Item = &'a Value>,
) -> Result<Chain, ChainError> {
    if !is_creation(cr) {
        return Err(ChainError::Creation);
    }
    let c = cr.as_object().expect("a creation record is an object");
    let ik = text(c, "ik").to_string();
    let root = Node {
        d: record_id(cr).ok_or(ChainError::Creation)?,
        n: 0,
        par: None,
        rec: None,
        key: ChainKey::new(text(c, "rk"), text(c, "rkh")),
        prim: ChainKey::new(text(c, "pk"), text(c, "pkh")),
        change: false,
        alive: true,
    };
    let mut by_d = HashMap::from([(root.d.clone(), 0)]);
    let mut nodes = vec![root];
    let values: Vec<&Value> = chain.into_iter().collect();
    let digests: Vec<Option<String>> = values
        .iter()
        .map(|value| {
            let mine = is_chain_record(value) && value["ik"] == json!(ik);
            mine.then(|| record_id(value)).flatten()
        })
        .collect();
    // Copies of one record may differ in their signatures: a copy that doesn't verify never
    // stands in for one that does.
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut pending: Vec<(&String, &Map<String, Value>)> = Vec::new();
    for (value, d) in values.iter().zip(&digests) {
        if let (Some(d), Some(r)) = (d, value.as_object())
            && seen.insert(format!("{d} {} {}", text(r, "sig"), text(r, "sig_next")))
        {
            pending.push((d, r));
        }
    }
    loop {
        let mut grew = false;
        let mut waiting = Vec::new();
        for (d, r) in pending {
            let n = int(&r["n"]).expect("a chain record has a number");
            let Some(&p) = by_d.get(text(r, "prev")).filter(|p| nodes[**p].n + 1 == n) else {
                waiting.push((d, r));
                continue;
            };
            if by_d.contains_key(d) || !signed(r, &nodes[p].key) {
                continue;
            }
            let prim = ChainKey::new(text(r, "pk"), text(r, "pkh"));
            let key = match r.get("rk").and_then(Value::as_str) {
                None => nodes[p].key.clone(),
                Some("") => prim.clone(),
                Some(rk) => ChainKey::new(rk, text(r, "rkh")),
            };
            by_d.insert(d.clone(), nodes.len());
            nodes.push(Node {
                d: d.clone(),
                n,
                par: Some(p),
                rec: Some(Value::Object(r.clone())),
                key,
                prim,
                change: r.contains_key("rk"),
                alive: true,
            });
            grew = true;
        }
        pending = waiting;
        if !grew {
            break;
        }
    }
    let up = |x: usize, y: usize| {
        let mut z = Some(y);
        while let Some(at) = z {
            if at == x {
                return true;
            }
            z = nodes[at].par;
        }
        false
    };
    let signer = |x: usize| nodes[x].par.map(|p| nodes[p].key.id.as_str());
    let mut killed = vec![false; nodes.len()];
    let mut frozen = false;
    for m in (0..nodes.len()).filter(|m| nodes[*m].change) {
        for x in 1..nodes.len() {
            if x == m || signer(x) != signer(m) || up(x, m) || up(m, x) {
                continue;
            }
            killed[x] = true;
            frozen |= nodes[x].change;
        }
    }
    // A node comes after its parent, so one pass settles which are alive.
    for x in 1..nodes.len() {
        let par = nodes[x].par.is_none_or(|p| nodes[p].alive);
        nodes[x].alive = par && !killed[x];
    }
    let mut chain = Chain {
        cr: cr.clone(),
        ik,
        nodes,
        by_d,
        given: Vec::new(),
        frozen,
    };
    chain.given = values
        .iter()
        .zip(digests)
        .map(|(value, d)| (d.is_some() && chain.verifies(value), d))
        .collect();
    Ok(chain)
}

/// The chain of the identity `ik`, when its creation record and every record of `chain` verify.
pub fn verify(ik: &str, cr: &Value, chain: &[Value]) -> Result<Chain, ChainError> {
    let read = read(cr, chain)?;
    if read.ik != ik {
        return Err(ChainError::Creation);
    }
    match read.given.iter().position(|(ok, _)| !ok) {
        Some(i) => Err(ChainError::Record(i)),
        None => Ok(read),
    }
}

/// Whether `{cr, chain}` is within the bounds of a request: at most [`KEYS_RECORDS`] records
/// and [`KEYS_BYTES`] of canonical JSON. No signature is checked.
pub fn keys_fit(cr: &Value, chain: &[Value]) -> bool {
    chain.len() < KEYS_RECORDS
        && canonical(&json!({"cr": cr, "chain": chain})).is_some_and(|c| c.len() <= KEYS_BYTES)
}

/// The `{cr, chain}` of a hello's keys, of a redeemed code and of the account's identity
/// record: the creation record and the chain records in order of `n`.
pub fn read_keys(x: &Value) -> Option<(&Value, &[Value])> {
    let keys = x.as_object()?;
    let (cr, chain) = (keys.get("cr")?, keys.get("chain")?.as_array()?);
    if !keys_fit(cr, chain) || !is_creation(cr) {
        return None;
    }
    let mut n = 1;
    for r in chain {
        let at = int(r.get("n")?)?;
        if !is_chain_record(r) || r["ik"] != cr["ik"] || at < n {
            return None;
        }
        n = at;
    }
    Some((cr, chain))
}

impl Chain {
    fn node(&self, h: &Head) -> Option<&Node> {
        self.at(&h.d).filter(|x| x.n == h.n)
    }

    fn at(&self, d: &str) -> Option<&Node> {
        self.by_d.get(d).map(|i| &self.nodes[*i])
    }

    fn up(&self, x: &Node, y: &Node) -> bool {
        let mut z = Some(y);
        while let Some(at) = z {
            if std::ptr::eq(at, x) {
                return true;
            }
            z = at.par.map(|p| &self.nodes[p]);
        }
        false
    }

    /// The creation record.
    pub fn creation(&self) -> &Value {
        &self.cr
    }

    /// The identity key.
    pub fn ik(&self) -> &str {
        &self.ik
    }

    /// The number of the deepest records that count.
    pub fn top(&self) -> u64 {
        let live = self.nodes.iter().filter(|x| x.alive);
        live.map(|x| x.n).max().unwrap_or(0)
    }

    /// The deepest records that count, by identity.
    pub fn heads(&self) -> Vec<Head> {
        let top = self.top();
        let mut heads: Vec<Head> = self
            .nodes
            .iter()
            .filter(|x| x.alive && x.n == top)
            .map(|x| Head {
                n: x.n,
                d: x.d.clone(),
            })
            .collect();
        heads.sort_by(|a, b| a.d.cmp(&b.d));
        heads
    }

    /// Whether two resets or removals signed by one key stand beside each other: only a leaked
    /// phrase makes them.
    pub fn frozen(&self) -> bool {
        self.frozen
    }

    pub fn has(&self, d: &str) -> bool {
        self.by_d.contains_key(d)
    }

    /// Whether this copy of a record is in the chain: its record is, and the key in force
    /// before it signed this copy.
    pub fn verifies(&self, record: &Value) -> bool {
        let (true, Some(r)) = (is_chain_record(record), record.as_object()) else {
            return false;
        };
        record_id(record)
            .and_then(|d| self.at(&d)?.par)
            .is_some_and(|p| signed(r, &self.nodes[p].key))
    }

    /// Whether the record `d` is in the chain and no reset or removal killed it.
    pub fn counts(&self, d: &str) -> bool {
        self.at(d).is_some_and(|x| x.alive)
    }

    /// Whether the record `d` is in the chain and a reset or a removal killed it.
    pub fn dead(&self, d: &str) -> bool {
        self.at(d).is_some_and(|x| !x.alive)
    }

    /// Whether a reset or removal that counts replaced the recovery key `key`.
    pub fn dead_key(&self, key: &str) -> bool {
        self.nodes
            .iter()
            .any(|m| m.change && m.alive && m.par.is_some_and(|p| self.nodes[p].key.id == key))
    }

    /// Whether the record `a` is `b` or comes before it on its line.
    pub fn under(&self, a: &str, b: &str) -> bool {
        match (self.at(a), self.at(b)) {
            (Some(x), Some(y)) => self.up(x, y),
            _ => false,
        }
    }

    /// The primary after the record `h`.
    pub fn primary_id(&self, h: &Head) -> Option<&str> {
        self.node(h).map(|x| x.prim.id.as_str())
    }

    /// The primary after the record `h`, with its hybrid key.
    pub fn primary_key(&self, h: &Head) -> Option<&ChainKey> {
        self.node(h).map(|x| &x.prim)
    }

    /// The hybrid key of the primary after the record `h`, decoded.
    pub fn primary(&self, h: &Head) -> Option<VerifyingKey> {
        let prim = &self.node(h)?.prim;
        let key = hybrid_key_of(&json!(prim.id), &json!(prim.h))?;
        VerifyingKey::decode(&key).ok()
    }

    /// The recovery key in force after the record `h`.
    pub fn in_force(&self, h: &Head) -> Option<&str> {
        self.node(h).map(|x| x.key.id.as_str())
    }

    /// The recovery key in force after the record `h`, with its hybrid key.
    pub fn in_force_key(&self, h: &Head) -> Option<&ChainKey> {
        self.node(h).map(|x| &x.key)
    }

    /// The devices the record `h` keeps, sorted. None for the creation record.
    pub fn trusted(&self, h: &Head) -> Vec<String> {
        let keep = self
            .node(h)
            .and_then(|x| x.rec.as_ref()?.get("keep")?.as_array());
        let mut keep: Vec<String> = keep
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str().map(str::to_string))
            .collect();
        keep.sort();
        keep
    }

    /// The id of the key that signed the record `d`.
    pub fn signer(&self, d: &str) -> Option<&str> {
        let par = self.at(d)?.par?;
        Some(self.nodes[par].key.id.as_str())
    }

    pub fn record(&self, d: &str) -> Option<&Value> {
        self.at(d)?.rec.as_ref()
    }

    /// The chain records, one per identity, in order of `n` and then of identity.
    pub fn records(&self) -> Vec<&Value> {
        let mut held: Vec<&Node> = self.nodes.iter().filter(|x| x.rec.is_some()).collect();
        held.sort_by(|a, b| a.n.cmp(&b.n).then_with(|| a.d.cmp(&b.d)));
        held.into_iter().filter_map(|x| x.rec.as_ref()).collect()
    }

    /// The recovery keys in force on the way from the record `h` back to the creation record,
    /// nearest first, without the ones a reset or removal killed.
    pub fn recovery_keys(&self, h: &Head) -> Vec<ChainKey> {
        let mut out: Vec<ChainKey> = Vec::new();
        let mut z = self.node(h);
        while let Some(x) = z {
            if x.alive && !out.contains(&x.key) {
                out.push(x.key.clone());
            }
            z = x.par.map(|p| &self.nodes[p]);
        }
        out
    }

    /// The places in the chain as given of the records that don't verify.
    pub fn refused_places(&self) -> Vec<usize> {
        let refused = |i: &usize| !self.given[*i].0;
        (0..self.given.len()).filter(refused).collect()
    }

    /// The places in the chain as given of the records that verify and that a reset or a
    /// removal killed.
    pub fn dead_places(&self) -> Vec<usize> {
        let dead = |i: &usize| {
            let (ok, d) = &self.given[*i];
            *ok && d.as_ref().is_some_and(|d| self.dead(d))
        };
        (0..self.given.len()).filter(dead).collect()
    }

    /// The places in the chain as given of its records, one per identity (the first copy that
    /// verifies), in order of `n` and then of identity.
    pub fn record_places(&self) -> Vec<usize> {
        let mut held: Vec<&Node> = self.nodes.iter().filter(|x| x.rec.is_some()).collect();
        held.sort_by(|a, b| a.n.cmp(&b.n).then_with(|| a.d.cmp(&b.d)));
        let place = |x: &Node| {
            self.given
                .iter()
                .position(|(ok, d)| *ok && d.as_deref() == Some(x.d.as_str()))
        };
        held.into_iter().filter_map(place).collect()
    }

    /// Whether this chain has the creation record of `stored` and every record of it.
    pub fn extends(&self, stored: &Chain) -> bool {
        self.nodes[0].d == stored.nodes[0].d
            && stored.nodes.iter().all(|x| self.by_d.contains_key(&x.d))
    }
}

// ----- Records a primary signs -----

fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

fn epoch(x: &Value) -> bool {
    int(x).is_some_and(|n| n <= CHAIN_MAX)
}

fn cert_body2(c: &Map<String, Value>) -> Value {
    json!({
        "v": c["v"], "ik": c["ik"], "dk": c["dk"], "pk": c["pk"], "pkh": c["pkh"],
        "n": c["n"], "created": c["created"], "label": c["label"],
    })
}

/// A device certificate by the primary of epoch `n`.
pub fn sign_cert2(
    pk: &KeyPair,
    ik: &str,
    n: u64,
    dk: &str,
    created: i64,
    label: &str,
) -> Option<Value> {
    let label: Vec<u16> = unicode_normalization::UnicodeNormalization::nfc(label)
        .collect::<String>()
        .encode_utf16()
        .take(crate::keys::LABEL_MAX)
        .collect();
    let mut body = json!({
        "v": 2, "ik": ik, "dk": dk, "pk": pk.id(), "pkh": hybrid_text(&pk.sk), "n": n,
        "created": created, "label": String::from_utf16(&label).ok()?,
    });
    body["sig"] = hybrid_sign_tagged(&pk.sk, tag::CERT, &body)?.into();
    Some(body)
}

pub fn verify_cert2(x: &Value, ik: Option<&str>) -> bool {
    let Some(c) = x.as_object() else { return false };
    let shape = only_keys(
        c,
        &["v", "ik", "dk", "pk", "pkh", "n", "created", "label", "sig"],
        &[],
    ) && is_int(&c["v"], 2)
        && is_key_id(&c["ik"])
        && is_key_id(&c["dk"])
        && is_hybrid_of(&c["pk"], &c["pkh"])
        && epoch(&c["n"])
        && int(&c["created"]).is_some()
        && c["label"]
            .as_str()
            .is_some_and(|l| utf16_len(l) <= crate::keys::LABEL_MAX)
        && is_hybrid_sig(&c["sig"])
        && ik.is_none_or(|ik| c["ik"] == json!(ik));
    shape && checked(text(c, "pkh"), tag::CERT, &cert_body2(c), &c["sig"])
}

fn revocation_body2(r: &Map<String, Value>) -> Value {
    let mut body = json!({
        "v": r["v"], "ik": r["ik"], "dk": r["dk"], "pk": r["pk"], "n": r["n"],
        "revoked_at": r["revoked_at"],
    });
    if let Some(successor) = r.get("successor") {
        body["successor"] = successor.clone();
    }
    body
}

/// A device revocation by the head's primary or by the recovery key; `pk` and `n` name the head
/// either way.
pub fn sign_revocation2(
    by: &KeyPair,
    ik: &str,
    pk: &str,
    n: u64,
    dk: &str,
    revoked_at: i64,
    successor: Option<&str>,
) -> Option<Value> {
    let mut body =
        json!({ "v": 2, "ik": ik, "dk": dk, "pk": pk, "n": n, "revoked_at": revoked_at });
    if let Some(successor) = successor {
        body["successor"] = successor.into();
    }
    body["sig"] = hybrid_sign_tagged(&by.sk, tag::CREVOKE, &body)?.into();
    Some(body)
}

/// A v2 revocation of the right shape, signature unchecked.
pub fn is_revocation2(x: &Value, ik: Option<&str>) -> bool {
    let Some(r) = x.as_object() else { return false };
    only_keys(
        r,
        &["v", "ik", "dk", "pk", "n", "revoked_at", "sig"],
        &["successor"],
    ) && is_int(&r["v"], 2)
        && is_key_id(&r["ik"])
        && is_key_id(&r["dk"])
        && is_key_id(&r["pk"])
        && epoch(&r["n"])
        && int(&r["revoked_at"]).is_some()
        && r.get("successor").is_none_or(is_key_id)
        && is_hybrid_sig(&r["sig"])
        && ik.is_none_or(|ik| r["ik"] == json!(ik))
}

pub fn verify_revocation2(x: &Value, by: &ChainKey, ik: Option<&str>) -> bool {
    is_revocation2(x, ik) && {
        let r = x.as_object().expect("checked");
        checked(&by.h, tag::CREVOKE, &revocation_body2(r), &r["sig"])
    }
}

/// The key that signed a revocation, of `keys`.
pub fn revocation_signer<'a>(
    r: &Value,
    keys: impl IntoIterator<Item = &'a ChainKey>,
) -> Option<&'a ChainKey> {
    keys.into_iter().find(|k| verify_revocation2(r, k, None))
}

fn is_color(x: &Value) -> bool {
    x.as_str().is_some_and(|s| {
        let b = s.as_bytes();
        b.len() == 7
            && b[0] == b'#'
            && b[1..]
                .iter()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn profile_body2(p: &Map<String, Value>) -> Value {
    let mut body = json!({
        "v": p["v"], "ik": p["ik"], "pk": p["pk"], "pkh": p["pkh"], "n": p["n"],
        "name": p["name"], "updated": p["updated"],
    });
    if let Some(color) = p.get("color") {
        body["color"] = color.clone();
    }
    body
}

pub fn sign_profile2(
    pk: &KeyPair,
    ik: &str,
    n: u64,
    name: &str,
    updated: i64,
    color: Option<&str>,
) -> Option<Value> {
    let mut body = json!({
        "v": 2, "ik": ik, "pk": pk.id(), "pkh": hybrid_text(&pk.sk), "n": n,
        "name": crate::keys::clean_name(name), "updated": updated,
    });
    if let Some(color) = color.filter(|c| is_color(&json!(c))) {
        body["color"] = color.into();
    }
    body["sig"] = hybrid_sign_tagged(&pk.sk, tag::PROFILE, &body)?.into();
    Some(body)
}

pub fn verify_profile2(x: &Value, ik: Option<&str>) -> bool {
    let Some(p) = x.as_object() else { return false };
    let shape = only_keys(
        p,
        &["v", "ik", "pk", "pkh", "n", "name", "updated", "sig"],
        &["color"],
    ) && is_int(&p["v"], 2)
        && is_key_id(&p["ik"])
        && is_hybrid_of(&p["pk"], &p["pkh"])
        && epoch(&p["n"])
        && p["name"]
            .as_str()
            .is_some_and(|n| !n.is_empty() && n == crate::keys::clean_name(n))
        && p.get("color").is_none_or(is_color)
        && int(&p["updated"]).is_some()
        && is_hybrid_sig(&p["sig"])
        && ik.is_none_or(|ik| p["ik"] == json!(ik));
    shape && checked(text(p, "pkh"), tag::PROFILE, &profile_body2(p), &p["sig"])
}

impl Chain {
    fn primary_is(&self, h: &Head, r: &Map<String, Value>) -> bool {
        self.primary_key(h)
            .is_some_and(|prim| prim.id == text(r, "pk") && prim.h == text(r, "pkh"))
    }

    /// Whether a record signed by a primary counts: only in its own epoch, at a head with its
    /// `n` and that primary.
    pub fn at_head(&self, record: &Value) -> bool {
        let (Some(r), Some(n)) = (record.as_object(), record.get("n").and_then(int)) else {
            return false;
        };
        self.heads()
            .iter()
            .any(|h| h.n == n && self.primary_is(h, r))
    }

    /// Whether a revocation counts at a head: the head's primary signed it in its epoch, or a
    /// recovery key of the head's past that no reset or removal killed.
    pub fn revokes(&self, h: &Head, revocation: &Value) -> bool {
        let Some(prim) = self.primary_key(h) else {
            return false;
        };
        if revocation.get("ik") != Some(&json!(self.ik)) {
            return false;
        }
        let keys = self.recovery_keys(h);
        let Some(by) = revocation_signer(revocation, std::iter::once(prim).chain(&keys)) else {
            return false;
        };
        let own = int(&revocation["n"]) == Some(h.n)
            && revocation["pk"] == json!(prim.id)
            && std::ptr::eq(by, prim);
        own || (keys.iter().any(|k| std::ptr::eq(k, by)) && !self.dead_key(&by.id))
    }

    /// The devices a peer trusts for the chain: each head's keep (in epoch 0 the v1
    /// certificates), plus v2 certificates under the head's primary, minus the revocations that
    /// count there. None after rival resets.
    pub fn trusted_devices<'a>(
        &self,
        certs1: impl IntoIterator<Item = &'a str> + Clone,
        certs2: &[Value],
        revs2: &[Value],
    ) -> Vec<String> {
        if self.frozen {
            return Vec::new();
        }
        let mut out: BTreeSet<String> = BTreeSet::new();
        for h in self.heads() {
            match h.n {
                0 => out.extend(certs1.clone().into_iter().map(str::to_string)),
                _ => out.extend(self.trusted(&h)),
            }
            for c in certs2 {
                let Some(cert) = c.as_object() else { continue };
                if c["ik"] == json!(self.ik)
                    && int(&c["n"]) == Some(h.n)
                    && self.primary_is(&h, cert)
                {
                    out.extend(c["dk"].as_str().map(str::to_string));
                }
            }
            for r in revs2 {
                if self.revokes(&h, r)
                    && let Some(dk) = r["dk"].as_str()
                {
                    out.remove(dk);
                }
            }
        }
        out.into_iter().collect()
    }
}

// ----- Succession -----

fn succ_body1(s: &Map<String, Value>) -> Value {
    json!({
        "v": s["v"], "old": s["old"], "oldh": s["oldh"], "new": s["new"],
        "new_cr": s["new_cr"], "at": s["at"],
    })
}

fn succ_body2(s: &Map<String, Value>) -> Value {
    json!({
        "v": s["v"], "old": s["old"], "head": { "n": s["head"]["n"], "d": s["head"]["d"] },
        "new": s["new"], "new_cr": s["new_cr"], "at": s["at"],
    })
}

/// A move signed by the old identity key and the new identity's recovery key.
pub fn sign_succession1(old: &KeyPair, new_rk: &KeyPair, new_cr: &Value, at: i64) -> Option<Value> {
    let mut body = json!({
        "v": 1, "old": old.id(), "oldh": hybrid_text(&old.sk), "new": new_cr["ik"],
        "new_cr": record_id(new_cr)?, "at": at,
    });
    let sig_old = hybrid_sign_tagged(&old.sk, tag::SUCC1, &body)?;
    let sig_new = hybrid_sign_tagged(&new_rk.sk, tag::SUCC1, &body)?;
    body["sig_old"] = sig_old.into();
    body["sig_new"] = sig_new.into();
    Some(body)
}

/// A move signed by the old identity's recovery key in force at `head` and the new identity's
/// recovery key.
pub fn sign_succession2(
    old_key: &KeyPair,
    old: &str,
    head: &Head,
    new_rk: &KeyPair,
    new_cr: &Value,
    at: i64,
) -> Option<Value> {
    let mut body = json!({
        "v": 2, "old": old, "head": { "n": head.n, "d": head.d }, "new": new_cr["ik"],
        "new_cr": record_id(new_cr)?, "at": at,
    });
    let sig_old = hybrid_sign_tagged(&old_key.sk, tag::SUCC2, &body)?;
    let sig_new = hybrid_sign_tagged(&new_rk.sk, tag::SUCC2, &body)?;
    body["sig_old"] = sig_old.into();
    body["sig_new"] = sig_new.into();
    Some(body)
}

/// Whether `cr` is the creation record a succession names for its new identity.
fn names(x: &Map<String, Value>, cr: &Value) -> bool {
    is_creation(cr)
        && cr["ik"] == x["new"]
        && record_id(cr).is_some_and(|d| json!(d) == x["new_cr"])
        && x["old"] != x["new"]
}

pub fn is_succession1(x: &Value) -> bool {
    let Some(s) = x.as_object() else { return false };
    only_keys(
        s,
        &[
            "v", "old", "oldh", "new", "new_cr", "at", "sig_old", "sig_new",
        ],
        &[],
    ) && is_int(&s["v"], 1)
        && is_hybrid_of(&s["old"], &s["oldh"])
        && is_key_id(&s["new"])
        && is_digest(&s["new_cr"])
        && int(&s["at"]).is_some()
        && is_hybrid_sig(&s["sig_old"])
        && is_hybrid_sig(&s["sig_new"])
}

/// A v1 move with both signatures; `new_cr` is the new identity's creation record, which
/// travels beside it.
pub fn verify_succession1(x: &Value, new_cr: &Value) -> bool {
    if !is_succession1(x) {
        return false;
    }
    let s = x.as_object().expect("checked");
    if !names(s, new_cr) {
        return false;
    }
    let body = succ_body1(s);
    checked(text(s, "oldh"), tag::SUCC1, &body, &s["sig_old"])
        && checked(
            new_cr["rkh"].as_str().unwrap_or(""),
            tag::SUCC1,
            &body,
            &s["sig_new"],
        )
}

pub fn is_succession2(x: &Value) -> bool {
    let Some(s) = x.as_object() else { return false };
    if !only_keys(
        s,
        &[
            "v", "old", "head", "new", "new_cr", "at", "sig_old", "sig_new",
        ],
        &[],
    ) {
        return false;
    }
    let head = s["head"].as_object();
    is_int(&s["v"], 2)
        && is_key_id(&s["old"])
        && head
            .is_some_and(|h| only_keys(h, &["n", "d"], &[]) && epoch(&h["n"]) && is_digest(&h["d"]))
        && is_key_id(&s["new"])
        && is_digest(&s["new_cr"])
        && int(&s["at"]).is_some()
        && is_hybrid_sig(&s["sig_old"])
        && is_hybrid_sig(&s["sig_new"])
}

/// The new identity's half of a v2 move: its creation record is the one named, and its recovery
/// key signed.
pub fn verify_succession2_new(x: &Value, new_cr: &Value) -> bool {
    if !is_succession2(x) {
        return false;
    }
    let s = x.as_object().expect("checked");
    names(s, new_cr)
        && checked(
            new_cr["rkh"].as_str().unwrap_or(""),
            tag::SUCC2,
            &succ_body2(s),
            &s["sig_new"],
        )
}

/// The old identity's half of a v2 move: `by` is the hybrid key of its recovery key in force
/// after the named head.
pub fn succession2_signed_by(x: &Value, by: &str) -> bool {
    x.as_object()
        .is_some_and(|s| checked(by, tag::SUCC2, &succ_body2(s), &s["sig_old"]))
}

pub fn verify_succession2(x: &Value, new_cr: &Value, by: &str) -> bool {
    verify_succession2_new(x, new_cr) && succession2_signed_by(x, by)
}

/// A move as a profile write and a card carry it, in two sibling fields: `succ` and `succ_cr`.
pub fn read_succession(x: &Value) -> Option<(&Value, &Value)> {
    let fields = x.as_object()?;
    let (succ, succ_cr) = (fields.get("succ")?, fields.get("succ_cr")?);
    let shape = is_creation(succ_cr) && (is_succession1(succ) || is_succession2(succ));
    (shape && names(succ.as_object()?, succ_cr)).then_some((succ, succ_cr))
}

// ----- Badge proof -----

/// What the badge proof of an identity with a key chain signs.
pub fn binding_body2(sub: &str, ik: &str, head: &Head, ts: u64) -> Value {
    json!({ "sub": sub, "ik": ik, "head": { "n": head.n, "d": head.d }, "ts": ts })
}

pub fn binding_proof2(pk: &KeyPair, sub: &str, ik: &str, head: &Head, ts: u64) -> Option<String> {
    hybrid_sign_tagged(&pk.sk, tag::BIND, &binding_body2(sub, ik, head, ts))
}

/// Why a badge request with a chain was refused: it is over the bounds of a request, its chain
/// doesn't verify, its chain holds rival resets, or no head's primary signed the proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BindingError {
    Size,
    Chain(ChainError),
    Frozen,
    Proof,
}

/// The head a badge proof was signed for: a head of the chain of `ik` whose primary signed the
/// binding of `sub` to `ik` at that head and `ts`. The bounds are checked before any signature.
pub fn binding_head(
    sub: &str,
    ik: &str,
    ts: i64,
    proof: &str,
    cr: &Value,
    chain: &[Value],
) -> Result<Head, BindingError> {
    if !keys_fit(cr, chain) {
        return Err(BindingError::Size);
    }
    let read = verify(ik, cr, chain).map_err(BindingError::Chain)?;
    if read.frozen() {
        return Err(BindingError::Frozen);
    }
    let ts = u64::try_from(ts).map_err(|_| BindingError::Proof)?;
    let proof = json!(proof);
    let signed = |h: &Head| {
        read.primary_key(h)
            .is_some_and(|prim| checked(&prim.h, tag::BIND, &binding_body2(sub, ik, h, ts), &proof))
    };
    read.heads()
        .into_iter()
        .find(signed)
        .ok_or(BindingError::Proof)
}

/// The head of a badge request `{ik, ts, proof, cr, chain}` for the account `sub`, when it is
/// one a primary of the chain signed.
pub fn binding_head_of(sub: &str, request: &Value) -> Option<Head> {
    let req = request.as_object()?;
    let chain = req.get("chain")?.as_array()?;
    let (ik, ts) = (req.get("ik")?.as_str()?, int(req.get("ts")?)?);
    let proof = req.get("proof").filter(|p| is_hybrid_sig(p))?.as_str()?;
    binding_head(
        sub,
        ik,
        i64::try_from(ts).ok()?,
        proof,
        req.get("cr")?,
        chain,
    )
    .ok()
}

// ----- Safety number -----

/// What a safety number half hashes: the identity key, and for an identity made with a recovery
/// key also the digest of that key.
pub fn safety_key(ik: &str, rk: Option<&str>) -> Option<Vec<u8>> {
    let key = crate::keys::key_bytes(ik)?;
    match rk {
        None => Some(key.to_vec()),
        Some(rk) => Some([key.as_slice(), &sha256(&crate::keys::key_bytes(rk)?)].concat()),
    }
}

/// 30 digits from 5,200 rounds of SHA-512 over the key.
pub fn safety_half(ik: &str, rk: Option<&str>) -> Option<String> {
    use rchat_crypto::hash::sha512;
    let key = safety_key(ik, rk)?;
    let version = [0u8, u8::from(rk.is_some())];
    let mut h = sha512(&[version.as_slice(), &key, b"rchat-p2p"].concat());
    for _ in 0..5200 {
        h = sha512(&[h.as_slice(), &key].concat());
    }
    Some(
        h.chunks(5)
            .take(6)
            .map(|c| {
                let n = c.iter().fold(0u64, |n, b| n * 256 + u64::from(*b));
                format!("{:05}", n % 100_000)
            })
            .collect(),
    )
}

/// A hybrid key given as text, when it is one this build reads.
pub fn hybrid_bytes(keyh: &str) -> Option<Vec<u8>> {
    from_b64u(keyh).filter(|key| VerifyingKey::decode(key).is_ok())
}

/// The key id a creation record's field holds.
pub fn field_id<'a>(record: &'a Value, field: &str) -> Option<&'a str> {
    record.get(field).and_then(key_id_of)
}
