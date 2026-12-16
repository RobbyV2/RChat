//! SIGMA-I over a session's pipe. The signaling server relays the SDP and could sit in the
//! middle of DTLS, so confidentiality never relies on DTLS: both sides prove possession of
//! their device key over a transcript bound to both peer ids, and the initiator's identity
//! travels encrypted, so an active prober learns nothing about who dialed.
//!
//! ```text
//!   I -> R  H1 {v, e: ek_i, n_i, purpose}
//!   R -> I  H2 {e: c, n_r, box: AES-GCM(k_hs, 0, {certR, sigR})}, (c, ss) = Encaps(ek_i)
//!           sigR = Sign(dk_r, auth || "R" || T1 || peerId_i || peerId_r)
//!   I -> R  H3 {box: AES-GCM(k_hs, 1, {certI, sigI})}, sigI = Sign(dk_i, auth || "I" || T2)
//!
//!   T1 = H(H1 || c || n_r), T2 = H(T1 || H2), k_hs = HKDF-H(ss, T1, hs)
//!   traffic keys = HKDF-H(ss, H(T2 || H3), tx) -> k_i2r || k_r2i
//! ```
//!
//! Version 2 exchanges an X-Wing key, hashes with SHA-512 and proves each side with hybrid keys
//! (the box carries the identity's upgrade statement and hybrid device certificate). Version 1
//! is X25519 with SHA-256 and Ed25519 device signatures, for peers that speak no other.

use rchat_crypto::Suite;
use rchat_crypto::hash::{self, Hash};
use rchat_crypto::kdf;
use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey, SEED_LEN};
use serde_json::{Map, Value, json};

use crate::acl_content::NONCE_LEN;
use crate::bytes::{b64u, bytes_of, from_b64u};
use crate::canonical::{canonical, parse_canonical_bytes};
use crate::frames::{HANDSHAKE_MAX, gcm_open, gcm_seal, nonce_of};
use crate::keys::{
    KeyPair, base_id, hybrid_sign, key_bytes, peer_id, pin_digest, sign, verify, verify_cert,
    verify_hybrid, verify_hybrid_sig,
};
use crate::rng::Rng;

/// What a handshake is for: a new session, or new keys for a running one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Peer,
    Rekey,
}

impl Purpose {
    pub fn name(self) -> &'static str {
        match self {
            Purpose::Peer => "peer",
            Purpose::Rekey => "rekey",
        }
    }
}

struct Params {
    suite: Suite,
    hash: Hash,
    key: usize,
    ciphertext: usize,
    auth: &'static str,
    hs: &'static str,
    tx: &'static str,
    bulk: &'static str,
}

fn params(version: u8) -> Params {
    match version {
        1 => Params {
            suite: Suite::C1,
            hash: Hash::Sha256,
            key: 32,
            ciphertext: 32,
            auth: "rchat-p2p-auth1\0",
            hs: "rchat-p2p hs1",
            tx: "rchat-p2p tx1",
            bulk: "rchat-p2p bulk1",
        },
        _ => Params {
            suite: Suite::H1,
            hash: Hash::Sha512,
            key: 1216,
            ciphertext: 1120,
            auth: "rchat-p2p-auth2\0",
            hs: "rchat-p2p hs2",
            tx: "rchat-p2p tx2",
            bulk: "rchat-p2p bulk2",
        },
    }
}

/// This device as a handshake shows it.
#[derive(Clone)]
pub struct Me {
    pub dk: KeyPair,
    pub cert: Value,
    /// The peer id this device is registered under, suffix included.
    pub peer: String,
    /// The identity's upgrade statement and the hybrid device certificate; none on a device
    /// without the identity key, which runs only version 1.
    pub hybrid: Option<(Vec<u8>, Value)>,
}

/// The device at the other end, as its certificate shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub cert: Value,
    pub ik: String,
    pub dk: String,
    /// Version 2: the digest of the identity's hybrid key its statement pins.
    pub hk: Option<String>,
}

/// The traffic and bulk keys of each direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Keys {
    pub send: [u8; 32],
    pub recv: [u8; 32],
    pub bulk_send: [u8; 32],
    pub bulk_recv: [u8; 32],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Established {
    pub remote: Remote,
    pub keys: Keys,
    pub version: u8,
}

/// Why a handshake was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandshakeError {
    TooLarge,
    Malformed,
    MalformedH1,
    MalformedH2,
    UnexpectedH1,
    UnexpectedH2,
    UnexpectedH3,
    UnsupportedVersion,
    WrongPurpose,
    BadEphemeralKey,
    NotDecrypted,
    BadCertificate,
    BadSignature,
    BadHybridProof,
    WrongPeer,
    BadResponderSignature,
    BadInitiatorSignature,
}

impl HandshakeError {
    pub fn text(self) -> &'static str {
        match self {
            HandshakeError::TooLarge => "handshake too large",
            HandshakeError::Malformed => "malformed handshake",
            HandshakeError::MalformedH1 => "malformed H1",
            HandshakeError::MalformedH2 => "malformed H2",
            HandshakeError::UnexpectedH1 => "unexpected H1",
            HandshakeError::UnexpectedH2 => "unexpected H2",
            HandshakeError::UnexpectedH3 => "unexpected H3",
            HandshakeError::UnsupportedVersion => "unsupported version",
            HandshakeError::WrongPurpose => "wrong purpose",
            HandshakeError::BadEphemeralKey => "bad ephemeral key",
            HandshakeError::NotDecrypted => "handshake did not decrypt",
            HandshakeError::BadCertificate => "bad certificate",
            HandshakeError::BadSignature => "bad signature",
            HandshakeError::BadHybridProof => "bad hybrid proof",
            HandshakeError::WrongPeer => "wrong peer",
            HandshakeError::BadResponderSignature => "bad responder signature",
            HandshakeError::BadInitiatorSignature => "bad initiator signature",
        }
    }
}

type Result<T> = std::result::Result<T, HandshakeError>;

fn parse(bytes: &[u8], keys: &[&str]) -> Result<Map<String, Value>> {
    if bytes.len() > HANDSHAKE_MAX {
        return Err(HandshakeError::TooLarge);
    }
    let Some(Value::Object(v)) = parse_canonical_bytes(bytes) else {
        return Err(HandshakeError::Malformed);
    };
    // Fields a newer version adds are left unread: the transcript already covers the raw bytes.
    match keys.iter().all(|k| v.contains_key(*k)) {
        true => Ok(v),
        false => Err(HandshakeError::Malformed),
    }
}

fn b64_bytes(x: Option<&Value>) -> Result<Vec<u8>> {
    let text = x
        .and_then(Value::as_str)
        .filter(|t| t.encode_utf16().count() <= HANDSHAKE_MAX)
        .ok_or(HandshakeError::Malformed)?;
    from_b64u(text).ok_or(HandshakeError::Malformed)
}

fn digest(p: &Params, parts: &[&[u8]]) -> Vec<u8> {
    hash::digest(p.hash, parts)
}

fn hs_key(p: &Params, ss: &[u8], t1: &[u8]) -> [u8; 32] {
    let k = kdf::hkdf(p.hash, ss, t1, p.hs.as_bytes(), 32).expect("32 bytes");
    k.try_into().expect("32 bytes")
}

fn halves(bytes: &[u8]) -> ([u8; 32], [u8; 32]) {
    (
        bytes[..32].try_into().expect("32 bytes"),
        bytes[32..64].try_into().expect("32 bytes"),
    )
}

fn traffic(p: &Params, ss: &[u8], t2: &[u8], h3: &[u8], initiator: bool) -> Keys {
    let salt = digest(p, &[t2, h3]);
    let tx = kdf::hkdf(p.hash, ss, &salt, p.tx.as_bytes(), 64).expect("64 bytes");
    let bulk = kdf::hkdf(p.hash, ss, &salt, p.bulk.as_bytes(), 64).expect("64 bytes");
    let ((i2r, r2i), (bi2r, br2i)) = (halves(&tx), halves(&bulk));
    match initiator {
        true => Keys {
            send: i2r,
            recv: r2i,
            bulk_send: bi2r,
            bulk_recv: br2i,
        },
        false => Keys {
            send: r2i,
            recv: i2r,
            bulk_send: br2i,
            bulk_recv: bi2r,
        },
    }
}

fn sign_as(version: u8, me: &Me, msg: &[u8]) -> Vec<u8> {
    match version {
        2 => hybrid_sign(&me.dk.sk, msg),
        _ => sign(&me.dk.sk, msg).to_vec(),
    }
}

fn auth_box(version: u8, key: &[u8; 32], counter: u64, me: &Me, sig: &[u8]) -> Vec<u8> {
    let body = match (version, &me.hybrid) {
        (2, Some((up, hcert))) => {
            json!({ "cert": me.cert, "up": b64u(up), "hcert": hcert, "sig": b64u(sig) })
        }
        _ => json!({ "cert": me.cert, "sig": b64u(sig) }),
    };
    let text = canonical(&body).expect("a canonical record");
    gcm_seal(key, &nonce_of(counter), text.as_bytes())
}

enum Signer {
    Classical([u8; 32]),
    Hybrid(Vec<u8>),
}

struct Opened {
    cert: Value,
    hk: Option<String>,
    signer: Signer,
    sig: Vec<u8>,
}

impl Opened {
    /// Whether the device signed `msg` under the version's keys.
    fn signed(&self, msg: &[u8]) -> bool {
        match &self.signer {
            Signer::Classical(dk) => verify(dk, msg, &self.sig),
            Signer::Hybrid(dkh) => verify_hybrid_sig(dkh, msg, &self.sig),
        }
    }
}

fn open_auth(version: u8, key: &[u8; 32], counter: u64, sealed: Option<&Value>) -> Result<Opened> {
    let ct = b64_bytes(sealed)?;
    let raw = gcm_open(key, &nonce_of(counter), &ct).ok_or(HandshakeError::NotDecrypted)?;
    let fields: &[&str] = match version {
        2 => &["cert", "up", "hcert", "sig"],
        _ => &["cert", "sig"],
    };
    let v = parse(&raw, fields)?;
    if !verify_cert(&v["cert"], None) {
        return Err(HandshakeError::BadCertificate);
    }
    let cert = v["cert"].clone();
    let sig = b64_bytes(v.get("sig"))?;
    let (ik, dk) = (
        cert["ik"].as_str().unwrap_or(""),
        cert["dk"].as_str().unwrap_or(""),
    );
    if version == 1 {
        if sig.len() != 64 {
            return Err(HandshakeError::BadSignature);
        }
        let dk = key_bytes(dk).ok_or(HandshakeError::BadCertificate)?;
        return Ok(Opened {
            cert,
            hk: None,
            signer: Signer::Classical(dk),
            sig,
        });
    }
    let up = b64_bytes(v.get("up"))?;
    let proof = verify_hybrid(ik, dk, &up, &v["hcert"]).ok_or(HandshakeError::BadHybridProof)?;
    Ok(Opened {
        cert,
        hk: Some(pin_digest(&proof.pin)),
        signer: Signer::Hybrid(proof.dkh),
        sig,
    })
}

fn remote_of(cert: Value, hk: Option<String>) -> Remote {
    let text = |k: &str| cert[k].as_str().unwrap_or("").to_string();
    Remote {
        ik: text("ik"),
        dk: text("dk"),
        cert,
        hk,
    }
}

fn check_peer(cert: &Value, seen: &str) -> Result<()> {
    let dk = cert["dk"]
        .as_str()
        .and_then(key_bytes)
        .ok_or(HandshakeError::BadCertificate)?;
    match peer_id(&dk) == base_id(seen) {
        true => Ok(()),
        false => Err(HandshakeError::WrongPeer),
    }
}

/// The side that dials. It draws its nonce and its ephemeral key when it is made.
pub struct Initiator {
    me: Me,
    dialed: String,
    purpose: Purpose,
    pub version: u8,
    e: DecapsulationKey,
    n: [u8; NONCE_LEN],
    h1_bytes: Option<Vec<u8>>,
    done: bool,
}

impl Initiator {
    /// Version 2 needs our hybrid proof; without it the classical version runs.
    pub fn new(me: Me, dialed: &str, purpose: Purpose, version: u8, rng: &impl Rng) -> Initiator {
        let version = match me.hybrid {
            Some(_) => version,
            None => 1,
        };
        let n = rng.bytes::<NONCE_LEN>();
        let seed = rng.bytes::<SEED_LEN>();
        let e = DecapsulationKey::from_seed(params(version).suite, &seed);
        Initiator {
            me,
            dialed: dialed.to_string(),
            purpose,
            version,
            e,
            n,
            h1_bytes: None,
            done: false,
        }
    }

    pub fn h1(&mut self) -> Vec<u8> {
        let body = json!({
            "v": self.version, "e": b64u(&self.e.encapsulation_key().raw()), "n": b64u(&self.n),
            "purpose": self.purpose.name(),
        });
        let bytes = canonical(&body).expect("canonical").into_bytes();
        self.h1_bytes = Some(bytes.clone());
        bytes
    }

    /// Takes `bytes` as the first message both sides hold, as when a newer peer's sender adds a
    /// field on its way.
    #[doc(hidden)]
    pub fn agree_h1(&mut self, bytes: Vec<u8>) {
        self.h1_bytes = Some(bytes);
    }

    /// Reads the responder's message: what the session runs with, and the third message.
    pub fn h2(&mut self, bytes: &[u8]) -> Result<(Established, Vec<u8>)> {
        let h1 = match (&self.h1_bytes, self.done) {
            (Some(h1), false) => h1.clone(),
            _ => return Err(HandshakeError::UnexpectedH2),
        };
        self.done = true;
        let p = params(self.version);
        let v = parse(bytes, &["e", "n", "box"])?;
        let c = v["e"]
            .as_str()
            .and_then(from_b64u)
            .filter(|c| c.len() == p.ciphertext && bytes_of_len(&v["e"], p.ciphertext))
            .ok_or(HandshakeError::MalformedH2)?;
        let nr = v["n"]
            .as_str()
            .and_then(bytes_of::<NONCE_LEN>)
            .ok_or(HandshakeError::MalformedH2)?;
        let ss = self
            .e
            .decapsulate(&c)
            .map_err(|_| HandshakeError::BadEphemeralKey)?;
        let ss = ss.as_bytes().to_vec();
        let t1 = digest(&p, &[&h1, &c, &nr]);
        let k = hs_key(&p, &ss, &t1);
        let opened = open_auth(self.version, &k, 0, v.get("box"))?;
        check_peer(&opened.cert, &self.dialed)?;
        let said = [
            format!("{}R", p.auth).as_bytes(),
            &t1,
            self.me.peer.as_bytes(),
            self.dialed.as_bytes(),
        ]
        .concat();
        if !opened.signed(&said) {
            return Err(HandshakeError::BadResponderSignature);
        }
        let t2 = digest(&p, &[&t1, bytes]);
        let sig_i = sign_as(
            self.version,
            &self.me,
            &[format!("{}I", p.auth).as_bytes(), &t2].concat(),
        );
        let sealed = auth_box(self.version, &k, 1, &self.me, &sig_i);
        let h3 = canonical(&json!({ "box": b64u(&sealed) }))
            .expect("canonical")
            .into_bytes();
        let keys = traffic(&p, &ss, &t2, &h3, true);
        let est = Established {
            remote: remote_of(opened.cert, opened.hk),
            keys,
            version: self.version,
        };
        Ok((est, h3))
    }
}

fn bytes_of_len(x: &Value, len: usize) -> bool {
    x.as_str()
        .and_then(from_b64u)
        .is_some_and(|b| b.len() == len && x.as_str() == Some(b64u(&b).as_str()))
}

struct Pending {
    version: u8,
    ss: Vec<u8>,
    t2: Vec<u8>,
    k: [u8; 32],
}

/// The side that was dialed. It draws its nonce when it is made and its encapsulation when it
/// reads the first message.
pub struct Responder {
    me: Me,
    from: String,
    purpose: Purpose,
    versions: Vec<u8>,
    n: [u8; NONCE_LEN],
    state: Option<Pending>,
    stage: u8,
}

impl Responder {
    /// `versions`: both for a new session, the session's own for a rekey.
    pub fn new(me: Me, from: &str, purpose: Purpose, versions: &[u8], rng: &impl Rng) -> Responder {
        Responder {
            me,
            from: from.to_string(),
            purpose,
            versions: versions.to_vec(),
            n: rng.bytes::<NONCE_LEN>(),
            state: None,
            stage: 1,
        }
    }

    /// Reads the first message and answers the second.
    pub fn h1(&mut self, bytes: &[u8], rng: &impl Rng) -> Result<Vec<u8>> {
        if self.stage != 1 {
            return Err(HandshakeError::UnexpectedH1);
        }
        self.stage = 3;
        let v = parse(bytes, &["v", "e", "n", "purpose"])?;
        let version = v["v"]
            .as_u64()
            .filter(|v| (*v == 1 || *v == 2) && self.versions.contains(&(*v as u8)))
            .ok_or(HandshakeError::UnsupportedVersion)? as u8;
        if version == 2 && self.me.hybrid.is_none() {
            return Err(HandshakeError::UnsupportedVersion);
        }
        let p = params(version);
        if v["purpose"] != json!(self.purpose.name()) {
            return Err(HandshakeError::WrongPurpose);
        }
        let ei = v["e"].as_str().and_then(from_b64u);
        let ei = ei
            .filter(|e| e.len() == p.key && bytes_of_len(&v["e"], p.key))
            .ok_or(HandshakeError::MalformedH1)?;
        if !v["n"]
            .as_str()
            .is_some_and(|n| bytes_of::<NONCE_LEN>(n).is_some())
        {
            return Err(HandshakeError::MalformedH1);
        }
        let key = EncapsulationKey::from_raw(p.suite, &ei)
            .map_err(|_| HandshakeError::BadEphemeralKey)?;
        let randomness = rng.bytes::<64>();
        let sent = key
            .encapsulate_with(&randomness)
            .map_err(|_| HandshakeError::BadEphemeralKey)?;
        let c = sent.ciphertext.clone();
        let ss = sent.secret.as_bytes().to_vec();
        let t1 = digest(&p, &[bytes, &c, &self.n]);
        let k = hs_key(&p, &ss, &t1);
        let said = [
            format!("{}R", p.auth).as_bytes(),
            &t1,
            self.from.as_bytes(),
            self.me.peer.as_bytes(),
        ]
        .concat();
        let sig_r = sign_as(version, &self.me, &said);
        let sealed = auth_box(version, &k, 0, &self.me, &sig_r);
        let h2 = canonical(&json!({ "e": b64u(&c), "n": b64u(&self.n), "box": b64u(&sealed) }))
            .expect("canonical")
            .into_bytes();
        let t2 = digest(&p, &[&t1, &h2]);
        self.state = Some(Pending { version, ss, t2, k });
        Ok(h2)
    }

    /// Reads the third message: what the session runs with.
    pub fn h3(&mut self, bytes: &[u8]) -> Result<Established> {
        let st = match (self.stage, self.state.take()) {
            (3, Some(st)) => st,
            _ => return Err(HandshakeError::UnexpectedH3),
        };
        self.stage = 4;
        let p = params(st.version);
        let v = parse(bytes, &["box"])?;
        let opened = open_auth(st.version, &st.k, 1, v.get("box"))?;
        check_peer(&opened.cert, &self.from)?;
        if !opened.signed(&[format!("{}I", p.auth).as_bytes(), &st.t2].concat()) {
            return Err(HandshakeError::BadInitiatorSignature);
        }
        let keys = traffic(&p, &st.ss, &st.t2, bytes, false);
        Ok(Established {
            remote: remote_of(opened.cert, opened.hk),
            keys,
            version: st.version,
        })
    }
}
