//! The crypto roles for the web client, in a module of its own. Keys, signatures, ciphertexts
//! and sealed bytes cross as byte arrays that start with their suite id. A check answers with a
//! number: zero when it holds, otherwise the code of the refusal, named in `describe`.

use rchat_crypto::aead::{self, Aead};
use rchat_crypto::cache::Cache;
use rchat_crypto::hash::{self, Hash};
use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey};
use rchat_crypto::pairing::{self, Checked, Join, Link, Linking, Offer, Paired};
use rchat_crypto::pinned::{self, Pinned, Upgrade};
use rchat_crypto::record::{self, Header, Version};
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};
use rchat_crypto::suite::SUITES;
use rchat_crypto::{Error, Suite, Verified, hpke, kdf, random};
use std::cell::RefCell;
use wasm_bindgen::prelude::*;

const KEPT_KEYS: usize = 512;

thread_local! {
    static KEYS: RefCell<Cache<VerifyingKey>> =
        RefCell::new(Cache::new(KEPT_KEYS, VerifyingKey::decode));
    static PINNED: RefCell<Cache<Pinned>> = RefCell::new(Cache::new(KEPT_KEYS, Pinned::stored));
}

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

/// The suites, the ids of the hashes and ciphers, and the names of the refusals, as JSON.
#[wasm_bindgen]
pub fn describe() -> String {
    let suites = SUITES
        .iter()
        .map(|s| {
            format!(
                concat!(
                    r#"{{"id":{},"name":"{}","rank":{},"writes":{},"constrained":{},"hpke":{},"#,
                    r#""aead":{},"hash":{},"kdf":{},"verifyingKey":{},"signature":{},"#,
                    r#""encapsulationKey":{},"ciphertext":{}}}"#
                ),
                s.suite.id(),
                s.name,
                s.rank,
                s.writes,
                s.constrained,
                s.hpke,
                s.aead.id(),
                s.hash.id(),
                s.kdf.id(),
                s.verifying_key_len,
                s.signature_len,
                s.encapsulation_key_len,
                s.ciphertext_len,
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let refusals = Error::KINDS.map(|kind| format!(r#""{kind}""#)).join(",");
    format!(
        concat!(
            r#"{{"version":"{}","default":{},"suites":[{}],"#,
            r#""hashes":{{"sha256":{},"sha384":{},"sha512":{}}},"#,
            r#""aeads":{{"aes256gcm":{},"xchacha20poly1305":{}}},"refusals":[{}]}}"#
        ),
        env!("CARGO_PKG_VERSION"),
        Suite::DEFAULT.id(),
        suites,
        Hash::Sha256.id(),
        Hash::Sha384.id(),
        Hash::Sha512.id(),
        Aead::Aes256Gcm.id(),
        Aead::XChaCha20Poly1305.id(),
        refusals,
    )
}

fn refused(e: Error) -> JsError {
    JsError::new(e.kind())
}

fn outcome(result: Result<Verified, Error>) -> u8 {
    match result {
        Ok(_) => 0,
        Err(e) => e.code(),
    }
}

fn seed(bytes: &[u8]) -> Result<[u8; 32], JsError> {
    bytes.try_into().map_err(|_| refused(Error::Length))
}

fn hash_of(id: u8) -> Result<Hash, JsError> {
    Hash::from_id(id).ok_or_else(|| refused(Error::Unsupported))
}

fn aead_of(id: u8) -> Result<Aead, JsError> {
    Aead::from_id(id).ok_or_else(|| refused(Error::Unsupported))
}

/// A signing key, made from its seed and kept in the module.
#[wasm_bindgen]
pub struct Signer(SigningKey);

#[wasm_bindgen]
impl Signer {
    /// The signing key of a 32-byte seed under a suite.
    #[wasm_bindgen(constructor)]
    pub fn new(suite: u8, seed_bytes: &[u8]) -> Result<Signer, JsError> {
        let suite = Suite::from_id(suite).map_err(refused)?;
        Ok(Signer(SigningKey::from_seed(suite, &seed(seed_bytes)?)))
    }

    pub fn suite(&self) -> u8 {
        self.0.suite().id()
    }

    /// The verifying key, with its suite id.
    #[wasm_bindgen(js_name = publicKey)]
    pub fn public_key(&self) -> Vec<u8> {
        self.0.verifying_key().encode()
    }

    /// The signature of `msg`, with its suite id.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.0.sign(msg).encode()
    }
}

/// Whether the bytes are a verifying key of the suite they name: zero, or the refusal's code.
#[wasm_bindgen(js_name = keyOk)]
pub fn key_ok(public: &[u8]) -> u8 {
    KEYS.with_borrow_mut(|keys| match keys.get(public) {
        Ok(_) => 0,
        Err(e) => e.code(),
    })
}

/// Checks a signature against a key; both start with their suite id.
#[wasm_bindgen]
pub fn verify(public: &[u8], msg: &[u8], sig: &[u8]) -> u8 {
    KEYS.with_borrow_mut(|keys| {
        outcome(
            keys.get(public)
                .and_then(|key| key.verify(msg, &Signature::decode(sig)?)),
        )
    })
}

/// Checks a classical signature with the cofactor rule of room events.
#[wasm_bindgen(js_name = verifyCofactored)]
pub fn verify_cofactored(public: &[u8], msg: &[u8], sig: &[u8]) -> u8 {
    KEYS.with_borrow_mut(|keys| {
        outcome(
            keys.get(public)
                .and_then(|key| key.verify_cofactored(msg, &Signature::decode(sig)?)),
        )
    })
}

/// The statement that moves the identity of `seed` to its hybrid key under `context`.
#[wasm_bindgen(js_name = upgradeStatement)]
pub fn upgrade_statement(context: &[u8], seed_bytes: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(pinned::upgrade(context, &seed(seed_bytes)?).encode())
}

/// The pinned identity after an upgrade statement: what the context stores from here on.
#[wasm_bindgen(js_name = pinnedUpgrade)]
pub fn pinned_upgrade(
    pinned_key: &[u8],
    context: &[u8],
    statement: &[u8],
) -> Result<Vec<u8>, JsError> {
    let upgraded = Pinned::stored(pinned_key)
        .and_then(|pinned| pinned.upgraded(context, &Upgrade::decode(statement)?))
        .map_err(refused)?;
    Ok(upgraded.encode())
}

/// Checks a signature against an identity as its context pinned it.
#[wasm_bindgen(js_name = pinnedVerify)]
pub fn pinned_verify(pinned_key: &[u8], msg: &[u8], sig: &[u8]) -> u8 {
    PINNED.with_borrow_mut(|pinned| {
        outcome(
            pinned
                .get(pinned_key)
                .and_then(|identity| identity.verify(msg, &Signature::decode(sig)?)),
        )
    })
}

/// Checks a room event of a pinned classical identity with the cofactor rule.
#[wasm_bindgen(js_name = pinnedVerifyCofactored)]
pub fn pinned_verify_cofactored(pinned_key: &[u8], msg: &[u8], sig: &[u8]) -> u8 {
    PINNED.with_borrow_mut(|pinned| {
        outcome(
            pinned
                .get(pinned_key)
                .and_then(|identity| identity.verify_cofactored(msg, &Signature::decode(sig)?)),
        )
    })
}

/// A key that opens what was encapsulated or sealed to its public half.
#[wasm_bindgen]
pub struct Decapsulator(DecapsulationKey);

#[wasm_bindgen]
impl Decapsulator {
    /// The key of a 32-byte seed under a suite.
    #[wasm_bindgen(constructor)]
    pub fn new(suite: u8, seed_bytes: &[u8]) -> Result<Decapsulator, JsError> {
        let suite = Suite::from_id(suite).map_err(refused)?;
        Ok(Decapsulator(DecapsulationKey::from_seed(
            suite,
            &seed(seed_bytes)?,
        )))
    }

    /// A key for one exchange, whose seed stays in the module.
    pub fn ephemeral(suite: u8) -> Result<Decapsulator, JsError> {
        let suite = Suite::from_id(suite).map_err(refused)?;
        DecapsulationKey::ephemeral(suite)
            .map(Decapsulator)
            .map_err(refused)
    }

    pub fn suite(&self) -> u8 {
        self.0.suite().id()
    }

    /// The encapsulation key, with its suite id.
    #[wasm_bindgen(js_name = publicKey)]
    pub fn public_key(&self) -> Vec<u8> {
        self.0.encapsulation_key().encode()
    }

    /// The 32-byte secret a ciphertext carries.
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0
            .decapsulate_encoded(ciphertext)
            .map(|secret| secret.as_bytes().to_vec())
            .map_err(refused)
    }

    /// Opens what `hpkeSeal` made for this key.
    #[wasm_bindgen(js_name = hpkeOpen)]
    pub fn hpke_open(&self, info: &[u8], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, JsError> {
        hpke::open(&self.0, info, aad, sealed).map_err(refused)
    }
}

/// A fresh 32-byte secret, then the ciphertext that carries it to the key's holder.
#[wasm_bindgen]
pub fn encapsulate(public: &[u8]) -> Result<Vec<u8>, JsError> {
    let sent = EncapsulationKey::decode(public)
        .and_then(|key| key.encapsulate())
        .map_err(refused)?;
    Ok([sent.secret.as_bytes().as_slice(), &sent.encode()].concat())
}

/// Seals `plain` to an encapsulation key, bound to `info` and `aad`.
#[wasm_bindgen(js_name = hpkeSeal)]
pub fn hpke_seal(public: &[u8], info: &[u8], aad: &[u8], plain: &[u8]) -> Result<Vec<u8>, JsError> {
    EncapsulationKey::decode(public)
        .and_then(|key| hpke::seal(&key, info, aad, plain))
        .map_err(refused)
}

/// Encrypts under a 32-byte key and a nonce of the cipher's length.
#[wasm_bindgen(js_name = aeadSeal)]
pub fn aead_seal(
    cipher: u8,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    plain: &[u8],
) -> Result<Vec<u8>, JsError> {
    aead::seal(aead_of(cipher)?, &seed(key)?, nonce, aad, plain).map_err(refused)
}

/// Decrypts what `aeadSeal` made.
#[wasm_bindgen(js_name = aeadOpen)]
pub fn aead_open(
    cipher: u8,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, JsError> {
    aead::open(aead_of(cipher)?, &seed(key)?, nonce, aad, sealed).map_err(refused)
}

#[wasm_bindgen]
pub fn digest(alg: u8, data: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(hash::digest(hash_of(alg)?, &[data]))
}

#[wasm_bindgen]
pub fn hmac(alg: u8, key: &[u8], data: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(hash::hmac(hash_of(alg)?, key, &[data]))
}

/// HKDF, both steps.
#[wasm_bindgen]
pub fn hkdf(alg: u8, ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, JsError> {
    kdf::hkdf(hash_of(alg)?, ikm, salt, info, len).map_err(refused)
}

#[wasm_bindgen(js_name = hkdfExtract)]
pub fn hkdf_extract(alg: u8, salt: &[u8], ikm: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(kdf::extract(hash_of(alg)?, salt, ikm))
}

#[wasm_bindgen(js_name = hkdfExpand)]
pub fn hkdf_expand(alg: u8, prk: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>, JsError> {
    kdf::expand(hash_of(alg)?, prk, info, len).map_err(refused)
}

/// The seed of one role, from a seed that serves several.
#[wasm_bindgen(js_name = roleSeed)]
pub fn role_seed(seed_bytes: &[u8], label: &str) -> Result<Vec<u8>, JsError> {
    Ok(kdf::role_seed(&seed(seed_bytes)?, label).to_vec())
}

#[wasm_bindgen]
pub fn argon2id(
    password: &[u8],
    salt: &[u8],
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    len: usize,
) -> Result<Vec<u8>, JsError> {
    kdf::argon2id(password, salt, memory_kib, passes, lanes, len).map_err(refused)
}

#[wasm_bindgen(js_name = randomBytes)]
pub fn random_bytes(len: usize) -> Result<Vec<u8>, JsError> {
    let mut out = vec![0u8; len];
    random::fill(&mut out).map_err(refused)?;
    Ok(out)
}

/// The version and key id of a sealed record, then where its nonce and its sealed bytes start;
/// nothing for bytes that are not a record.
#[wasm_bindgen(js_name = recordHeader)]
pub fn record_header(bytes: &[u8]) -> Option<Vec<u32>> {
    let record::Parts {
        header: Header { version, key_id },
        nonce,
        sealed: _,
    } = record::parts(bytes).ok()?;
    let nonce_at = record::HEADER_LEN as u32;
    Some(vec![
        u32::from(version.id()),
        key_id,
        nonce_at,
        nonce_at + nonce.len() as u32,
    ])
}

/// A fresh nonce for a device record.
#[wasm_bindgen(js_name = deviceNonce)]
pub fn device_nonce() -> Result<Vec<u8>, JsError> {
    random_bytes(Version::Device.nonce_len())
}

/// The device record of what AES-256-GCM sealed under `nonce` (the ciphertext and its tag).
#[wasm_bindgen(js_name = deviceRecord)]
pub fn device_record(key_id: u32, nonce: &[u8], sealed: &[u8]) -> Result<Vec<u8>, JsError> {
    let head = Header {
        version: Version::Device,
        key_id,
    };
    record::frame(head, nonce, sealed).map_err(refused)
}

/// The associated data of a record a device keeps: its store, its key and its room.
#[wasm_bindgen(js_name = deviceAad)]
pub fn device_aad(store: &str, key: &str, room: &str) -> Vec<u8> {
    record::device_aad(store, key, room)
}

/// SHA-256 of data that arrives in parts.
#[wasm_bindgen]
#[derive(Default)]
pub struct Sha256(hash::Sha256Stream);

#[wasm_bindgen]
impl Sha256 {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Sha256 {
        Sha256::default()
    }

    pub fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    pub fn finish(self) -> Vec<u8> {
        self.0.finish().to_vec()
    }
}

fn nonce(bytes: &[u8]) -> Result<[u8; pairing::NONCE_LEN], JsError> {
    bytes.try_into().map_err(|_| refused(Error::Length))
}

/// The new device's side of a move pairing, before the old device answers.
#[wasm_bindgen]
pub struct MoveOffer(Offer);

#[wasm_bindgen]
impl MoveOffer {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Result<MoveOffer, JsError> {
        Offer::new().map(MoveOffer).map_err(refused)
    }

    /// An offer from given randomness. Only for known-answer tests.
    #[wasm_bindgen(js_name = fromParts)]
    pub fn from_parts(seed_bytes: &[u8], nonce_bytes: &[u8]) -> Result<MoveOffer, JsError> {
        Ok(MoveOffer(Offer::from_parts(
            &seed(seed_bytes)?,
            &nonce(nonce_bytes)?,
        )))
    }

    pub fn hello(&self) -> Vec<u8> {
        self.0.hello()
    }

    pub fn fingerprint(&self) -> Vec<u8> {
        self.0.fingerprint().to_vec()
    }

    /// Takes the old device's reply. The offer is used up either way.
    pub fn answer(self, origin: &str, slot: &str, reply: &[u8]) -> Result<MoveChecked, JsError> {
        self.0
            .answer(origin, slot, reply)
            .map(MoveChecked)
            .map_err(refused)
    }
}

/// The old device's side of a move pairing, after the new device's first frame.
#[wasm_bindgen]
pub struct MoveJoin(Join);

#[wasm_bindgen]
impl MoveJoin {
    /// `scanned` is the fingerprint from a scanned code, or nothing when the code was typed.
    #[wasm_bindgen(constructor)]
    pub fn new(hello: &[u8], scanned: Option<Vec<u8>>) -> Result<MoveJoin, JsError> {
        Join::new(hello, scanned.as_deref())
            .map(MoveJoin)
            .map_err(refused)
    }

    /// A join from given randomness. Only for known-answer tests.
    #[wasm_bindgen(js_name = withParts)]
    pub fn with_parts(
        hello: &[u8],
        scanned: Option<Vec<u8>>,
        randomness: &[u8],
        nonce_bytes: &[u8],
    ) -> Result<MoveJoin, JsError> {
        let randomness: [u8; 64] = randomness.try_into().map_err(|_| refused(Error::Length))?;
        Join::with_parts(hello, scanned.as_deref(), &randomness, &nonce(nonce_bytes)?)
            .map(MoveJoin)
            .map_err(refused)
    }

    pub fn reply(&self) -> Vec<u8> {
        self.0.reply()
    }

    /// Takes the new device's revealed nonce. The join is used up either way.
    pub fn reveal(self, origin: &str, slot: &str, reveal: &[u8]) -> Result<MoveChecked, JsError> {
        self.0
            .reveal(origin, slot, reveal)
            .map(MoveChecked)
            .map_err(refused)
    }
}

/// Either side once the digits are known, before both people confirmed them.
#[wasm_bindgen]
pub struct MoveChecked(Checked);

#[wasm_bindgen]
impl MoveChecked {
    pub fn digits(&self) -> String {
        self.0.digits().to_string()
    }

    /// The frame the new device sends next; empty on the old device.
    pub fn reveal(&self) -> Vec<u8> {
        self.0.reveal()
    }

    pub fn confirm(&self) -> Vec<u8> {
        self.0.confirm()
    }

    /// The pair, once the other side's confirmation checks. Used up either way.
    pub fn paired(self, theirs: &[u8]) -> Result<MovePaired, JsError> {
        self.0.paired(theirs).map(MovePaired).map_err(refused)
    }
}

/// Two devices that confirmed the same digits.
#[wasm_bindgen]
pub struct MovePaired(Paired);

#[wasm_bindgen]
impl MovePaired {
    /// 1 on the new device, 2 on the old one.
    pub fn role(&self) -> u8 {
        self.0.role().id()
    }

    pub fn export(&self) -> Vec<u8> {
        self.0.export()
    }

    pub fn restore(bytes: &[u8]) -> Result<MovePaired, JsError> {
        Paired::restore(bytes).map(MovePaired).map_err(refused)
    }

    pub fn tag(&self, origin: &str, username: &str) -> Vec<u8> {
        self.0.tag(origin, username).to_vec()
    }

    #[wasm_bindgen(js_name = redeemSigner)]
    pub fn redeem_signer(&self, origin: &str, username: &str) -> Signer {
        Signer(self.0.redeem_key(origin, username))
    }

    #[wasm_bindgen(js_name = secretFor)]
    pub fn secret_for(&self, label: &str) -> Vec<u8> {
        self.0.secret_for(label).to_vec()
    }

    pub fn link(&self) -> Result<MoveLinking, JsError> {
        self.0.link().map(MoveLinking).map_err(refused)
    }

    /// A link from a given nonce. Only for known-answer tests.
    #[wasm_bindgen(js_name = linkWith)]
    pub fn link_with(&self, nonce_bytes: &[u8]) -> Result<MoveLinking, JsError> {
        Ok(MoveLinking(self.0.link_with(&nonce(nonce_bytes)?)))
    }
}

/// One side's half of a link, waiting for the other's.
#[wasm_bindgen]
pub struct MoveLinking(Linking);

#[wasm_bindgen]
impl MoveLinking {
    pub fn frame(&self) -> Vec<u8> {
        self.0.frame()
    }

    pub fn finish(self, theirs: &[u8]) -> Result<MoveLink, JsError> {
        self.0.finish(theirs).map(MoveLink).map_err(refused)
    }
}

/// One connection's sealed frames.
#[wasm_bindgen]
pub struct MoveLink(Link);

#[wasm_bindgen]
impl MoveLink {
    pub fn seal(&mut self, plain: &[u8], last: bool) -> Result<Vec<u8>, JsError> {
        self.0.seal(plain, last).map_err(refused)
    }

    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, JsError> {
        self.0.open(frame).map_err(refused)
    }

    pub fn ended(&self) -> bool {
        self.0.ended()
    }
}

/// What the new device signs to redeem a sign-in grant.
#[wasm_bindgen(js_name = moveRedeemMessage)]
pub fn move_redeem_message(origin: &str, grant: &str, tag: &[u8]) -> Vec<u8> {
    pairing::redeem_message(origin, grant, tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_check_answers_zero_or_the_refusal_code() {
        let key = Signer(SigningKey::from_seed(Suite::H1, &[1; 32]));
        let sig = key.sign(b"m");
        assert_eq!(key_ok(&key.public_key()), 0);
        // The identity point, of small order.
        let mut identity = [0u8; 33];
        identity[0] = Suite::C1.id();
        identity[1] = 1;
        assert_eq!(key_ok(&identity), Error::Malformed.code());
        assert_eq!(key_ok(&[1, 1]), Error::Malformed.code());
        assert_eq!(verify(&key.public_key(), b"m", &sig), 0);
        assert_eq!(verify(&key.public_key(), b"n", &sig), Error::Invalid.code());
        assert_eq!(verify(&[9; 40], b"m", &sig), Error::UnknownSuite(9).code());
        assert_eq!(
            verify_cofactored(&key.public_key(), b"m", &sig),
            Error::Unsupported.code()
        );
    }

    #[test]
    fn a_pinned_identity_moves_to_its_hybrid_key_and_stays() {
        let seed = [2u8; 32];
        let classical = Signer(SigningKey::from_seed(Suite::C1, &seed));
        let pinned = classical.public_key();
        let old = classical.sign(b"m");
        assert_eq!(pinned_verify(&pinned, b"m", &old), 0);
        assert_eq!(pinned_verify_cofactored(&pinned, b"m", &old), 0);
        let statement = pinned::upgrade(b"context", &seed).encode();
        let upgraded = Pinned::stored(&pinned)
            .and_then(|p| p.upgraded(b"context", &Upgrade::decode(&statement)?))
            .expect("upgrades")
            .encode();
        let hybrid = Signer(SigningKey::from_seed(Suite::H1, &seed));
        assert_eq!(upgraded, hybrid.public_key());
        assert_eq!(pinned_verify(&upgraded, b"m", &hybrid.sign(b"m")), 0);
        assert_eq!(
            pinned_verify(&upgraded, b"m", &old),
            Error::Downgrade.code()
        );
        assert_eq!(
            pinned_verify_cofactored(&upgraded, b"m", &old),
            Error::Downgrade.code()
        );
    }

    #[test]
    fn the_description_names_every_suite_and_refusal() {
        let text = describe();
        assert!(text.contains(r#""name":"c1""#) && text.contains(r#""name":"h1""#));
        assert!(text.contains(r#""default":2"#));
        assert!(text.contains(r#""refusals":["unknown-suite","malformed","unsupported","invalid","downgrade","length","random"]"#));
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }
}
