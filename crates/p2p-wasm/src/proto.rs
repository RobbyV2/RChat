//! Keys, key chains, contact claims and the protection state, for the page and the ACL workers.
//! Records cross as JSON text, keys and signatures as byte arrays, and times as numbers.

use std::collections::{BTreeMap, BTreeSet};

use rchat_p2p::proto::chain::{self, Chain, ChainKey, Head};
use rchat_p2p::proto::claims::{
    self, ClaimLimits, ClaimMsg, ClaimRef, ContactClaims, Restore, Src, Warning,
};
use rchat_p2p::proto::keys::{self, KeyPair, SigJob};
use rchat_p2p::proto::protection::{self, KeyEv, KeysCtx, Protection, Why};
use serde_json::{Map, Value, json};
use wasm_bindgen::prelude::*;

fn val(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn vals(text: &str) -> Vec<Value> {
    match val(text) {
        Value::Array(items) => items,
        _ => Vec::new(),
    }
}

fn out(value: &Value) -> String {
    value.to_string()
}

fn seed(sk: &[u8]) -> Result<[u8; 32], JsError> {
    sk.try_into().map_err(|_| JsError::new("bad key"))
}

fn pair(sk: &[u8]) -> Result<KeyPair, JsError> {
    seed(sk).map(KeyPair::from_seed)
}

fn int(x: f64) -> Result<i64, JsError> {
    let whole = x.fract() == 0.0 && x.abs() <= rchat_p2p::proto::canonical::MAX_SAFE as f64;
    match whole {
        true => Ok(x as i64),
        false => Err(JsError::new("not a whole number")),
    }
}

fn count(x: f64) -> Result<u64, JsError> {
    int(x).and_then(|n| u64::try_from(n).map_err(|_| JsError::new("not a count")))
}

fn made(value: Option<Value>) -> Result<String, JsError> {
    value
        .map(|v| out(&v))
        .ok_or_else(|| JsError::new("not canonical"))
}

fn head(text: &str) -> Option<Head> {
    serde_json::from_str(text).ok()
}

fn chain_key(text: &str) -> Result<ChainKey, JsError> {
    serde_json::from_str(text).map_err(|_| JsError::new("bad chain key"))
}

fn strings(text: &str) -> Vec<String> {
    serde_json::from_str(text).unwrap_or_default()
}

// ----- Canonical JSON and keys -----

/// The canonical text of a JSON text, or nothing when the value has none.
#[wasm_bindgen(js_name = canonicalOf)]
pub fn canonical_of(text: &str) -> Option<String> {
    let value: Value = serde_json::from_str(text).ok()?;
    rchat_p2p::proto::canonical::canonical(&value)
}

#[wasm_bindgen(js_name = keyBytes)]
pub fn key_bytes(id: &str) -> Option<Vec<u8>> {
    keys::key_bytes(id).map(|b| b.to_vec())
}

#[wasm_bindgen(js_name = signTagged)]
pub fn sign_tagged(sk: &[u8], tag: &str, body: &str) -> Result<String, JsError> {
    keys::sign_tagged(&seed(sk)?, tag, &val(body)).ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = verifyTagged)]
pub fn verify_tagged(pk: &str, tag: &str, body: &str, sig: &str) -> bool {
    keys::verify_tagged(pk, tag, &val(body), &val(sig))
}

#[wasm_bindgen(js_name = verifyTaggedStrict)]
pub fn verify_tagged_strict(pk: &str, tag: &str, body: &str, sig: &str) -> bool {
    keys::verify_tagged_strict(pk, tag, &val(body), &val(sig))
}

#[wasm_bindgen(js_name = signCert)]
pub fn sign_cert(ik: &[u8], dk: &[u8], created: f64, label: &str) -> Result<String, JsError> {
    made(keys::sign_cert(
        &pair(ik)?,
        &seed(dk)?,
        int(created)?,
        label,
    ))
}

#[wasm_bindgen(js_name = isCert)]
pub fn is_cert(x: &str) -> bool {
    keys::is_cert(&val(x))
}

#[wasm_bindgen(js_name = verifyCert)]
pub fn verify_cert(x: &str, ik: Option<String>) -> bool {
    keys::verify_cert(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = hybridPublicOf)]
pub fn hybrid_public_of(sk: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(keys::hybrid_public_of(&seed(sk)?))
}

#[wasm_bindgen(js_name = hybridSign)]
pub fn hybrid_sign(sk: &[u8], msg: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(keys::hybrid_sign(&seed(sk)?, msg))
}

#[wasm_bindgen(js_name = upgradeStatement)]
pub fn upgrade_statement(sk: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(keys::upgrade_statement(&seed(sk)?))
}

#[wasm_bindgen(js_name = signHcert)]
pub fn sign_hcert(ik: &[u8], dk: &[u8]) -> Result<String, JsError> {
    Ok(out(&keys::sign_hcert(&pair(ik)?, &pair(dk)?)))
}

/// The identity's pinned hybrid key, then the device's, each with its length first.
#[wasm_bindgen(js_name = verifyHybrid)]
pub fn verify_hybrid(ik: &str, dk: &str, statement: &[u8], hcert: &str) -> Option<Vec<u8>> {
    let proof = keys::verify_hybrid(ik, dk, statement, &val(hcert))?;
    let mut both = (proof.pin.len() as u32).to_le_bytes().to_vec();
    both.extend(&proof.pin);
    both.extend(&proof.dkh);
    Some(both)
}

#[wasm_bindgen(js_name = verifyHybridSig)]
pub fn verify_hybrid_sig(key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    keys::verify_hybrid_sig(key, msg, sig)
}

#[wasm_bindgen(js_name = verifyCofactored)]
pub fn verify_cofactored(pk: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    keys::verify(pk, msg, sig)
}

#[wasm_bindgen(js_name = runSigJob)]
pub fn run_sig_job(hybrid: bool, key: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    let (key, msg, sig) = (key.to_vec(), msg.to_vec(), sig.to_vec());
    keys::run_sig_job(&match hybrid {
        true => SigJob::H1 { key, msg, sig },
        false => SigJob::Ed25519 { key, msg, sig },
    })
}

#[wasm_bindgen(js_name = pinDigest)]
pub fn pin_digest(pin: &[u8]) -> String {
    keys::pin_digest(pin)
}

#[wasm_bindgen(js_name = keyDigest)]
pub fn key_digest(keyh: &str) -> Option<String> {
    keys::key_digest(keyh)
}

#[wasm_bindgen(js_name = hybridKeyOf)]
pub fn hybrid_key_of(id: &str, keyh: &str) -> Option<Vec<u8>> {
    keys::hybrid_key_of(&val(id), &val(keyh))
}

#[wasm_bindgen(js_name = isHybridSig)]
pub fn is_hybrid_sig(x: &str) -> bool {
    keys::is_hybrid_sig(&val(x))
}

#[wasm_bindgen(js_name = hybridSignTagged)]
pub fn hybrid_sign_tagged(sk: &[u8], tag: &str, body: &str) -> Result<String, JsError> {
    keys::hybrid_sign_tagged(&seed(sk)?, tag, &val(body))
        .ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = verifyHybridTagged)]
pub fn verify_hybrid_tagged(keyh: &str, tag: &str, body: &str, sig: &str) -> bool {
    keys::verify_hybrid_tagged(keyh, tag, &val(body), &val(sig))
}

#[wasm_bindgen(js_name = signRevocation)]
pub fn sign_revocation(
    ik: &[u8],
    dk: &str,
    revoked_at: f64,
    successor: Option<String>,
) -> Result<String, JsError> {
    made(keys::sign_revocation(
        &pair(ik)?,
        dk,
        int(revoked_at)?,
        successor.as_deref(),
    ))
}

#[wasm_bindgen(js_name = verifyRevocation)]
pub fn verify_revocation(x: &str, ik: Option<String>) -> bool {
    keys::verify_revocation(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = cleanName)]
pub fn clean_name(raw: &str) -> String {
    keys::clean_name(raw)
}

#[wasm_bindgen(js_name = signProfile)]
pub fn sign_profile(
    ik: &[u8],
    name: &str,
    updated: f64,
    color: Option<String>,
) -> Result<String, JsError> {
    made(keys::sign_profile(
        &pair(ik)?,
        name,
        int(updated)?,
        color.as_deref(),
    ))
}

#[wasm_bindgen(js_name = verifyProfile)]
pub fn verify_profile(x: &str, ik: Option<String>) -> bool {
    keys::verify_profile(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = signSuccession)]
pub fn sign_succession(old: &[u8], next: &[u8], at: f64) -> Result<String, JsError> {
    made(keys::sign_succession(&pair(old)?, &pair(next)?, int(at)?))
}

#[wasm_bindgen(js_name = verifySuccession)]
pub fn verify_succession(x: &str) -> bool {
    keys::verify_succession(&val(x))
}

#[wasm_bindgen(js_name = bindingMessage)]
pub fn binding_message(sub: &str, ts: f64) -> Result<Vec<u8>, JsError> {
    Ok(keys::binding_message(sub, int(ts)?))
}

#[wasm_bindgen(js_name = bindingProof)]
pub fn binding_proof(ik: &[u8], sub: &str, ts: f64) -> Result<String, JsError> {
    Ok(keys::binding_proof(&pair(ik)?, sub, int(ts)?))
}

#[wasm_bindgen]
pub fn fingerprint(ik: &str) -> String {
    keys::fingerprint(ik)
}

#[wasm_bindgen]
pub fn base32(bytes: &[u8]) -> String {
    keys::base32(bytes)
}

#[wasm_bindgen(js_name = peerId)]
pub fn peer_id(dk: &[u8]) -> Result<String, JsError> {
    seed(dk)
        .map_err(|_| JsError::new("bad device key"))
        .map(|dk| keys::peer_id(&dk))
}

#[wasm_bindgen(js_name = joinToken)]
pub fn join_token(dk: &[u8], id: &str, challenge: &str) -> Result<String, JsError> {
    Ok(keys::join_token(&pair(dk)?, id, challenge))
}

// ----- Key chains -----

#[wasm_bindgen(js_name = recordId)]
pub fn record_id(record: &str) -> Option<String> {
    chain::record_id(&val(record))
}

#[wasm_bindgen(js_name = isCreation)]
pub fn is_creation(x: &str) -> bool {
    chain::is_creation(&val(x))
}

#[wasm_bindgen(js_name = isChainRecord)]
pub fn is_chain_record(x: &str) -> bool {
    chain::is_chain_record(&val(x))
}

#[wasm_bindgen(js_name = chainKeyOf)]
pub fn chain_key_of(sk: &[u8]) -> Result<String, JsError> {
    Ok(out(&json!(ChainKey::of(&pair(sk)?))))
}

#[wasm_bindgen(js_name = makeCreation)]
pub fn make_creation(ik: &[u8], rk: &[u8], pk: &str, at: f64) -> Result<String, JsError> {
    Ok(out(&chain::make_creation(
        &pair(ik)?,
        &pair(rk)?,
        &chain_key(pk)?,
        int(at)?,
    )))
}

/// A record after `prev`: a recovery, a reset (with `next`) or a removal.
#[wasm_bindgen(js_name = makeRecord)]
#[allow(clippy::too_many_arguments)]
pub fn make_record(
    #[wasm_bindgen(unchecked_param_type = "'recovery' | 'reset' | 'removal'")] kind: &str,
    ik: &str,
    rk: &[u8],
    next: Option<Vec<u8>>,
    prev: &str,
    pk: &str,
    keep: &str,
    at: f64,
) -> Result<String, JsError> {
    let prev = head(prev).ok_or_else(|| JsError::new("bad head"))?;
    let (rk, pk, keep, at) = (pair(rk)?, chain_key(pk)?, strings(keep), int(at)?);
    let record = match (kind, next) {
        ("reset", Some(next)) => chain::make_reset(ik, &rk, &pair(&next)?, &prev, &pk, &keep, at),
        ("removal", _) => chain::make_removal(ik, &rk, &prev, &pk, &keep, at),
        _ => chain::make_recovery(ik, &rk, &prev, &pk, &keep, at),
    };
    Ok(out(&record))
}

/// The `{cr, chain}` a value holds, when it is one.
#[wasm_bindgen(js_name = readKeys)]
pub fn read_keys(x: &str) -> Option<String> {
    let x = val(x);
    let (cr, chain) = chain::read_keys(&x)?;
    Some(out(&json!({ "cr": cr, "chain": chain })))
}

/// A creation record that verifies, with chain records read against it.
#[wasm_bindgen]
pub struct ChainRead {
    view: Chain,
}

#[wasm_bindgen(js_name = readChain)]
pub fn read_chain(cr: &str, records: &str) -> Result<ChainRead, JsError> {
    let records = vals(records);
    chain::read(&val(cr), &records)
        .map(|view| ChainRead { view })
        .map_err(|_| JsError::new("bad creation record"))
}

fn of_head(view: &Chain, h: &str, pick: impl Fn(&Chain, &Head) -> Option<String>) -> String {
    head(h).and_then(|h| pick(view, &h)).unwrap_or_default()
}

#[wasm_bindgen]
impl ChainRead {
    pub fn creation(&self) -> String {
        out(self.view.creation())
    }

    pub fn heads(&self) -> String {
        out(&json!(self.view.heads()))
    }

    pub fn top(&self) -> f64 {
        self.view.top() as f64
    }

    pub fn frozen(&self) -> bool {
        self.view.frozen()
    }

    pub fn has(&self, d: &str) -> bool {
        self.view.has(d)
    }

    pub fn verifies(&self, record: &str) -> bool {
        self.view.verifies(&val(record))
    }

    pub fn counts(&self, d: &str) -> bool {
        self.view.counts(d)
    }

    pub fn dead(&self, d: &str) -> bool {
        self.view.dead(d)
    }

    #[wasm_bindgen(js_name = deadKey)]
    pub fn dead_key(&self, key: &str) -> bool {
        self.view.dead_key(key)
    }

    pub fn under(&self, a: &str, b: &str) -> bool {
        self.view.under(a, b)
    }

    pub fn primary(&self, h: &str) -> String {
        of_head(&self.view, h, |v, h| v.primary_id(h).map(str::to_string))
    }

    #[wasm_bindgen(js_name = primaryKey)]
    pub fn primary_key(&self, h: &str) -> String {
        of_head(&self.view, h, |v, h| v.primary_key(h).map(|k| k.h.clone()))
    }

    #[wasm_bindgen(js_name = inForce)]
    pub fn in_force(&self, h: &str) -> String {
        of_head(&self.view, h, |v, h| v.in_force(h).map(str::to_string))
    }

    #[wasm_bindgen(js_name = inForceKey)]
    pub fn in_force_key(&self, h: &str) -> String {
        of_head(&self.view, h, |v, h| v.in_force_key(h).map(|k| k.h.clone()))
    }

    pub fn trusted(&self, h: &str) -> String {
        out(&json!(
            head(h).map(|h| self.view.trusted(&h)).unwrap_or_default()
        ))
    }

    pub fn signer(&self, d: &str) -> String {
        self.view.signer(d).unwrap_or_default().to_string()
    }

    pub fn record(&self, d: &str) -> Option<String> {
        self.view.record(d).map(out)
    }

    pub fn records(&self) -> String {
        out(&json!(self.view.records()))
    }

    #[wasm_bindgen(js_name = recoveryKeys)]
    pub fn recovery_keys(&self, h: &str) -> String {
        let keys = head(h)
            .map(|h| self.view.recovery_keys(&h))
            .unwrap_or_default();
        out(&json!(keys))
    }

    #[wasm_bindgen(js_name = atHead)]
    pub fn at_head(&self, record: &str) -> bool {
        self.view.at_head(&val(record))
    }

    pub fn revokes(&self, h: &str, revocation: &str) -> bool {
        head(h).is_some_and(|h| self.view.revokes(&h, &val(revocation)))
    }

    /// A badge token against this chain: `take`, `wait` or `ignore`.
    #[wasm_bindgen(js_name = tokenOk)]
    pub fn token_ok(&self, tok: &str) -> String {
        claims::token_ok(&val(tok), Some(&self.view))
            .name()
            .to_string()
    }

    #[wasm_bindgen(js_name = trustedDevices)]
    pub fn trusted_devices(&self, certs1: &str, certs2: &str, revs2: &str) -> String {
        let certs1 = strings(certs1);
        let devices = self.view.trusted_devices(
            certs1.iter().map(String::as_str),
            &vals(certs2),
            &vals(revs2),
        );
        out(&json!(devices))
    }
}

#[wasm_bindgen(js_name = signCertV2)]
pub fn sign_cert_v2(
    pk: &[u8],
    ik: &str,
    n: f64,
    dk: &str,
    created: f64,
    label: &str,
) -> Result<String, JsError> {
    made(chain::sign_cert2(
        &pair(pk)?,
        ik,
        count(n)?,
        dk,
        int(created)?,
        label,
    ))
}

#[wasm_bindgen(js_name = verifyCertV2)]
pub fn verify_cert_v2(x: &str, ik: Option<String>) -> bool {
    chain::verify_cert2(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = signRevocationV2)]
#[allow(clippy::too_many_arguments)]
pub fn sign_revocation_v2(
    by: &[u8],
    ik: &str,
    pk: &str,
    n: f64,
    dk: &str,
    revoked_at: f64,
    successor: Option<String>,
) -> Result<String, JsError> {
    made(chain::sign_revocation2(
        &pair(by)?,
        ik,
        pk,
        count(n)?,
        dk,
        int(revoked_at)?,
        successor.as_deref(),
    ))
}

#[wasm_bindgen(js_name = isRevocationV2)]
pub fn is_revocation_v2(x: &str, ik: Option<String>) -> bool {
    chain::is_revocation2(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = verifyRevocationV2)]
pub fn verify_revocation_v2(x: &str, by: &str, ik: Option<String>) -> Result<bool, JsError> {
    Ok(chain::verify_revocation2(
        &val(x),
        &chain_key(by)?,
        ik.as_deref(),
    ))
}

#[wasm_bindgen(js_name = revocationSigner)]
pub fn revocation_signer(r: &str, keys: &str) -> Option<String> {
    let keys: Vec<ChainKey> = serde_json::from_str(keys).unwrap_or_default();
    chain::revocation_signer(&val(r), &keys).map(|k| out(&json!(k)))
}

#[wasm_bindgen(js_name = signProfileV2)]
pub fn sign_profile_v2(
    pk: &[u8],
    ik: &str,
    n: f64,
    name: &str,
    updated: f64,
    color: Option<String>,
) -> Result<String, JsError> {
    made(chain::sign_profile2(
        &pair(pk)?,
        ik,
        count(n)?,
        name,
        int(updated)?,
        color.as_deref(),
    ))
}

#[wasm_bindgen(js_name = verifyProfileV2)]
pub fn verify_profile_v2(x: &str, ik: Option<String>) -> bool {
    chain::verify_profile2(&val(x), ik.as_deref())
}

#[wasm_bindgen(js_name = signSuccessionV1)]
pub fn sign_succession_v1(
    old: &[u8],
    new_rk: &[u8],
    new_cr: &str,
    at: f64,
) -> Result<String, JsError> {
    made(chain::sign_succession1(
        &pair(old)?,
        &pair(new_rk)?,
        &val(new_cr),
        int(at)?,
    ))
}

#[wasm_bindgen(js_name = signSuccessionV2)]
pub fn sign_succession_v2(
    old_key: &[u8],
    old: &str,
    at_head: &str,
    new_rk: &[u8],
    new_cr: &str,
    at: f64,
) -> Result<String, JsError> {
    let at_head = head(at_head).ok_or_else(|| JsError::new("bad head"))?;
    made(chain::sign_succession2(
        &pair(old_key)?,
        old,
        &at_head,
        &pair(new_rk)?,
        &val(new_cr),
        int(at)?,
    ))
}

#[wasm_bindgen(js_name = isSuccessionV1)]
pub fn is_succession_v1(x: &str) -> bool {
    chain::is_succession1(&val(x))
}

#[wasm_bindgen(js_name = verifySuccessionV1)]
pub fn verify_succession_v1(x: &str, new_cr: &str) -> bool {
    chain::verify_succession1(&val(x), &val(new_cr))
}

#[wasm_bindgen(js_name = isSuccessionV2)]
pub fn is_succession_v2(x: &str) -> bool {
    chain::is_succession2(&val(x))
}

#[wasm_bindgen(js_name = verifySuccessionV2New)]
pub fn verify_succession_v2_new(x: &str, new_cr: &str) -> bool {
    chain::verify_succession2_new(&val(x), &val(new_cr))
}

#[wasm_bindgen(js_name = succession2SignedBy)]
pub fn succession2_signed_by(x: &str, by: &str) -> bool {
    chain::succession2_signed_by(&val(x), by)
}

#[wasm_bindgen(js_name = verifySuccessionV2)]
pub fn verify_succession_v2(x: &str, new_cr: &str, by: &str) -> bool {
    chain::verify_succession2(&val(x), &val(new_cr), by)
}

#[wasm_bindgen(js_name = readSuccession)]
pub fn read_succession(x: &str) -> Option<String> {
    let x = val(x);
    let (succ, succ_cr) = chain::read_succession(&x)?;
    Some(out(&json!({ "succ": succ, "succ_cr": succ_cr })))
}

#[wasm_bindgen(js_name = bindingProof2)]
pub fn binding_proof2(
    pk: &[u8],
    sub: &str,
    ik: &str,
    at: &str,
    ts: f64,
) -> Result<String, JsError> {
    let at = head(at).ok_or_else(|| JsError::new("bad head"))?;
    chain::binding_proof2(&pair(pk)?, sub, ik, &at, count(ts)?)
        .ok_or_else(|| JsError::new("not canonical"))
}

#[wasm_bindgen(js_name = bindingHead2)]
pub fn binding_head2(sub: &str, request: &str) -> Option<String> {
    chain::binding_head_of(sub, &val(request)).map(|h| out(&json!(h)))
}

#[wasm_bindgen(js_name = safetyKey)]
pub fn safety_key(ik: &str, rk: Option<String>) -> Result<Vec<u8>, JsError> {
    chain::safety_key(ik, rk.as_deref()).ok_or_else(|| JsError::new("bad key"))
}

#[wasm_bindgen(js_name = safetyHalf)]
pub fn safety_half(ik: &str, rk: Option<String>) -> Result<String, JsError> {
    chain::safety_half(ik, rk.as_deref()).ok_or_else(|| JsError::new("bad key"))
}

// ----- Contact claims -----

fn src(name: &str) -> Result<Src, JsError> {
    Src::read(name).ok_or_else(|| JsError::new("bad source"))
}

fn limits(text: &str) -> ClaimLimits {
    let x = val(text);
    let of = |name: &str, fallback: usize| {
        x.get(name)
            .and_then(Value::as_u64)
            .map_or(fallback, |n| n as usize)
    };
    let base = ClaimLimits::default();
    ClaimLimits {
        certs2_kept: of("certs2Kept", base.certs2_kept),
        revs2_kept: of("revs2Kept", base.revs2_kept),
        profiles2_kept: of("profiles2Kept", base.profiles2_kept),
        badges_held: of("badgesHeld", base.badges_held),
        stored_records: of("storedRecords", base.stored_records),
        stored_v1: of("storedV1", base.stored_v1),
    }
}

fn claim_ref(text: &str) -> Option<ClaimRef> {
    let x = val(text);
    let field = |name: &str| x.get(name)?.as_str().map(str::to_string);
    match x.get("kind")?.as_str()? {
        "cr" => field("id").map(ClaimRef::Cr),
        "succ" => field("new").map(ClaimRef::Succ),
        _ => None,
    }
}

/// What one contact holds about an identity's protection.
#[wasm_bindgen]
pub struct Claims {
    c: ContactClaims,
}

#[wasm_bindgen]
impl Claims {
    #[wasm_bindgen(constructor)]
    pub fn new(ik: &str, from: &str, first: &str, now: f64, lim: &str) -> Result<Claims, JsError> {
        let first: Vec<ClaimMsg> = vals(first).iter().filter_map(ClaimMsg::read).collect();
        Ok(Claims {
            c: ContactClaims::new(ik, src(from)?, &first, int(now)?, limits(lim)),
        })
    }

    /// Reads what `toJSON` wrote, checking every record again.
    pub fn parse(x: &str, lim: &str) -> Option<Claims> {
        ContactClaims::parse(&val(x), limits(lim)).map(|c| Claims { c })
    }

    pub fn receive(&mut self, m: &str, from: &str, now: f64) -> Result<(), JsError> {
        if let Some(m) = ClaimMsg::read(&val(m)) {
            self.c.receive(&m, src(from)?, int(now)?);
        }
        Ok(())
    }

    #[wasm_bindgen(js_name = setNow)]
    pub fn set_now(&mut self, now: f64) -> Result<(), JsError> {
        self.c.set_now(int(now)?);
        Ok(())
    }

    pub fn chain(&self) -> Option<ChainRead> {
        self.c.chain().map(|view| ChainRead { view })
    }

    pub fn trusted(&self) -> String {
        out(&json!(self.c.trusted()))
    }

    pub fn name(&self, card_name: Option<String>) -> Option<String> {
        self.c.name(card_name.as_deref()).map(str::to_string)
    }

    pub fn half(&self) -> Option<String> {
        self.c.half()
    }

    pub fn accept(&mut self, claim: &str) -> bool {
        claim_ref(claim).is_some_and(|r| self.c.accept(&r))
    }

    pub fn verify(&mut self, claim: &str) -> bool {
        claim_ref(claim).is_some_and(|r| self.c.verify(&r))
    }

    pub fn undo(&mut self, claim: &str) -> bool {
        claim_ref(claim).is_some_and(|r| self.c.undo(&r))
    }

    pub fn held(&self) -> String {
        let held = self.c.held();
        out(&json!({ "succ": held.succ, "recs": held.recs, "badges": held.badges }))
    }

    pub fn warnings(&self, name: &str) -> String {
        out(&json!(self.c.warnings(name)))
    }

    #[wasm_bindgen(js_name = toJSON)]
    pub fn to_json(&self) -> String {
        out(&self.c.to_value())
    }
}

#[wasm_bindgen(js_name = warningText)]
pub fn warning_text(code: &str, name: &str) -> String {
    let warning = match code {
        "impersonation" => Warning::Impersonation,
        "ik-hot" => Warning::IkHot,
        "phrase" => Warning::Phrase,
        _ => Warning::MoveDead,
    };
    warning.text(name)
}

#[wasm_bindgen(js_name = serverSuccClaims)]
pub fn server_succ_claims(writes: &str) -> String {
    out(&json!(claims::server_succ_claims(&vals(writes))))
}

#[wasm_bindgen(js_name = rankRestore)]
pub fn rank_restore(rk: &str, ids: &str, crs: &str, recs: &str) -> String {
    let ids = strings(ids);
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let found = match claims::rank_restore(rk, &ids, &vals(crs), &vals(recs)) {
        Restore::Record {
            ik,
            cr,
            chain,
            head,
        } => json!({ "kind": "record", "ik": ik, "cr": cr, "chain": chain, "head": head }),
        Restore::MoveAtCap => json!({ "kind": "move", "why": "at-cap" }),
        Restore::MoveFrozen { ik, head } => {
            json!({ "kind": "move", "why": "frozen", "ik": ik, "head": head })
        }
        Restore::Fetch => json!({ "kind": "fetch" }),
        Restore::NoId => json!({ "kind": "none", "why": "no-id" }),
        Restore::NoRecord => json!({ "kind": "none", "why": "no-record" }),
    };
    out(&found)
}

// ----- The protection state -----

struct World {
    events: BTreeMap<String, KeyEv>,
    past: BTreeMap<String, BTreeSet<String>>,
    intro: BTreeSet<String>,
}

impl KeysCtx for World {
    fn ev(&self, id: &str) -> &KeyEv {
        &self.events[id]
    }

    fn in_past(&self, x: &str, y: &str) -> bool {
        self.past.get(y).is_some_and(|past| past.contains(x))
    }

    fn intro(&self, id: &str) -> bool {
        self.intro.contains(id)
    }
}

fn key_ev(x: &Value) -> Option<KeyEv> {
    let text = |name: &str| x.get(name)?.as_str().map(str::to_string);
    Some(KeyEv {
        id: text("id")?,
        t: text("t")?,
        a: text("a")?,
        dev: text("dev")?,
        c: x.get("c")?.as_object()?.clone(),
    })
}

/// The events of a set, each `{id, t, a, dev, c, past, intro}`.
fn world(events: &str) -> Result<World, JsError> {
    let mut w = World {
        events: BTreeMap::new(),
        past: BTreeMap::new(),
        intro: BTreeSet::new(),
    };
    for x in vals(events) {
        let e = key_ev(&x).ok_or_else(|| JsError::new("bad event"))?;
        let past: BTreeSet<String> = x
            .get("past")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect();
        if x.get("intro") == Some(&Value::Bool(true)) {
            w.intro.insert(e.id.clone());
        }
        w.past.insert(e.id.clone(), past);
        w.events.insert(e.id.clone(), e);
    }
    Ok(w)
}

fn shown(p: &Protection) -> Value {
    let ids: Map<String, Value> = p
        .ids
        .iter()
        .map(|(ik, k)| {
            let mut state = json!({
                "st": k.st.name(), "rec": k.rec, "prim": k.prim, "crs": k.crs,
                "chain": k.chain, "heads": k.heads,
            });
            if let Some(why) = k.why {
                state["why"] = match why {
                    Why::Cr => "cr",
                    Why::Ik => "ik",
                }
                .into();
            }
            if let Some(cr) = &k.cr {
                state["cr"] = cr.clone();
            }
            (ik.clone(), state)
        })
        .collect();
    let records: Map<String, Value> = p
        .records
        .iter()
        .map(|(key, r)| {
            let mut at = json!({ "by": r.by, "rk": r.rk });
            if let Some(h) = &r.head {
                at["head"] = json!(h);
            }
            if let Some(h) = &r.head1 {
                at["head1"] = json!({ "d": h.d, "keep": h.keep });
            }
            (key.clone(), at)
        })
        .collect();
    json!({
        "ids": ids, "records": records, "inert": p.inert, "lineage": p.lineage,
        "frozen": p.frozen, "rivalCarriers": p.rival_carriers,
        "inertUpgrades": p.inert_upgrades,
    })
}

/// The protection state of the events `ids` (with `ghosts`) of `events`.
#[wasm_bindgen]
pub fn protection(events: &str, ids: &str, ghosts: &str) -> Result<String, JsError> {
    let w = world(events)?;
    Ok(out(&shown(&protection::protection(
        &strings(ids),
        &w,
        &strings(ghosts),
    ))))
}

fn read_protection(
    events: &str,
    ids: &[String],
    ghosts: &[String],
) -> Result<(World, Protection), JsError> {
    let w = world(events)?;
    let p = protection::protection(ids, &w, ghosts);
    Ok((w, p))
}

/// The devices the rotation `r` drops in `set`, with the protection state of `ids` and `ghosts`.
#[wasm_bindgen(js_name = droppedBy)]
pub fn dropped_by(
    events: &str,
    ids: &str,
    ghosts: &str,
    r: &str,
    set: &str,
    dev_cap: f64,
) -> Result<String, JsError> {
    let (w, p) = read_protection(events, &strings(ids), &strings(ghosts))?;
    let rot = w.events.get(r).ok_or_else(|| JsError::new("bad event"))?;
    let dropped = protection::dropped_by(rot, &strings(set), &w, &p, count(dev_cap)? as usize);
    Ok(out(&json!(dropped)))
}

#[wasm_bindgen(js_name = voidDevice)]
pub fn void_device(
    events: &str,
    cut: &str,
    ids: &str,
    a: &str,
    dev: &str,
) -> Result<bool, JsError> {
    let w = world(events)?;
    let cut: BTreeSet<String> = strings(cut).into_iter().collect();
    Ok(protection::void_device(&cut, &w, &strings(ids), a, dev))
}

fn one_event(e: &str) -> Result<KeyEv, JsError> {
    key_ev(&val(e)).ok_or_else(|| JsError::new("bad event"))
}

#[wasm_bindgen(js_name = creationOf)]
pub fn creation_of(e: &str, a: &str) -> Result<Option<String>, JsError> {
    Ok(protection::creation_of(&one_event(e)?, a).map(out))
}

#[wasm_bindgen(js_name = carriedOf)]
pub fn carried_of(e: &str, a: &str) -> Result<String, JsError> {
    Ok(out(&json!(protection::carried_of(&one_event(e)?, a))))
}

#[wasm_bindgen(js_name = signerOf)]
pub fn signer_of(e: &str) -> Result<String, JsError> {
    Ok(protection::signer_of(&one_event(e)?))
}
