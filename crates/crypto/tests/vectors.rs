//! Known answers for every suite and role.
//!
//! `ml_dsa_65.json` and `ml_kem_768.json` are NIST's sample answers for FIPS 204 and FIPS 203,
//! `x_wing.json` the X-Wing draft's, and the published answers of the classical algorithms are
//! in `c1.json` and `symmetric.json`. `h1.json` pins what this crate writes under the hybrid
//! suite. The browser builds are held to the same files.

use rchat_crypto::aead::{self, Aead};
use rchat_crypto::hash::{self, Hash};
use rchat_crypto::kem::{DecapsulationKey, EncapsulationKey};
use rchat_crypto::pinned::{Pinned, Upgrade};
use rchat_crypto::sig::{Signature, SigningKey, VerifyingKey};
use rchat_crypto::{Error, Suite, hpke, kdf};
use serde::Deserialize;
use serde::de::DeserializeOwned;

fn load<T: DeserializeOwned>(name: &str) -> T {
    let path = format!("{}/tests/vectors/{name}.json", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

mod hexed {
    use serde::{Deserialize, Deserializer};

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(d)?;
        hex::decode(&text).map_err(serde::de::Error::custom)
    }

    pub mod option {
        use serde::{Deserialize, Deserializer};

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
            let text = Option::<String>::deserialize(d)?;
            text.map(|t| hex::decode(&t).map_err(serde::de::Error::custom))
                .transpose()
        }
    }
}

fn seed(bytes: &[u8]) -> [u8; 32] {
    bytes.try_into().expect("a 32-byte seed")
}

#[derive(Deserialize)]
struct Signed {
    #[serde(with = "hexed")]
    seed: Vec<u8>,
    #[serde(with = "hexed")]
    public: Vec<u8>,
    #[serde(with = "hexed")]
    msg: Vec<u8>,
    #[serde(with = "hexed")]
    sig: Vec<u8>,
}

#[derive(Deserialize)]
struct KemCase {
    #[serde(with = "hexed")]
    seed: Vec<u8>,
    #[serde(with = "hexed")]
    public: Vec<u8>,
    #[serde(with = "hexed")]
    randomness: Vec<u8>,
    #[serde(with = "hexed")]
    ciphertext: Vec<u8>,
    #[serde(with = "hexed")]
    secret: Vec<u8>,
}

fn kem_case(suite: Suite, case: &KemCase) {
    let key = DecapsulationKey::from_seed(suite, &seed(&case.seed));
    assert_eq!(key.encapsulation_key().raw(), case.public);
    let public = EncapsulationKey::from_raw(suite, &case.public).expect("a key");
    let randomness: [u8; 64] = case.randomness.as_slice().try_into().expect("64 bytes");
    let sent = public.encapsulate_with(&randomness).expect("encapsulates");
    assert_eq!(sent.ciphertext, case.ciphertext);
    assert_eq!(sent.secret.as_bytes().as_slice(), case.secret);
    let got = key.decapsulate(&case.ciphertext).expect("decapsulates");
    assert_eq!(got.as_bytes().as_slice(), case.secret);
}

#[derive(Deserialize)]
struct ClassicalVerify {
    name: String,
    #[serde(with = "hexed")]
    public: Vec<u8>,
    #[serde(with = "hexed")]
    msg: Vec<u8>,
    #[serde(with = "hexed")]
    sig: Vec<u8>,
    strict: bool,
    cofactored: bool,
}

#[derive(Deserialize)]
struct Classical {
    sign: Vec<Signed>,
    verify: Vec<ClassicalVerify>,
    kem: Vec<KemCase>,
    kem_refused: Vec<String>,
}

#[test]
fn classical_signatures_are_the_rfc_8032_ones() {
    let Classical { sign, .. } = load("c1");
    assert_eq!(sign.len(), 3);
    for case in sign {
        let key = SigningKey::from_seed(Suite::C1, &seed(&case.seed));
        assert_eq!(key.verifying_key().raw(), case.public);
        let sig = key.sign(&case.msg);
        assert_eq!(sig.raw(), case.sig);
        let public = VerifyingKey::from_raw(Suite::C1, &case.public).expect("a key");
        assert!(public.verify(&case.msg, &sig).is_ok());
        assert!(public.verify_cofactored(&case.msg, &sig).is_ok());
    }
}

#[test]
fn each_classical_rule_accepts_what_its_reference_accepts() {
    let Classical { verify, .. } = load("c1");
    let mut only_cofactored = 0;
    for case in verify {
        let answers = VerifyingKey::from_raw(Suite::C1, &case.public)
            .and_then(|key| Ok((key, Signature::from_raw(Suite::C1, &case.sig)?)))
            .map(|(key, sig)| {
                (
                    key.verify(&case.msg, &sig).is_ok(),
                    key.verify_cofactored(&case.msg, &sig).is_ok(),
                )
            })
            .unwrap_or((false, false));
        assert_eq!(answers, (case.strict, case.cofactored), "{}", case.name);
        only_cofactored += usize::from(case.cofactored && !case.strict);
    }
    assert_eq!(only_cofactored, 3);
}

#[test]
fn the_classical_exchange_matches_rfc_7748_and_refuses_low_order_points() {
    let Classical {
        kem, kem_refused, ..
    } = load("c1");
    for case in &kem {
        kem_case(Suite::C1, case);
    }
    let key = DecapsulationKey::from_seed(Suite::C1, &seed(&kem[0].seed));
    for point in kem_refused {
        let point = hex::decode(&point).expect("hex");
        assert_eq!(
            key.decapsulate(&point).err(),
            Some(Error::Invalid),
            "{point:02x?}"
        );
        let theirs = EncapsulationKey::from_raw(Suite::C1, &point).expect("32 bytes");
        assert_eq!(theirs.encapsulate().err(), Some(Error::Invalid));
    }
}

#[derive(Deserialize)]
struct HybridCase {
    name: String,
    #[serde(default, with = "hexed::option")]
    public: Option<Vec<u8>>,
    #[serde(default, with = "hexed::option")]
    sig: Option<Vec<u8>>,
    flip: Option<usize>,
    ok: bool,
}

#[derive(Deserialize)]
struct HybridVerify {
    #[serde(with = "hexed")]
    public: Vec<u8>,
    #[serde(with = "hexed")]
    msg: Vec<u8>,
    #[serde(with = "hexed")]
    sig: Vec<u8>,
    cases: Vec<HybridCase>,
}

#[derive(Deserialize)]
struct Sealed {
    #[serde(with = "hexed")]
    seed: Vec<u8>,
    #[serde(with = "hexed")]
    info: Vec<u8>,
    #[serde(with = "hexed")]
    aad: Vec<u8>,
    #[serde(with = "hexed")]
    sealed: Vec<u8>,
    #[serde(with = "hexed")]
    plain: Vec<u8>,
}

#[derive(Deserialize)]
struct UpgradeCase {
    #[serde(with = "hexed")]
    seed: Vec<u8>,
    #[serde(with = "hexed")]
    context: Vec<u8>,
    #[serde(with = "hexed")]
    classical: Vec<u8>,
    #[serde(with = "hexed")]
    hybrid: Vec<u8>,
    #[serde(with = "hexed")]
    by_classical: Vec<u8>,
    #[serde(with = "hexed")]
    by_hybrid: Vec<u8>,
}

#[derive(Deserialize)]
struct Hybrid {
    sign: Vec<Signed>,
    verify: HybridVerify,
    hpke: Vec<Sealed>,
    upgrade: Vec<UpgradeCase>,
}

#[test]
fn hybrid_keys_and_signatures_are_the_pinned_bytes() {
    let Hybrid { sign, .. } = load("h1");
    for case in sign {
        let key = SigningKey::from_seed(Suite::H1, &seed(&case.seed));
        assert_eq!(key.verifying_key().encode(), case.public);
        assert_eq!(key.sign(&case.msg).encode(), case.sig);
        let classical = SigningKey::from_seed(Suite::C1, &seed(&case.seed));
        assert_eq!(case.public[1..33], classical.verifying_key().raw());
        let public = VerifyingKey::decode(&case.public).expect("a key");
        let sig = Signature::decode(&case.sig).expect("a signature");
        assert_eq!(
            public.verify(&case.msg, &sig).map(|v| v.suite()),
            Ok(Suite::H1)
        );
    }
}

#[test]
fn a_hybrid_signature_verifies_only_whole_and_under_its_key() {
    let Hybrid { verify, .. } = load("h1");
    let HybridVerify {
        public,
        msg,
        sig,
        cases,
    } = verify;
    assert!(cases.iter().any(|c| c.ok));
    for case in cases {
        let public = case.public.unwrap_or_else(|| public.clone());
        let mut sig = case.sig.unwrap_or_else(|| sig.clone());
        if let Some(at) = case.flip {
            sig[at] ^= 1;
        }
        let ok = VerifyingKey::decode(&public)
            .and_then(|key| key.verify(&msg, &Signature::decode(&sig)?))
            .is_ok();
        assert_eq!(ok, case.ok, "{}", case.name);
    }
}

#[test]
fn sealed_bytes_from_another_implementation_open() {
    let Hybrid { hpke: sealed, .. } = load("h1");
    assert_eq!(sealed.len(), 2);
    for case in sealed {
        let key = DecapsulationKey::from_seed(Suite::H1, &seed(&case.seed));
        assert_eq!(
            hpke::open(&key, &case.info, &case.aad, &case.sealed),
            Ok(case.plain.clone())
        );
        let mut changed = case.sealed.clone();
        changed[1] ^= 1;
        assert_eq!(
            hpke::open(&key, &case.info, &case.aad, &changed),
            Err(Error::Invalid)
        );
    }
}

#[test]
fn an_upgrade_statement_is_the_pinned_bytes_and_moves_the_identity() {
    let Hybrid { upgrade, .. } = load("h1");
    for case in upgrade {
        let made = rchat_crypto::pinned::upgrade(&case.context, &seed(&case.seed));
        assert_eq!(made.hybrid.encode(), case.hybrid);
        assert_eq!(made.by_classical.encode(), case.by_classical);
        assert_eq!(made.by_hybrid.encode(), case.by_hybrid);
        let read = Upgrade {
            hybrid: VerifyingKey::decode(&case.hybrid).expect("a key"),
            by_classical: Signature::decode(&case.by_classical).expect("a signature"),
            by_hybrid: Signature::decode(&case.by_hybrid).expect("a signature"),
        };
        let classical = VerifyingKey::decode(&case.classical).expect("a key");
        let pinned = Pinned::classical(classical).expect("classical");
        let pinned = pinned.upgraded(&case.context, &read).expect("upgrades");
        assert_eq!(pinned.suite(), Suite::H1);
        assert_eq!(pinned.name().as_slice(), &case.classical[1..]);
    }
}

#[derive(Deserialize)]
struct XWing {
    cases: Vec<KemCase>,
}

#[test]
fn the_hybrid_exchange_matches_the_x_wing_draft() {
    let XWing { cases } = load("x_wing");
    assert_eq!(cases.len(), 3);
    for case in &cases {
        kem_case(Suite::H1, case);
    }
}

fn hash_named(name: &str) -> Hash {
    match name {
        "sha256" => Hash::Sha256,
        "sha384" => Hash::Sha384,
        "sha512" => Hash::Sha512,
        other => panic!("unknown hash {other}"),
    }
}

#[derive(Deserialize)]
struct DigestCase {
    hash: String,
    #[serde(with = "hexed")]
    msg: Vec<u8>,
    #[serde(with = "hexed")]
    digest: Vec<u8>,
}

#[derive(Deserialize)]
struct HmacCase {
    hash: String,
    #[serde(with = "hexed")]
    key: Vec<u8>,
    #[serde(with = "hexed")]
    msg: Vec<u8>,
    #[serde(with = "hexed")]
    mac: Vec<u8>,
}

#[derive(Deserialize)]
struct HkdfCase {
    hash: String,
    #[serde(with = "hexed")]
    ikm: Vec<u8>,
    #[serde(with = "hexed")]
    salt: Vec<u8>,
    #[serde(with = "hexed")]
    info: Vec<u8>,
    len: usize,
    #[serde(with = "hexed")]
    okm: Vec<u8>,
}

#[derive(Deserialize)]
struct AeadCase {
    aead: String,
    #[serde(with = "hexed")]
    key: Vec<u8>,
    #[serde(with = "hexed")]
    nonce: Vec<u8>,
    #[serde(with = "hexed")]
    aad: Vec<u8>,
    #[serde(with = "hexed")]
    plain: Vec<u8>,
    #[serde(with = "hexed")]
    sealed: Vec<u8>,
}

#[derive(Deserialize)]
struct ArgonCase {
    #[serde(with = "hexed")]
    password: Vec<u8>,
    #[serde(with = "hexed")]
    salt: Vec<u8>,
    memory_kib: u32,
    passes: u32,
    lanes: u32,
    len: usize,
    #[serde(with = "hexed")]
    okm: Vec<u8>,
}

#[derive(Deserialize)]
struct RoleSeed {
    #[serde(with = "hexed")]
    seed: Vec<u8>,
    label: String,
    #[serde(with = "hexed")]
    out: Vec<u8>,
}

#[derive(Deserialize)]
struct Symmetric {
    digest: Vec<DigestCase>,
    hmac: Vec<HmacCase>,
    hkdf: Vec<HkdfCase>,
    aead: Vec<AeadCase>,
    argon2id: Vec<ArgonCase>,
    role_seed: Vec<RoleSeed>,
}

#[test]
fn hashes_macs_and_derivations_give_the_pinned_answers() {
    let Symmetric {
        digest,
        hmac,
        hkdf,
        aead: _,
        argon2id,
        role_seed,
    } = load("symmetric");
    for case in digest {
        assert_eq!(
            hash::digest(hash_named(&case.hash), &[&case.msg]),
            case.digest
        );
    }
    for case in hmac {
        assert_eq!(
            hash::hmac(hash_named(&case.hash), &case.key, &[&case.msg]),
            case.mac
        );
    }
    for case in hkdf {
        let okm = kdf::hkdf(
            hash_named(&case.hash),
            &case.ikm,
            &case.salt,
            &case.info,
            case.len,
        );
        assert_eq!(okm, Ok(case.okm));
    }
    for case in argon2id {
        let okm = kdf::argon2id(
            &case.password,
            &case.salt,
            case.memory_kib,
            case.passes,
            case.lanes,
            case.len,
        );
        assert_eq!(okm, Ok(case.okm));
    }
    for case in role_seed {
        assert_eq!(
            kdf::role_seed(&seed(&case.seed), &case.label).as_slice(),
            case.out
        );
    }
}

#[test]
fn ciphers_give_the_pinned_answers() {
    let Symmetric { aead: cases, .. } = load("symmetric");
    assert_eq!(cases.len(), 3);
    for case in cases {
        let alg = match case.aead.as_str() {
            "aes-256-gcm" => Aead::Aes256Gcm,
            "xchacha20-poly1305" => Aead::XChaCha20Poly1305,
            other => panic!("unknown cipher {other}"),
        };
        let key: [u8; 32] = case.key.as_slice().try_into().expect("a 32-byte key");
        assert_eq!(
            aead::seal(alg, &key, &case.nonce, &case.aad, &case.plain),
            Ok(case.sealed.clone())
        );
        assert_eq!(
            aead::open(alg, &key, &case.nonce, &case.aad, &case.sealed),
            Ok(case.plain)
        );
    }
}

mod fips {
    use super::{hexed, load};
    use ml_dsa::MlDsa65;
    use ml_kem::kem::Decapsulate as _;
    #[allow(deprecated)]
    use ml_kem::{ExpandedKeyEncoding as _, KeyExport as _};
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct DsaKey {
        #[serde(with = "hexed")]
        seed: Vec<u8>,
        #[serde(with = "hexed")]
        public: Vec<u8>,
    }

    #[derive(Deserialize)]
    struct DsaVerify {
        reason: String,
        #[serde(with = "hexed")]
        public: Vec<u8>,
        #[serde(with = "hexed")]
        msg: Vec<u8>,
        #[serde(with = "hexed")]
        context: Vec<u8>,
        #[serde(with = "hexed")]
        sig: Vec<u8>,
        ok: bool,
    }

    #[derive(Deserialize)]
    struct DsaSign {
        #[serde(with = "hexed")]
        secret: Vec<u8>,
        #[serde(with = "hexed")]
        msg: Vec<u8>,
        #[serde(with = "hexed")]
        context: Vec<u8>,
        #[serde(with = "hexed")]
        sig: Vec<u8>,
    }

    #[derive(Deserialize)]
    struct Dsa {
        key_gen: Vec<DsaKey>,
        verify: Vec<DsaVerify>,
        sign: Vec<DsaSign>,
    }

    #[test]
    fn ml_dsa_65_matches_the_fips_204_samples() {
        let Dsa {
            key_gen,
            verify,
            sign,
        } = load("ml_dsa_65");
        assert_eq!((key_gen.len(), verify.len(), sign.len()), (2, 4, 1));
        for case in key_gen {
            let seed: [u8; 32] = case.seed.as_slice().try_into().expect("a seed");
            let key = ml_dsa::SigningKey::<MlDsa65>::from_seed(&seed.into());
            assert_eq!(
                ml_dsa::Keypair::verifying_key(&key).encode().as_slice(),
                case.public
            );
        }
        for case in verify {
            let public = ml_dsa::VerifyingKey::<MlDsa65>::decode(
                &case.public.as_slice().try_into().expect("a key"),
            );
            let ok = ml_dsa::Signature::<MlDsa65>::decode(
                &case.sig.as_slice().try_into().expect("a signature"),
            )
            .is_some_and(|sig| public.verify_with_context(&case.msg, &case.context, &sig));
            assert_eq!(ok, case.ok, "{}", case.reason);
        }
        for case in sign {
            #[allow(deprecated)]
            let key = ml_dsa::ExpandedSigningKey::<MlDsa65>::from_expanded(
                &case.secret.as_slice().try_into().expect("a key"),
            );
            let sig = key
                .sign_deterministic(&case.msg, &case.context)
                .expect("signs");
            assert_eq!(sig.encode().as_slice(), case.sig);
        }
    }

    #[derive(Deserialize)]
    struct KemKey {
        #[serde(with = "hexed")]
        d: Vec<u8>,
        #[serde(with = "hexed")]
        z: Vec<u8>,
        #[serde(with = "hexed")]
        public: Vec<u8>,
        #[serde(with = "hexed")]
        secret: Vec<u8>,
    }

    #[derive(Deserialize)]
    struct KemSend {
        #[serde(with = "hexed")]
        public: Vec<u8>,
        #[serde(with = "hexed")]
        m: Vec<u8>,
        #[serde(with = "hexed")]
        ciphertext: Vec<u8>,
        #[serde(with = "hexed")]
        secret: Vec<u8>,
    }

    #[derive(Deserialize)]
    struct KemOpen {
        reason: String,
        #[serde(with = "hexed")]
        key: Vec<u8>,
        #[serde(with = "hexed")]
        ciphertext: Vec<u8>,
        #[serde(with = "hexed")]
        secret: Vec<u8>,
    }

    #[derive(Deserialize)]
    struct Kem {
        key_gen: Vec<KemKey>,
        encapsulate: Vec<KemSend>,
        decapsulate: Vec<KemOpen>,
    }

    type Secret = ml_kem::DecapsulationKey768;
    type Public = ml_kem::EncapsulationKey768;

    #[test]
    fn ml_kem_768_matches_the_fips_203_samples() {
        let Kem {
            key_gen,
            encapsulate,
            decapsulate,
        } = load("ml_kem_768");
        assert_eq!(
            (key_gen.len(), encapsulate.len(), decapsulate.len()),
            (2, 2, 2)
        );
        for case in key_gen {
            let seed = [case.d.as_slice(), &case.z].concat();
            let key = Secret::from_seed(seed.as_slice().try_into().expect("a seed"));
            assert_eq!(key.encapsulation_key().to_bytes().as_slice(), case.public);
            #[allow(deprecated)]
            let expanded = key.to_expanded_bytes();
            assert_eq!(expanded.as_slice(), case.secret);
        }
        for case in encapsulate {
            let key = Public::new(&case.public.as_slice().try_into().expect("a key"))
                .expect("a valid key");
            let (ciphertext, secret) =
                key.encapsulate_deterministic(&case.m.as_slice().try_into().expect("32 bytes"));
            assert_eq!(ciphertext.as_slice(), case.ciphertext);
            assert_eq!(secret.as_slice(), case.secret);
        }
        for case in decapsulate {
            #[allow(deprecated)]
            let key = Secret::from_expanded_bytes(&case.key.as_slice().try_into().expect("a key"))
                .expect("a valid key");
            let secret =
                key.decapsulate(&case.ciphertext.as_slice().try_into().expect("a ciphertext"));
            assert_eq!(secret.as_slice(), case.secret, "{}", case.reason);
        }
    }
}
