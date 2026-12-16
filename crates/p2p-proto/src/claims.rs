//! What one contact holds about an identity's protection: its creation-record state (known,
//! none, unknown) with the pending claims, the chain and the devices it trusts by the epoch
//! rule, the moves claimed for it (v1 with or without the new creation record, v2) with the
//! held ones, and the badge against the chain's heads. A state machine over verified records:
//! it signs nothing, stores nothing and applies no move by itself.

use serde_json::{Map, Value, json};

use crate::canonical::{canonical, int_at_least, int_of, is_int};
use crate::chain::{
    self, CHAIN_MAX, Chain, ChainKey, Head, is_chain_record, is_creation, is_revocation2,
    is_succession1, is_succession2, record_id, safety_half, succession2_signed_by, tag,
    verify_cert2, verify_profile2, verify_succession1, verify_succession2_new,
};
use crate::keys::{
    is_hybrid_of, is_key_id, verify_cert, verify_hybrid_tagged, verify_profile, verify_revocation,
    verify_succession, verify_tagged,
};
use crate::limits::registry;

pub const CLAIMS_MAX: usize = 4;
pub const HELD_MS: i64 = 30 * 86_400_000;
pub const HELD_RECORDS: usize = CHAIN_MAX as usize + 1;

pub const MANY_RECORDS: &str = "Many records claimed. Verify in person.";
pub const MANY_MOVES: &str = "Many moves claimed. Verify in person.";
pub const SCAN: &str = "Scan their code.";

/// What a contact knows of the identity's creation record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrState {
    Known,
    None,
    Unknown,
}

impl CrState {
    pub fn name(self) -> &'static str {
        match self {
            CrState::Known => "known",
            CrState::None => "none",
            CrState::Unknown => "unknown",
        }
    }

    fn read(x: &Value) -> Option<CrState> {
        match x.as_str()? {
            "known" => Some(CrState::Known),
            "none" => Some(CrState::None),
            "unknown" => Some(CrState::Unknown),
            _ => None,
        }
    }
}

/// Where a message came from: a contact code or card the user opened, the hello of a handshake
/// the user accepted, a QR or safety-number check done in person, a server introduction, or a
/// store an older version wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    Card,
    Hello,
    Qr,
    Safety,
    Server,
    Carried,
}

impl Src {
    pub fn name(self) -> &'static str {
        match self {
            Src::Card => "card",
            Src::Hello => "hello",
            Src::Qr => "qr",
            Src::Safety => "safety",
            Src::Server => "server",
            Src::Carried => "carried",
        }
    }

    pub fn read(name: &str) -> Option<Src> {
        [
            Src::Card,
            Src::Hello,
            Src::Qr,
            Src::Safety,
            Src::Server,
            Src::Carried,
        ]
        .into_iter()
        .find(|s| s.name() == name)
    }

    /// An in-person check.
    fn pins(self) -> bool {
        matches!(self, Src::Qr | Src::Safety)
    }

    fn direct(self) -> bool {
        matches!(self, Src::Card | Src::Hello | Src::Qr | Src::Safety)
    }

    /// A card or code the user opened, or an in-person check.
    fn scanned(self) -> bool {
        self == Src::Card || self.pins()
    }
}

/// What a contact keeps and reads back, from the account's limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaimLimits {
    pub certs2_kept: usize,
    pub revs2_kept: usize,
    pub profiles2_kept: usize,
    pub badges_held: usize,
    pub stored_records: usize,
    pub stored_v1: usize,
}

impl Default for ClaimLimits {
    fn default() -> ClaimLimits {
        let of = |name: &str| registry().range(name).map_or(0.0, |r| r.default) as usize;
        ClaimLimits {
            certs2_kept: of("contacts.certs2Kept"),
            revs2_kept: of("contacts.revs2Kept"),
            profiles2_kept: of("contacts.profiles2Kept"),
            badges_held: of("contacts.badgesHeld"),
            stored_records: of("contacts.storedRecords"),
            stored_v1: of("contacts.storedV1"),
        }
    }
}

/// Something heard about the identity.
#[derive(Clone, Debug, PartialEq)]
pub enum ClaimMsg {
    Cr(Value),
    Rec(Value),
    Cert1(Value),
    Rev1(Value),
    Profile1(Value),
    Cert2(Value),
    Rev2(Value),
    Profile2(Value),
    /// A move with the new identity's creation record beside it, and for a v2 the old chain a
    /// hello brings.
    Succ {
        succ: Value,
        succ_cr: Value,
        chain: Value,
    },
    /// The instance's badge token: the account, the identity and the head it was issued for.
    Badge(Value),
}

impl ClaimMsg {
    /// A message as `{k, ...}`. Nothing for a kind this version does not know.
    pub fn read(x: &Value) -> Option<ClaimMsg> {
        let field = |name: &str| x.get(name).cloned().unwrap_or(Value::Null);
        Some(match x.get("k")?.as_str()? {
            "cr" => ClaimMsg::Cr(field("cr")),
            "rec" => ClaimMsg::Rec(field("rec")),
            "cert1" => ClaimMsg::Cert1(field("cert")),
            "rev1" => ClaimMsg::Rev1(field("rev")),
            "profile1" => ClaimMsg::Profile1(field("profile")),
            "cert2" => ClaimMsg::Cert2(field("cert")),
            "rev2" => ClaimMsg::Rev2(field("rev")),
            "profile2" => ClaimMsg::Profile2(field("profile")),
            "succ" => ClaimMsg::Succ {
                succ: field("succ"),
                succ_cr: field("succ_cr"),
                chain: field("chain"),
            },
            "badge" => ClaimMsg::Badge(field("token")),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Warning {
    Impersonation,
    IkHot,
    Phrase,
    MoveDead,
}

impl Warning {
    pub fn code(self) -> &'static str {
        match self {
            Warning::Impersonation => "impersonation",
            Warning::IkHot => "ik-hot",
            Warning::Phrase => "phrase",
            Warning::MoveDead => "move-dead",
        }
    }

    fn read(x: &Value) -> Option<Warning> {
        [
            Warning::Impersonation,
            Warning::IkHot,
            Warning::Phrase,
            Warning::MoveDead,
        ]
        .into_iter()
        .find(|w| x.as_str() == Some(w.code()))
    }

    pub fn text(self, name: &str) -> String {
        match self {
            Warning::Impersonation => {
                format!("Someone may be impersonating {name}. Check their safety number.")
            }
            Warning::IkHot => {
                format!("Someone has {name}'s identity key. Ask them to move to a new identity.")
            }
            Warning::Phrase => {
                format!("Someone has {name}'s backup phrase. Ask them to move to a new identity.")
            }
            Warning::MoveDead => format!(
                "This move was signed with a backup phrase {name} has since replaced. Verify it in person."
            ),
        }
    }
}

/// A move claimed for the identity.
#[derive(Clone, Debug, PartialEq)]
pub struct SuccClaim {
    pub old: String,
    pub new: String,
    pub v: u8,
    pub succ: Value,
    /// The new identity's creation record; none for a v1 without one.
    pub cr: Option<Value>,
    /// v2: the head it names and the key in force there, which signed it.
    pub head: Option<Head>,
    pub by: Option<ChainKey>,
    pub direct: bool,
    pub legacy: bool,
    pub accepted: bool,
    pub verified: bool,
    /// Set once an accepted move was checked against the chain: whether its head or key died.
    pub dead: Option<bool>,
}

impl SuccClaim {
    fn value(&self) -> Value {
        let mut out = json!({ "old": self.old, "new": self.new, "v": self.v, "succ": self.succ });
        if let Some(cr) = &self.cr {
            out["cr"] = cr.clone();
        }
        if let Some(head) = &self.head {
            out["head"] = json!({ "n": head.n, "d": head.d });
        }
        if let Some(by) = &self.by {
            out["by"] = json!({ "id": by.id, "h": by.h });
        }
        out["direct"] = self.direct.into();
        for (name, on) in [
            ("legacy", self.legacy),
            ("accepted", self.accepted),
            ("verified", self.verified),
        ] {
            if on {
                out[name] = true.into();
            }
        }
        if let Some(dead) = self.dead {
            out["dead"] = dead.into();
        }
        out
    }

    fn read(x: &Value, ik: &str) -> Option<SuccClaim> {
        let c = x.as_object()?;
        let flag = |name: &str| match c.get(name) {
            None => Some(None),
            Some(Value::Bool(b)) => Some(Some(*b)),
            Some(_) => None,
        };
        let (accepted, verified, dead, legacy) = (
            flag("accepted")?,
            flag("verified")?,
            flag("dead")?,
            flag("legacy")?,
        );
        let direct = c.get("direct")?.as_bool()?;
        let new = c.get("new").filter(|n| is_key_id(n))?.as_str()?;
        let succ = c.get("succ")?;
        if c.get("old") != Some(&json!(ik)) || succ.get("old") != Some(&json!(ik)) {
            return None;
        }
        if succ.get("new") != Some(&json!(new)) {
            return None;
        }
        let v = c.get("v").and_then(Value::as_u64);
        let cr = c.get("cr");
        let mut claim = SuccClaim {
            old: ik.to_string(),
            new: new.to_string(),
            v: 1,
            succ: succ.clone(),
            cr: cr.cloned(),
            head: None,
            by: None,
            direct,
            legacy: legacy == Some(true),
            accepted: accepted == Some(true),
            verified: verified == Some(true),
            dead,
        };
        if claim.legacy {
            return (v == Some(1) && verify_succession(succ)).then_some(claim);
        }
        if v == Some(1) {
            return verify_succession1(succ, cr.unwrap_or(&Value::Null)).then_some(claim);
        }
        let head = c.get("head")?.as_object()?;
        let by = c.get("by")?.as_object()?;
        let shape = v == Some(2)
            && verify_succession2_new(succ, cr.unwrap_or(&Value::Null))
            && by.len() == 2
            && is_hybrid_of(by.get("id")?, by.get("h")?)
            && succession2_signed_by(succ, by.get("h")?.as_str()?);
        claim.v = 2;
        claim.head = Some(Head {
            n: int_at_least(head.get("n")?, 0)? as u64,
            d: head.get("d")?.as_str()?.to_string(),
        });
        claim.by = Some(ChainKey {
            id: by.get("id")?.as_str()?.to_string(),
            h: by.get("h")?.as_str()?.to_string(),
        });
        shape.then_some(claim)
    }
}

/// A v2 move that waits for the chain it names a head of.
#[derive(Clone, Debug, PartialEq)]
struct HeldSucc {
    succ: Value,
    cr: Value,
    chain: Vec<Value>,
    src: Src,
    at: i64,
}

impl HeldSucc {
    fn value(&self) -> Value {
        json!({
            "succ": self.succ, "cr": self.cr, "chain": self.chain,
            "src": self.src.name(), "at": self.at,
        })
    }

    fn read(x: &Value, ik: &str) -> Option<HeldSucc> {
        let (succ, cr) = (x.get("succ")?, x.get("cr")?);
        let chain = x.get("chain")?.as_array()?;
        let ok = verify_succession2_new(succ, cr)
            && succ["old"] == json!(ik)
            && chain.len() <= HELD_RECORDS
            && chain
                .iter()
                .all(|r| is_chain_record(r) && r["ik"] == json!(ik));
        ok.then_some(HeldSucc {
            succ: succ.clone(),
            cr: cr.clone(),
            chain: chain.clone(),
            src: Src::read(x.get("src")?.as_str()?)?,
            at: int_at_least(x.get("at")?, 0)?,
        })
    }

    fn head(&self) -> Head {
        Head {
            n: whole(&self.succ["head"]["n"]).unwrap_or(0),
            d: self.succ["head"]["d"].as_str().unwrap_or("").to_string(),
        }
    }
}

/// A claim the user may accept, verify or undo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaimRef {
    Cr(String),
    Succ(String),
}

/// What waits unchecked: v2 moves, chain records and badge tokens.
#[derive(Clone, Debug, PartialEq)]
pub struct Held {
    pub succ: Vec<Value>,
    pub recs: Vec<Value>,
    pub badges: Vec<Value>,
}

/// A whole number that is not negative.
fn whole(x: &Value) -> Option<u64> {
    int_of(x).and_then(|n| u64::try_from(n).ok())
}

fn head_in(chain: &Chain, d: &str) -> Option<Head> {
    if record_id(chain.creation()).as_deref() == Some(d) {
        return Some(Head {
            n: 0,
            d: d.to_string(),
        });
    }
    let n = whole(chain.record(d)?.get("n")?)?;
    Some(Head {
        n,
        d: d.to_string(),
    })
}

fn field<'a>(x: &'a Value, name: &str) -> &'a str {
    x.get(name).and_then(Value::as_str).unwrap_or("")
}

fn id_of(record: &Value) -> String {
    record_id(record).unwrap_or_default()
}

/// Copies of one record may differ in their signatures.
fn copy_of(r: &Value) -> String {
    format!("{} {} {}", id_of(r), field(r, "sig"), field(r, "sig_next"))
}

fn rev_of(r: &Value) -> String {
    format!(
        "{} {} {} {} {} {}",
        field(r, "dk"),
        field(r, "pk"),
        int_of(&r["n"]).unwrap_or(-1),
        int_of(&r["revoked_at"]).unwrap_or(-1),
        field(r, "successor"),
        field(r, "sig")
    )
}

/// A v1 move's old half: the old identity key signed it, whoever signed the new half. Both
/// forms: without the new creation record (an Ed25519 signature), and the one that names it (a
/// hybrid one).
fn signed_by_old(x: &Value) -> bool {
    let Some(s) = x.as_object() else { return false };
    if is_succession1(x) {
        let body = json!({
            "v": s["v"], "old": s["old"], "oldh": s["oldh"], "new": s["new"],
            "new_cr": s["new_cr"], "at": s["at"],
        });
        return verify_hybrid_tagged(field(x, "oldh"), tag::SUCC1, &body, &s["sig_old"]);
    }
    let get = |name: &str| s.get(name).unwrap_or(&Value::Null);
    let shape = is_int(get("v"), 1)
        && is_key_id(get("old"))
        && is_key_id(get("new"))
        && int_at_least(get("at"), 0).is_some()
        && !s.contains_key("new_cr");
    let body = json!({ "v": get("v"), "old": get("old"), "new": get("new"), "at": get("at") });
    shape && verify_tagged(field(x, "old"), tag::SUCC1, &body, get("sig_old"))
}

fn v1_ok(kind: &str, ik: &str, x: &Value) -> bool {
    let signed = x
        .as_object()
        .is_some_and(|o| o.get("sig").is_some_and(Value::is_string));
    if !signed || canonical(x).is_none() {
        return false;
    }
    match kind {
        "cert" => verify_cert(x, Some(ik)),
        "revoke" => verify_revocation(x, Some(ik)),
        _ => verify_profile(x, Some(ik)),
    }
}

fn cut<T>(xs: &mut Vec<T>, max: usize) {
    while xs.len() > max {
        xs.remove(0);
    }
}

/// The claim a held record is for: the creation record its `prev` path reaches through the held
/// records, or '' when it reaches none.
fn bucket_of(claims: &[Value], recs: &[Value], x: &Value) -> String {
    let by_d = |d: &str| recs.iter().find(|r| id_of(r) == d);
    let mut p = field(x, "prev").to_string();
    for _ in 0..=CHAIN_MAX {
        match by_d(&p) {
            Some(r) => p = field(r, "prev").to_string(),
            None => break,
        }
    }
    match claims.iter().any(|c| id_of(c) == p) {
        true => p,
        false => String::new(),
    }
}

/// What an unknown contact holds once `r` is placed, or nothing when `r` is refused. At most
/// [`HELD_RECORDS`] chain records per pending claim and as many again that reach no claim,
/// counting copies, counted after `r` is placed: a record moves to a claim when its parent
/// arrives. Over the cap a claim drops a record that doesn't verify under it, `r` first and then
/// the oldest, with what then reaches no claim; when every one verifies, `r` is refused.
fn place_held(claims: &[Value], held: &[Value], r: &Value) -> Option<Vec<Value>> {
    let loose: Vec<usize> = (0..held.len())
        .filter(|i| bucket_of(claims, held, &held[*i]).is_empty())
        .collect();
    // Each record with its place before `r` came (`r` itself has none).
    let mut recs: Vec<(Option<usize>, Value)> = held
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, x)| (Some(i), x))
        .collect();
    recs.push((None, r.clone()));
    loop {
        let values: Vec<Value> = recs.iter().map(|(_, x)| x.clone()).collect();
        let buckets: Vec<String> = values
            .iter()
            .map(|x| bucket_of(claims, &values, x))
            .collect();
        let mut order: Vec<&String> = Vec::new();
        for b in &buckets {
            if !order.contains(&b) {
                order.push(b);
            }
        }
        let over = order
            .into_iter()
            .find(|b| buckets.iter().filter(|x| x == b).count() > HELD_RECORDS)
            .cloned();
        let Some(over) = over else {
            return Some(values);
        };
        let mine: Vec<usize> = (0..recs.len()).filter(|i| buckets[*i] == over).collect();
        let claim = claims.iter().find(|c| id_of(c) == over);
        let view = claim.and_then(|c| chain::read(c, &values).ok());
        let newest = recs.len() - 1;
        let gone = match &view {
            Some(view) => match mine.contains(&newest) && !view.verifies(r) {
                true => Some(newest),
                false => mine.iter().copied().find(|i| !view.verifies(&values[*i])),
            },
            None => mine
                .iter()
                .copied()
                .find(|i| *i != newest && !recs[*i].0.is_some_and(|at| loose.contains(&at))),
        };
        match gone {
            Some(i) if i != newest => {
                recs.remove(i);
            }
            _ => return None,
        }
    }
}

/// Stored held records in an order that places each after the held record its `prev` names.
fn parents_first(recs: &[Value]) -> Vec<Value> {
    let depth = |x: &Value| {
        let mut n = 0;
        let mut p = field(x, "prev").to_string();
        while n <= CHAIN_MAX {
            match recs.iter().find(|r| id_of(r) == p) {
                Some(r) => p = field(r, "prev").to_string(),
                None => break,
            }
            n += 1;
        }
        n
    };
    let mut order: Vec<(u64, usize)> = recs
        .iter()
        .enumerate()
        .map(|(i, r)| (depth(r), i))
        .collect();
    order.sort();
    order.into_iter().map(|(_, i)| recs[i].clone()).collect()
}

/// A badge token against the chain a contact holds for its identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TokenVerdict {
    Take,
    Wait,
    Ignore,
}

impl TokenVerdict {
    pub fn name(self) -> &'static str {
        match self {
            TokenVerdict::Take => "take",
            TokenVerdict::Wait => "wait",
            TokenVerdict::Ignore => "ignore",
        }
    }
}

fn token_head(tok: &Value) -> Option<(u64, &str)> {
    let head = tok.get("head")?;
    Some((whole(head.get("n")?)?, head.get("d")?.as_str()?))
}

/// With no chain, any token is taken; else a token with no head is ignored, as is one whose
/// head is older than a record held and one naming an unknown head that isn't deeper; a deeper
/// unknown head waits for the chain.
pub fn token_ok(tok: &Value, view: Option<&Chain>) -> TokenVerdict {
    let Some(view) = view else {
        return TokenVerdict::Take;
    };
    let Some((n, d)) = token_head(tok) else {
        return TokenVerdict::Ignore;
    };
    let Some(h) = head_in(view, d) else {
        return match n > view.top() {
            true => TokenVerdict::Wait,
            false => TokenVerdict::Ignore,
        };
    };
    match view.counts(&h.d) && h.n >= view.top() && h.n == n {
        true => TokenVerdict::Take,
        false => TokenVerdict::Ignore,
    }
}

fn token_shape(x: &Value) -> bool {
    let Some(t) = x.as_object() else { return false };
    let head = t.get("head");
    t.get("sub").is_some_and(Value::is_string)
        && t.get("ik").is_some_and(is_key_id)
        && t.get("iat").is_some_and(|i| int_at_least(i, 0).is_some())
        && head.is_none_or(|h| {
            h.get("n").is_some_and(|n| int_at_least(n, 0).is_some())
                && h.get("d").is_some_and(Value::is_string)
        })
}

/// What a contact holds about one identity.
#[derive(Clone, Debug)]
pub struct ContactClaims {
    ik: String,
    st: CrState,
    cr: Option<Value>,
    /// Chain records by copy, in the order they came.
    recs: Vec<(String, Value)>,
    certs1: Vec<String>,
    revs1: Vec<String>,
    certs2: Vec<Value>,
    revs2: Vec<Value>,
    profiles2: Vec<Value>,
    /// A record signed by the identity key other than the creation record and the creating
    /// device's v1 certificate.
    proof: bool,
    pending: Vec<Value>,
    cr_overflow: bool,
    /// Chain records an unknown contact holds for whichever claim is pinned.
    held_recs: Vec<Value>,
    succ: Vec<SuccClaim>,
    succ_overflow: bool,
    held_succ: Vec<HeldSucc>,
    warning: Option<Warning>,
    badge: Option<Value>,
    badge_todo: Vec<Value>,
    now: i64,
    lim: ClaimLimits,
}

impl ContactClaims {
    /// A contact of identity `ik`, first heard of from `src` with the messages `first`.
    pub fn new(
        ik: &str,
        src: Src,
        first: &[ClaimMsg],
        now: i64,
        lim: ClaimLimits,
    ) -> ContactClaims {
        let mut c = ContactClaims {
            ik: ik.to_string(),
            st: CrState::Unknown,
            cr: None,
            recs: Vec::new(),
            certs1: Vec::new(),
            revs1: Vec::new(),
            certs2: Vec::new(),
            revs2: Vec::new(),
            profiles2: Vec::new(),
            proof: false,
            pending: Vec::new(),
            cr_overflow: false,
            held_recs: Vec::new(),
            succ: Vec::new(),
            succ_overflow: false,
            held_succ: Vec::new(),
            warning: None,
            badge: None,
            badge_todo: Vec::new(),
            now,
            lim,
        };
        let cr = first
            .iter()
            .position(|m| matches!(m, ClaimMsg::Cr(cr) if c.cr_ok(cr)));
        c.st = match (src, cr) {
            (Src::Carried, _) => CrState::Unknown,
            (src, Some(_)) if src.direct() => CrState::Known,
            _ => match first.iter().any(|m| c.signed_by_ik(m) && c.proves(m)) {
                true => CrState::None,
                false => CrState::Unknown,
            },
        };
        if let (CrState::Known, Some(at)) = (c.st, cr)
            && let ClaimMsg::Cr(value) = &first[at]
        {
            c.cr = Some(value.clone());
        }
        for (i, m) in first.iter().enumerate() {
            if !(c.st == CrState::Known && Some(i) == cr) {
                c.receive(m, src, now);
            }
        }
        c
    }

    fn cr_ok(&self, c: &Value) -> bool {
        is_creation(c) && c["ik"] == json!(self.ik)
    }

    fn rec_ok(&self, r: &Value) -> bool {
        is_chain_record(r) && r["ik"] == json!(self.ik)
    }

    /// A v1 record of this identity whose signature by the identity key verifies.
    fn signed_by_ik(&self, m: &ClaimMsg) -> bool {
        match m {
            ClaimMsg::Profile1(p) => v1_ok("profile", &self.ik, p),
            ClaimMsg::Rev1(r) => v1_ok("revoke", &self.ik, r),
            ClaimMsg::Cert1(c) => v1_ok("cert", &self.ik, c),
            ClaimMsg::Succ { succ, .. } => {
                succ.is_object() && succ.get("old") == Some(&json!(self.ik)) && signed_by_old(succ)
            }
            _ => false,
        }
    }

    /// Proof that the identity key is in use: a record it signed other than the creation record
    /// and the creating device's v1 certificate (a second, different v1 certificate counts).
    fn proves(&self, m: &ClaimMsg) -> bool {
        match m {
            ClaimMsg::Cert1(c) => {
                !self.certs1.is_empty() && !self.certs1.iter().any(|d| d == field(c, "dk"))
            }
            ClaimMsg::Profile1(_) | ClaimMsg::Rev1(_) | ClaimMsg::Succ { .. } => true,
            _ => false,
        }
    }

    pub fn receive(&mut self, m: &ClaimMsg, src: Src, now: i64) {
        self.now = now;
        self.held_succ.retain(|x| now - x.at < HELD_MS);
        let by_ik = self.signed_by_ik(m);
        if by_ik && !self.proof && self.proves(m) {
            self.on_proof();
        }
        match m {
            ClaimMsg::Cr(cr) => self.on_cr(cr, src),
            ClaimMsg::Rec(rec) => {
                if !self.rec_ok(rec) {
                    return;
                }
                match self.st {
                    CrState::Known => {
                        if self.add_rec(rec) {
                            self.grew();
                        }
                        self.retry_succ();
                    }
                    CrState::Unknown => self.hold(rec),
                    CrState::None => {}
                }
            }
            ClaimMsg::Cert1(cert) => {
                let dk = field(cert, "dk").to_string();
                if by_ik && !self.certs1.contains(&dk) {
                    self.certs1.push(dk);
                }
            }
            ClaimMsg::Rev1(rev) => {
                let dk = field(rev, "dk").to_string();
                if by_ik && !self.revs1.contains(&dk) {
                    self.revs1.push(dk);
                }
            }
            ClaimMsg::Profile1(_) => {}
            ClaimMsg::Cert2(cert) => {
                if verify_cert2(cert, Some(&self.ik)) {
                    self.add_cert2(cert);
                }
            }
            ClaimMsg::Rev2(rev) => {
                if is_revocation2(rev, Some(&self.ik)) {
                    self.add_rev2(rev);
                }
            }
            ClaimMsg::Profile2(profile) => {
                if verify_profile2(profile, Some(&self.ik)) {
                    self.add_profile2(profile);
                }
            }
            ClaimMsg::Succ {
                succ,
                succ_cr,
                chain,
            } => self.on_succession(succ, succ_cr, chain, src),
            ClaimMsg::Badge(token) => self.on_badge(token),
        }
    }

    // ----- The creation-record state -----

    fn on_proof(&mut self) {
        self.proof = true;
        self.held_succ.clear();
        match self.st {
            CrState::Unknown => {
                if !self.pending.is_empty() {
                    self.warning = Some(Warning::IkHot);
                }
                self.pending.clear();
                self.held_recs.clear();
                self.st = CrState::None;
            }
            CrState::Known => {
                self.warning = Some(Warning::IkHot);
                self.cr = None;
                self.recs.clear();
                self.st = CrState::None;
            }
            CrState::None => {}
        }
    }

    fn on_cr(&mut self, c: &Value, src: Src) {
        if !self.cr_ok(c) {
            return;
        }
        let d = id_of(c);
        match self.st {
            CrState::Known => {
                if self.cr.as_ref().map(id_of) != Some(d) {
                    self.warning = Some(Warning::Impersonation);
                }
                return;
            }
            CrState::None => {
                self.warning = Some(Warning::IkHot);
                return;
            }
            CrState::Unknown => {}
        }
        if src.pins() {
            return self.pin(c);
        }
        if !self.pending.iter().any(|x| id_of(x) == d) {
            if self.pending.len() >= CLAIMS_MAX && src != Src::Card {
                self.cr_overflow = true;
                return;
            }
            self.pending.push(c.clone());
        }
        if self.pending.len() > 1 {
            self.warning = Some(Warning::Impersonation);
        }
    }

    fn pin(&mut self, c: &Value) {
        self.st = CrState::Known;
        self.cr = Some(c.clone());
        self.pending.clear();
        self.warning = None;
        let held = std::mem::take(&mut self.held_recs);
        // What attaches goes in first, so the slots for records that don't attach yet never
        // push it out.
        if let Ok(view) = chain::read(c, &held) {
            for r in held.iter().filter(|r| view.verifies(r)) {
                self.add_rec(r);
            }
            for r in held.iter().filter(|r| !view.verifies(r)) {
                self.add_rec(r);
            }
        }
        if self.chain().is_some_and(|c| c.frozen()) {
            self.warning = Some(Warning::Phrase);
        }
        self.retry_succ();
    }

    fn hold(&mut self, r: &Value) {
        let copy = copy_of(r);
        if self.held_recs.iter().any(|x| copy_of(x) == copy) {
            return;
        }
        if let Some(placed) = place_held(&self.pending, &self.held_recs, r) {
            self.held_recs = placed;
        }
    }

    /// A known contact keeps every record that attaches, and the newest [`HELD_RECORDS`] that
    /// don't yet.
    fn add_rec(&mut self, r: &Value) -> bool {
        let key = copy_of(r);
        if self.recs.iter().any(|(k, _)| *k == key) {
            return false;
        }
        self.recs.push((key, r.clone()));
        let Some(view) = self.chain() else {
            return true;
        };
        if view.verifies(r) {
            return true;
        }
        let loose: Vec<usize> = (0..self.recs.len())
            .filter(|i| !view.verifies(&self.recs[*i].1))
            .collect();
        if loose.len() > HELD_RECORDS {
            self.recs.remove(loose[0]);
        }
        true
    }

    fn grew(&mut self) {
        if self.chain().is_some_and(|c| c.frozen()) {
            self.warning = Some(Warning::Phrase);
        }
        self.drop_stale_badge();
        self.retry_badges();
        self.drop_dead_succ();
    }

    /// The user's Accept of a pending creation-record claim: only while it is the only one.
    fn accept_cr(&mut self, id: &str) -> bool {
        if self.st != CrState::Unknown || self.pending.len() != 1 || id_of(&self.pending[0]) != id {
            return false;
        }
        let c = self.pending[0].clone();
        self.pin(&c);
        true
    }

    /// The chain a known contact holds.
    pub fn chain(&self) -> Option<Chain> {
        let cr = self.cr.as_ref()?;
        chain::read(cr, self.recs.iter().map(|(_, r)| r)).ok()
    }

    // ----- Devices, the name and the safety number -----

    /// The devices this contact trusts. A known contact: the head's devices by the epoch rule,
    /// none after rival resets. Otherwise v1 certificates minus v1 revocations.
    pub fn trusted(&self) -> Vec<String> {
        match self.chain() {
            Some(view) => view.trusted_devices(
                self.certs1.iter().map(String::as_str),
                &self.certs2,
                &self.revs2,
            ),
            None => {
                let mut out: Vec<String> = self
                    .certs1
                    .iter()
                    .filter(|d| !self.revs1.contains(d))
                    .cloned()
                    .collect();
                out.sort();
                out
            }
        }
    }

    /// The chains whose keys sign v2 records: the known one, or while unknown each pending
    /// claim's with the held records.
    fn views(&self) -> Vec<Chain> {
        if let Some(view) = self.chain() {
            return vec![view];
        }
        match self.st {
            CrState::Unknown => self
                .pending
                .iter()
                .filter_map(|c| chain::read(c, &self.held_recs).ok())
                .collect(),
            CrState::Known | CrState::None => Vec::new(),
        }
    }

    /// Past its cap a list drops, oldest first, what counts at no head of the chain (while
    /// unknown, of a pending claim's), then the oldest of the rest.
    fn prune(
        views: &[Chain],
        xs: &mut Vec<Value>,
        max: usize,
        counts: impl Fn(&Chain, &Value) -> bool,
    ) {
        let mut i = 0;
        while i < xs.len() && xs.len() > max {
            match views.iter().any(|view| counts(view, &xs[i])) {
                true => i += 1,
                false => {
                    xs.remove(i);
                }
            }
        }
        cut(xs, max);
    }

    fn add_cert2(&mut self, c: &Value) {
        let same = |x: &Value| {
            x["dk"] == c["dk"] && int_of(&x["n"]) == int_of(&c["n"]) && x["pk"] == c["pk"]
        };
        if self.certs2.iter().any(same) {
            return;
        }
        self.certs2.push(c.clone());
        let max = self.lim.certs2_kept;
        if self.certs2.len() > max {
            let views = self.views();
            Self::prune(&views, &mut self.certs2, max, |view, x| view.at_head(x));
        }
    }

    /// A v2 revocation's signer is worked out when the devices are read: it may be a recovery
    /// key the contact doesn't hold yet. One that no key verifies counts at no head, so it
    /// never pushes out one that counts.
    fn add_rev2(&mut self, r: &Value) {
        let key = rev_of(r);
        if self.revs2.iter().any(|x| rev_of(x) == key) {
            return;
        }
        self.revs2.push(r.clone());
        let max = self.lim.revs2_kept;
        if self.revs2.len() > max {
            let views = self.views();
            Self::prune(&views, &mut self.revs2, max, |view, x| {
                view.heads().iter().any(|h| view.revokes(h, x))
            });
        }
    }

    fn add_profile2(&mut self, p: &Value) {
        let same = |x: &Value| int_of(&x["n"]) == int_of(&p["n"]) && x["pk"] == p["pk"];
        if let Some(at) = self.profiles2.iter().position(same) {
            if int_of(&self.profiles2[at]["updated"]) < int_of(&p["updated"]) {
                self.profiles2[at] = p.clone();
            }
            return;
        }
        self.profiles2.push(p.clone());
        let max = self.lim.profiles2_kept;
        if self.profiles2.len() > max {
            let views = self.views();
            Self::prune(&views, &mut self.profiles2, max, |view, x| view.at_head(x));
        }
    }

    /// The name shown: a protected identity's latest v2 profile of the current epoch, else the
    /// card's name.
    pub fn name<'a>(&'a self, card_name: Option<&'a str>) -> Option<&'a str> {
        let Some(view) = self.chain() else {
            return card_name;
        };
        let mut latest: Option<&Value> = None;
        for p in self.profiles2.iter().filter(|p| view.at_head(p)) {
            if latest.is_none_or(|l| int_of(&p["updated"]) > int_of(&l["updated"])) {
                latest = Some(p);
            }
        }
        latest.and_then(|p| p["name"].as_str()).or(card_name)
    }

    /// The half the safety number screen compares: a known record's, the single pending claim's
    /// (a match is Verify), the identity key's once proof says it is in use; otherwise none, and
    /// the screen says to scan their code.
    pub fn half(&self) -> Option<String> {
        let rk = |cr: &Value| cr["rk"].as_str().map(str::to_string);
        match self.st {
            CrState::Known => safety_half(&self.ik, rk(self.cr.as_ref()?).as_deref()),
            CrState::None => safety_half(&self.ik, None),
            CrState::Unknown => match &self.pending[..] {
                [only] => safety_half(&self.ik, rk(only).as_deref()),
                _ => None,
            },
        }
    }

    // ----- Succession claims -----

    fn on_succession(&mut self, succ: &Value, succ_cr: &Value, chain: &Value, src: Src) {
        let ours = succ.is_object()
            && succ.get("old") == Some(&json!(self.ik))
            && succ.get("new").is_some_and(is_key_id);
        if !ours {
            return;
        }
        let claim = |v: u8, cr: Option<&Value>, legacy: bool| SuccClaim {
            old: self.ik.clone(),
            new: field(succ, "new").to_string(),
            v,
            succ: succ.clone(),
            cr: cr.cloned(),
            head: None,
            by: None,
            direct: src.scanned(),
            legacy,
            accepted: false,
            verified: false,
            dead: None,
        };
        if verify_succession(succ) {
            return self.add_succ(claim(1, None, true));
        }
        if is_succession1(succ) {
            if verify_succession1(succ, succ_cr) {
                self.add_succ(claim(1, Some(succ_cr), false));
            }
            return;
        }
        if !is_succession2(succ) {
            return;
        }
        let chain: Vec<Value> = chain
            .as_array()
            .map(|list| {
                list.iter()
                    .filter(|r| self.rec_ok(r))
                    .take(HELD_RECORDS)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        let well_formed = verify_succession2_new(succ, succ_cr);
        let held = HeldSucc {
            succ: succ.clone(),
            cr: succ_cr.clone(),
            chain,
            src,
            at: self.now,
        };
        if well_formed && self.st == CrState::Unknown {
            return self.hold_succ(held);
        }
        if self.st == CrState::Known && well_formed {
            self.on_succ2(held);
        }
    }

    /// A v2 at a known contact: the chain records it carries are stored like any others; it
    /// counts while its head counts, signed by the key in force there; after rival resets each
    /// branch's key may sign. A head the contact doesn't hold yet holds the claim.
    fn on_succ2(&mut self, x: HeldSucc) {
        let mut grew = false;
        for r in &x.chain {
            grew |= self.add_rec(r);
        }
        if grew {
            self.grew();
        }
        let Some(view) = self.chain() else { return };
        let named = x.head();
        let Some(h) = head_in(&view, &named.d) else {
            return self.hold_succ(x);
        };
        if h.n != named.n {
            return;
        }
        let Some(by) = view.in_force_key(&h).cloned() else {
            return;
        };
        if !succession2_signed_by(&x.succ, &by.h) {
            return;
        }
        let alive = view.counts(&h.d)
            && !view.dead_key(&by.id)
            && view.heads().iter().any(|t| view.under(&h.d, &t.d));
        if !view.frozen() && !alive {
            return;
        }
        self.add_succ(SuccClaim {
            old: field(&x.succ, "old").to_string(),
            new: field(&x.succ, "new").to_string(),
            v: 2,
            succ: x.succ.clone(),
            cr: Some(x.cr.clone()),
            head: Some(h),
            by: Some(by),
            direct: x.src.scanned(),
            legacy: false,
            accepted: false,
            verified: false,
            dead: None,
        });
    }

    /// A bounded list, never first-in-first-out: one claim per new identity, the first ones
    /// kept; past the cap a claim is dropped, except from a card or QR of the new identity the
    /// user scanned.
    fn add_succ(&mut self, c: SuccClaim) {
        if self.succ.iter().any(|x| x.new == c.new) {
            return;
        }
        if self.succ.len() >= CLAIMS_MAX && !c.direct {
            self.succ_overflow = true;
            return;
        }
        self.succ.push(c);
    }

    /// Held v2 claims are unchecked, so anyone can make them: when the list is full the oldest
    /// goes, and they never block a claim that checks.
    fn hold_succ(&mut self, x: HeldSucc) {
        let same =
            |y: &HeldSucc| y.succ["sig_old"] == x.succ["sig_old"] && y.succ["new"] == x.succ["new"];
        if self.held_succ.iter().any(same) {
            return;
        }
        if self.held_succ.len() >= CLAIMS_MAX && !x.src.scanned() {
            self.succ_overflow = true;
            self.held_succ.remove(0);
        }
        self.held_succ.push(x);
    }

    /// Re-checks the held v2 claims once the contact is known: when a claim is pinned, and on
    /// each new chain record.
    fn retry_succ(&mut self) {
        if self.st != CrState::Known || self.held_succ.is_empty() {
            return;
        }
        for x in std::mem::take(&mut self.held_succ) {
            let Some(cr) = &self.cr else { return };
            let all = self.recs.iter().map(|(_, r)| r).chain(&x.chain);
            let reaches =
                chain::read(cr, all).is_ok_and(|view| head_in(&view, &x.head().d).is_some());
            match reaches {
                true => self.on_succ2(x),
                false => self.held_succ.push(x),
            }
        }
    }

    fn succ_alive(c: &SuccClaim, view: &Chain) -> bool {
        let (2, false, Some(head), Some(by)) = (c.v, view.frozen(), &c.head, &c.by) else {
            return true;
        };
        let Some(h) = head_in(view, &head.d) else {
            return true;
        };
        view.counts(&h.d)
            && !view.dead_key(&by.id)
            && view.heads().iter().any(|t| view.under(&h.d, &t.d))
    }

    /// A record that arrives later and kills a v2's head or key drops a claim the user hasn't
    /// accepted; an accepted, unverified one stays listed, marked dead; a verified one stays as
    /// it is.
    fn drop_dead_succ(&mut self) {
        let Some(view) = self.chain() else { return };
        for c in self.succ.iter_mut().filter(|c| c.accepted && !c.verified) {
            let dead = !Self::succ_alive(c, &view);
            if dead && c.dead != Some(true) {
                self.warning = Some(Warning::MoveDead);
            }
            c.dead = Some(dead);
        }
        self.succ
            .retain(|c| c.accepted || Self::succ_alive(c, &view));
    }

    // ----- The user's choices -----

    /// Accept: a pending creation record (while it is the only one) is pinned; a move is merged
    /// onto the successor's request, unverified. A dead move can't be accepted.
    pub fn accept(&mut self, claim: &ClaimRef) -> bool {
        match claim {
            ClaimRef::Cr(id) => self.accept_cr(id),
            ClaimRef::Succ(new) => match self.succ.iter_mut().find(|x| x.new == *new) {
                Some(c) if c.dead != Some(true) => {
                    c.accepted = true;
                    true
                }
                _ => false,
            },
        }
    }

    /// Verify, after an in-person check: pins a pending creation record whatever else is
    /// claimed, or merges a move with the verified mark, which also brings a dead move back.
    pub fn verify(&mut self, claim: &ClaimRef) -> bool {
        match claim {
            ClaimRef::Cr(id) => {
                let found = self.pending.iter().find(|x| id_of(x) == *id).cloned();
                match (self.st, found) {
                    (CrState::Unknown, Some(c)) => {
                        self.pin(&c);
                        true
                    }
                    _ => false,
                }
            }
            ClaimRef::Succ(new) => match self.succ.iter_mut().find(|x| x.new == *new) {
                Some(c) => {
                    c.accepted = true;
                    c.verified = true;
                    c.dead = Some(false);
                    true
                }
                None => false,
            },
        }
    }

    /// Undo reverses the merge of a move: it is a claim again, or gone when its head or key
    /// died.
    pub fn undo(&mut self, claim: &ClaimRef) -> bool {
        let ClaimRef::Succ(new) = claim else {
            return false;
        };
        let Some(at) = self.succ.iter().position(|x| x.new == *new && x.accepted) else {
            return false;
        };
        let c = &mut self.succ[at];
        c.accepted = false;
        c.verified = false;
        c.dead = None;
        if self
            .chain()
            .is_some_and(|view| !Self::succ_alive(&self.succ[at], &view))
        {
            self.succ.remove(at);
        }
        true
    }

    /// What waits unchecked.
    pub fn held(&self) -> Held {
        let recs = match self.chain() {
            Some(view) => self
                .recs
                .iter()
                .filter(|(_, r)| !view.verifies(r))
                .map(|(_, r)| r.clone())
                .collect(),
            None => self.held_recs.clone(),
        };
        Held {
            succ: self.held_succ.iter().map(|x| x.succ.clone()).collect(),
            recs,
            badges: self.badge_todo.clone(),
        }
    }

    pub fn warnings(&self, name: &str) -> Vec<String> {
        let mut out: Vec<String> = self.warning.iter().map(|w| w.text(name)).collect();
        if self.cr_overflow {
            out.push(MANY_RECORDS.to_string());
        }
        if self.succ_overflow {
            out.push(MANY_MOVES.to_string());
        }
        out
    }

    // ----- The badge -----

    fn on_badge(&mut self, tok: &Value) {
        if tok.get("ik") != Some(&json!(self.ik)) {
            return;
        }
        let view = self.chain();
        match token_ok(tok, view.as_ref()) {
            TokenVerdict::Wait => {
                self.badge_todo.push(tok.clone());
                cut(&mut self.badge_todo, self.lim.badges_held);
            }
            TokenVerdict::Ignore => {}
            TokenVerdict::Take => {
                let n = |t: &Value| token_head(t).map_or(-1, |(n, _)| n as i64);
                let newer = match &self.badge {
                    None => true,
                    Some(have) => {
                        (view.is_some() && n(have) < n(tok))
                            || int_of(&tok["iat"]) > int_of(&have["iat"])
                    }
                };
                if newer {
                    self.badge = Some(tok.clone());
                }
            }
        }
    }

    fn drop_stale_badge(&mut self) {
        let Some(view) = self.chain() else { return };
        let stale = self.badge.as_ref().is_some_and(|b| {
            token_head(b).is_some() && token_ok(b, Some(&view)) != TokenVerdict::Take
        });
        if stale {
            self.badge = None;
        }
    }

    fn retry_badges(&mut self) {
        for tok in std::mem::take(&mut self.badge_todo) {
            self.on_badge(&tok);
        }
    }

    // ----- What it shows -----

    /// Moves the contact's clock: held claims expire against it.
    pub fn set_now(&mut self, now: i64) {
        self.now = now;
    }

    pub fn ik(&self) -> &str {
        &self.ik
    }

    pub fn state(&self) -> CrState {
        self.st
    }

    pub fn proof(&self) -> bool {
        self.proof
    }

    pub fn warning(&self) -> Option<Warning> {
        self.warning
    }

    pub fn creation(&self) -> Option<&Value> {
        self.cr.as_ref()
    }

    /// The chain records held, in the order they came.
    pub fn records(&self) -> impl Iterator<Item = &Value> {
        self.recs.iter().map(|(_, r)| r)
    }

    /// The creation records claimed for an unknown contact.
    pub fn pending(&self) -> &[Value] {
        &self.pending
    }

    /// The moves claimed.
    pub fn moves(&self) -> &[SuccClaim] {
        &self.succ
    }

    pub fn badge(&self) -> Option<&Value> {
        self.badge.as_ref()
    }

    // ----- Storage -----

    /// What a contact stores of its claims.
    pub fn to_value(&self) -> Value {
        let mut out = Map::new();
        out.insert("v".into(), 1.into());
        out.insert("ik".into(), self.ik.clone().into());
        out.insert("st".into(), self.st.name().into());
        if let Some(cr) = &self.cr {
            out.insert("cr".into(), cr.clone());
        }
        let recs: Vec<&Value> = self.recs.iter().map(|(_, r)| r).collect();
        out.insert("recs".into(), json!(recs));
        out.insert("certs1".into(), json!(self.certs1));
        out.insert("revs1".into(), json!(self.revs1));
        out.insert("certs2".into(), json!(self.certs2));
        out.insert("revs2".into(), json!(self.revs2));
        out.insert("profiles2".into(), json!(self.profiles2));
        out.insert("proof".into(), self.proof.into());
        out.insert("pending".into(), json!(self.pending));
        out.insert("crOverflow".into(), self.cr_overflow.into());
        out.insert("heldRecs".into(), json!(self.held_recs));
        let succ: Vec<Value> = self.succ.iter().map(SuccClaim::value).collect();
        out.insert("succ".into(), json!(succ));
        out.insert("succOverflow".into(), self.succ_overflow.into());
        let held: Vec<Value> = self.held_succ.iter().map(HeldSucc::value).collect();
        out.insert("heldSucc".into(), json!(held));
        out.insert(
            "warning".into(),
            self.warning.map_or(Value::Null, |w| w.code().into()),
        );
        if let Some(badge) = &self.badge {
            out.insert("badge".into(), badge.clone());
        }
        out.insert("badgeTodo".into(), json!(self.badge_todo));
        out.insert("now".into(), self.now.into());
        Value::Object(out)
    }

    /// Reads what [`ContactClaims::to_value`] wrote, checking every record again. Nothing when
    /// it isn't one.
    pub fn parse(x: &Value, lim: ClaimLimits) -> Option<ContactClaims> {
        let stored = x.as_object()?;
        if !stored.get("v").is_some_and(|v| is_int(v, 1)) {
            return None;
        }
        let ik = stored.get("ik").filter(|ik| is_key_id(ik))?.as_str()?;
        let st = CrState::read(stored.get("st")?)?;
        let mut c = ContactClaims::new(ik, Src::Carried, &[], 0, lim);
        let list = |name: &str, ok: &dyn Fn(&Value) -> bool, max: usize| -> Vec<Value> {
            let items = stored.get(name).and_then(Value::as_array);
            items
                .into_iter()
                .flatten()
                .filter(|y| ok(y))
                .take(max)
                .cloned()
                .collect()
        };
        let flag = |name: &str| stored.get(name) == Some(&json!(true));
        let ids = |name: &str| -> Vec<String> {
            let mut out: Vec<String> = Vec::new();
            for id in list(name, &is_key_id, lim.stored_v1) {
                let id = id.as_str().unwrap_or("").to_string();
                if !out.contains(&id) {
                    out.push(id);
                }
            }
            out
        };
        if st == CrState::Known {
            let cr = stored.get("cr").filter(|cr| c.cr_ok(cr))?;
            c.cr = Some(cr.clone());
        }
        c.st = st;
        c.now = stored
            .get("now")
            .and_then(|n| int_at_least(n, 0))
            .unwrap_or(0);
        c.proof = flag("proof") || st == CrState::None;
        c.certs1 = ids("certs1");
        c.revs1 = ids("revs1");
        c.certs2 = list("certs2", &|y| verify_cert2(y, Some(ik)), lim.certs2_kept);
        c.revs2 = list("revs2", &|y| is_revocation2(y, Some(ik)), lim.revs2_kept);
        c.profiles2 = list(
            "profiles2",
            &|y| verify_profile2(y, Some(ik)),
            lim.profiles2_kept,
        );
        let rec_ok = |y: &Value| is_chain_record(y) && y["ik"] == json!(ik);
        let cr_ok = |y: &Value| is_creation(y) && y["ik"] == json!(ik);
        if st == CrState::Known {
            for r in list("recs", &rec_ok, lim.stored_records) {
                c.add_rec(&r);
            }
        }
        if st == CrState::Unknown {
            c.pending = list("pending", &cr_ok, CLAIMS_MAX + 1);
            let held = list("heldRecs", &rec_ok, lim.stored_records);
            for r in parents_first(&held) {
                c.hold(&r);
            }
            let kept = std::mem::take(&mut c.held_recs);
            c.held_recs = held.into_iter().filter(|r| kept.contains(r)).collect();
            c.cr_overflow = flag("crOverflow");
        }
        c.succ_overflow = flag("succOverflow");
        c.succ = stored
            .get("succ")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|y| SuccClaim::read(y, ik))
            .take(2 * CLAIMS_MAX)
            .collect();
        if st != CrState::None {
            c.held_succ = stored
                .get("heldSucc")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|y| HeldSucc::read(y, ik))
                .take(CLAIMS_MAX + 1)
                .collect();
        }
        c.warning = stored.get("warning").and_then(Warning::read);
        c.badge = stored
            .get("badge")
            .filter(|b| token_shape(b) && b["ik"] == json!(ik))
            .cloned();
        c.badge_todo = list("badgeTodo", &token_shape, lim.badges_held)
            .into_iter()
            .filter(|t| t["ik"] == json!(ik))
            .collect();
        Some(c)
    }
}

/// What a server's members show for a member's moves: the distinct verified ones of all of its
/// profile writes, never only the register's current value.
pub fn server_succ_claims(writes: &[Value]) -> Vec<String> {
    let mut out: Vec<String> = writes
        .iter()
        .filter(|w| w["succ"]["verified"] == json!(true))
        .filter_map(|w| w["succ"]["new"].as_str().map(str::to_string))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// The half the user's own client shows.
pub fn own_half(ik: &str, cr: Option<&Value>) -> Option<String> {
    safety_half(ik, cr.and_then(|cr| cr["rk"].as_str()))
}

// ----- Restoring from the phrase -----

/// What a phrase can do for an identity, from what was fetched.
#[derive(Clone, Debug, PartialEq)]
pub enum Restore {
    /// The phrase's key is in force at a head: the next record goes after it.
    Record {
        ik: String,
        cr: Value,
        chain: Vec<Value>,
        head: Head,
    },
    /// No record can follow: the chain is at its cap.
    MoveAtCap,
    /// Rival resets froze the chain: the move is signed by the phrase's branch key at `head`.
    MoveFrozen {
        ik: String,
        head: Head,
    },
    Fetch,
    NoId,
    NoRecord,
}

impl Restore {
    fn rank(&self) -> u8 {
        match self {
            Restore::Record { .. } => 0,
            Restore::MoveAtCap | Restore::MoveFrozen { .. } => 1,
            Restore::Fetch => 2,
            Restore::NoId | Restore::NoRecord => 3,
        }
    }
}

fn restore_one(rk: &str, ik: &str, crs: &[&Value], recs: &[&Value]) -> Restore {
    let mine: Vec<&Value> = crs
        .iter()
        .copied()
        .filter(|c| c["ik"] == json!(ik))
        .collect();
    let chain: Vec<&Value> = recs
        .iter()
        .copied()
        .filter(|r| r["ik"] == json!(ik))
        .collect();
    for cr in &mine {
        let Ok(view) = chain::read(cr, chain.iter().copied()) else {
            continue;
        };
        let mut nodes = vec![Head { n: 0, d: id_of(cr) }];
        nodes.extend(view.records().iter().filter_map(|r| chain::head_of(r)));
        let held: Vec<&Head> = nodes
            .iter()
            .filter(|h| view.in_force(h) == Some(rk))
            .collect();
        if view.frozen() {
            let mut deepest: Option<&Head> = None;
            for h in &held {
                if deepest.is_none_or(|d| h.n > d.n) {
                    deepest = Some(h);
                }
            }
            match deepest {
                Some(head) => {
                    return Restore::MoveFrozen {
                        ik: ik.to_string(),
                        head: head.clone(),
                    };
                }
                None => continue,
            }
        }
        if let Some(h) = view
            .heads()
            .into_iter()
            .find(|h| view.in_force(h) == Some(rk))
        {
            if h.n >= CHAIN_MAX {
                return Restore::MoveAtCap;
            }
            return Restore::Record {
                ik: ik.to_string(),
                cr: (*cr).clone(),
                chain: view.records().into_iter().cloned().collect(),
                head: h,
            };
        }
        if !held.is_empty() {
            return Restore::Fetch;
        }
    }
    match mine.is_empty() {
        true => Restore::NoRecord,
        false => Restore::Fetch,
    }
}

/// Every distinct id from every source is tried against what was fetched, and the best outcome
/// wins: a record, then the move, then keep fetching, then nothing.
pub fn rank_restore(rk: &str, ids: &[&str], crs: &[Value], recs: &[Value]) -> Restore {
    let mut cand: Vec<&str> = Vec::new();
    for id in ids.iter().filter(|id| !id.is_empty()) {
        if !cand.contains(id) {
            cand.push(id);
        }
    }
    if cand.is_empty() {
        return Restore::NoId;
    }
    let crs: Vec<&Value> = crs.iter().filter(|c| is_creation(c)).collect();
    let recs: Vec<&Value> = recs.iter().filter(|r| is_chain_record(r)).collect();
    let mut best: Option<Restore> = None;
    for ik in cand {
        let found = restore_one(rk, ik, &crs, &recs);
        if best.as_ref().is_none_or(|b| found.rank() < b.rank()) {
            best = Some(found);
        }
    }
    best.unwrap_or(Restore::NoId)
}
