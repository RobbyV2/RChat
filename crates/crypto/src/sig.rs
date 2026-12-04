//! Signatures.
//!
//! `c1` is bare Ed25519: the 64 bytes RFC 8032 gives for the message itself. `h1` is Ed25519 and
//! ML-DSA-65 over the same framed message, and both must verify. A signing key comes from one
//! 32-byte seed under either suite, and the Ed25519 half is the same under both, so an identity
//! named by its Ed25519 key keeps that name when it starts to sign `h1`.

use crate::codec::{exact, split, tagged};
use crate::suite::SigAlg;
use crate::{Error, Suite, kdf};
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::IsIdentity;
use ed25519_dalek::Signer as _;
use ml_dsa::{Keypair as _, MlDsa65};
use sha2::{Digest, Sha512};

pub const SEED_LEN: usize = 32;
const ED_KEY: usize = 32;
const ED_SIG: usize = 64;
const ML_KEY: usize = 1952;
const ML_SIG: usize = 3309;
/// What both halves of an `h1` signature sign in front of the message, so neither half is a
/// signature the other suite would accept for it.
const H1_FRAME: &[u8] = b"rchat-h1-sig\0";
const H1_ML_SEED: &str = "rchat-h1 ml-dsa-65";

/// Proof that a signature verified. Only the verifiers of this crate make one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Verified {
    suite: Suite,
}

impl Verified {
    /// The suite of the signature that verified.
    pub fn suite(&self) -> Suite {
        self.suite
    }

    pub(crate) fn under(suite: Suite) -> Verified {
        Verified { suite }
    }
}

fn h1_message(msg: &[u8]) -> Vec<u8> {
    [H1_FRAME, msg].concat()
}

/// The seed in an Ed25519 PKCS#8 PEM key. The signing key of that seed under `c1` is the key the
/// file holds, and under `h1` it is the hybrid key with the same Ed25519 half.
#[cfg(feature = "pem")]
pub fn seed_from_pkcs8_pem(pem: &str) -> Result<[u8; SEED_LEN], Error> {
    use ed25519_dalek::pkcs8::DecodePrivateKey as _;
    ed25519_dalek::SigningKey::from_pkcs8_pem(pem)
        .map(|key| key.to_bytes())
        .map_err(|_| Error::Malformed)
}

/// A signature, with its suite.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    suite: Suite,
    raw: Vec<u8>,
}

impl Signature {
    /// Reads a signature that starts with its suite id.
    pub fn decode(bytes: &[u8]) -> Result<Signature, Error> {
        let (suite, raw) = split(bytes)?;
        Signature::from_raw(suite, raw)
    }

    /// A signature whose suite the field it came in decides, like the bare Ed25519 signature of
    /// a record that carries no suite id.
    pub fn from_raw(suite: Suite, raw: &[u8]) -> Result<Signature, Error> {
        match raw.len() == suite.info().signature_len {
            true => Ok(Signature {
                suite,
                raw: raw.to_vec(),
            }),
            false => Err(Error::Malformed),
        }
    }

    pub fn suite(&self) -> Suite {
        self.suite
    }

    /// The suite id and the signature.
    pub fn encode(&self) -> Vec<u8> {
        tagged(self.suite, &self.raw)
    }

    /// The signature without its suite id.
    pub fn raw(&self) -> &[u8] {
        &self.raw
    }
}

#[derive(Clone)]
enum Secret {
    Classical(ed25519_dalek::SigningKey),
    Hybrid {
        ed: ed25519_dalek::SigningKey,
        ml: Box<ml_dsa::SigningKey<MlDsa65>>,
    },
}

/// A signing key.
#[derive(Clone)]
pub struct SigningKey {
    suite: Suite,
    secret: Secret,
    public: VerifyingKey,
}

impl core::fmt::Debug for SigningKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SigningKey")
            .field("public", &self.public)
            .finish_non_exhaustive()
    }
}

impl SigningKey {
    /// The signing key of `seed` under `suite`.
    pub fn from_seed(suite: Suite, seed: &[u8; SEED_LEN]) -> SigningKey {
        let ed = ed25519_dalek::SigningKey::from_bytes(seed);
        let ed_public = ed.verifying_key();
        match suite.info().sig {
            SigAlg::Ed25519 => SigningKey {
                suite,
                public: VerifyingKey {
                    suite,
                    public: Public::Classical(ed_public),
                },
                secret: Secret::Classical(ed),
            },
            SigAlg::Ed25519MlDsa65 => {
                let mut ml_seed = kdf::role_seed(seed, H1_ML_SEED);
                let ml = ml_dsa::SigningKey::<MlDsa65>::from_seed(&ml_seed.into());
                zeroize::Zeroize::zeroize(&mut ml_seed);
                SigningKey {
                    suite,
                    public: VerifyingKey {
                        suite,
                        public: Public::Hybrid {
                            ed: ed_public,
                            ml: Box::new(ml.verifying_key()),
                        },
                    },
                    secret: Secret::Hybrid {
                        ed,
                        ml: Box::new(ml),
                    },
                }
            }
        }
    }

    pub fn suite(&self) -> Suite {
        self.suite
    }

    pub fn verifying_key(&self) -> &VerifyingKey {
        &self.public
    }

    /// Signs `msg`. The same key and message always give the same signature.
    pub fn sign(&self, msg: &[u8]) -> Signature {
        let raw = match &self.secret {
            Secret::Classical(ed) => ed.sign(msg).to_bytes().to_vec(),
            Secret::Hybrid { ed, ml } => {
                let framed = h1_message(msg);
                let lattice = ml
                    .expanded_key()
                    .sign_deterministic(&framed, &[])
                    .unwrap_or_else(|_| unreachable!("an empty context is within the limit"));
                [
                    ed.sign(&framed).to_bytes().as_slice(),
                    lattice.encode().as_slice(),
                ]
                .concat()
            }
        };
        Signature {
            suite: self.suite,
            raw,
        }
    }
}

#[derive(Clone)]
enum Public {
    Classical(ed25519_dalek::VerifyingKey),
    Hybrid {
        ed: ed25519_dalek::VerifyingKey,
        ml: Box<ml_dsa::VerifyingKey<MlDsa65>>,
    },
}

/// A verifying key, decoded once and kept.
#[derive(Clone)]
pub struct VerifyingKey {
    suite: Suite,
    public: Public,
}

impl core::fmt::Debug for VerifyingKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VerifyingKey")
            .field("suite", &self.suite)
            .field("classical", &self.classical_bytes())
            .finish_non_exhaustive()
    }
}

impl PartialEq for VerifyingKey {
    fn eq(&self, other: &VerifyingKey) -> bool {
        self.encode() == other.encode()
    }
}

impl Eq for VerifyingKey {}

/// An Ed25519 point in its one canonical encoding.
fn canonical_point(bytes: &[u8; 32]) -> Option<EdwardsPoint> {
    let point = CompressedEdwardsY(*bytes).decompress()?;
    (point.compress().as_bytes() == bytes).then_some(point)
}

/// An Ed25519 key in its canonical encoding and outside the small-order subgroup: a
/// small-order key signs for anyone.
fn ed_key(bytes: &[u8; ED_KEY]) -> Result<ed25519_dalek::VerifyingKey, Error> {
    let point = canonical_point(bytes).ok_or(Error::Malformed)?;
    if point.is_small_order() {
        return Err(Error::Malformed);
    }
    ed25519_dalek::VerifyingKey::from_bytes(bytes).map_err(|_| Error::Malformed)
}

impl VerifyingKey {
    /// Reads a key that starts with its suite id.
    pub fn decode(bytes: &[u8]) -> Result<VerifyingKey, Error> {
        let (suite, raw) = split(bytes)?;
        VerifyingKey::from_raw(suite, raw)
    }

    /// A key whose suite the field it came in decides, like the bare Ed25519 key of a record
    /// that carries no suite id.
    pub fn from_raw(suite: Suite, raw: &[u8]) -> Result<VerifyingKey, Error> {
        if raw.len() != suite.info().verifying_key_len {
            return Err(Error::Malformed);
        }
        let public = match suite.info().sig {
            SigAlg::Ed25519 => Public::Classical(ed_key(&exact(raw)?)?),
            SigAlg::Ed25519MlDsa65 => {
                let (ed, ml) = raw.split_at(ED_KEY);
                let encoded: [u8; ML_KEY] = exact(ml)?;
                Public::Hybrid {
                    ed: ed_key(&exact(ed)?)?,
                    ml: Box::new(ml_dsa::VerifyingKey::<MlDsa65>::decode(&encoded.into())),
                }
            }
        };
        Ok(VerifyingKey { suite, public })
    }

    pub fn suite(&self) -> Suite {
        self.suite
    }

    /// The key without its suite id.
    pub fn raw(&self) -> Vec<u8> {
        match &self.public {
            Public::Classical(ed) => ed.to_bytes().to_vec(),
            Public::Hybrid { ed, ml } => {
                [ed.to_bytes().as_slice(), ml.encode().as_slice()].concat()
            }
        }
    }

    /// The suite id and the key.
    pub fn encode(&self) -> Vec<u8> {
        tagged(self.suite, &self.raw())
    }

    /// The Ed25519 half: the whole key under `c1`, and under `h1` the part that stays the same
    /// when an identity moves from `c1`.
    pub fn classical_bytes(&self) -> [u8; ED_KEY] {
        match &self.public {
            Public::Classical(ed) | Public::Hybrid { ed, .. } => ed.to_bytes(),
        }
    }

    /// Verifies `sig` over `msg`. The signature's suite must be the key's.
    ///
    /// Ed25519 is checked as RFC 8032 writes it, without the cofactor: canonical encodings, no
    /// small-order key or R, `s` below the group order and `sB = R + kA`.
    pub fn verify(&self, msg: &[u8], sig: &Signature) -> Result<Verified, Error> {
        if sig.suite != self.suite {
            return Err(Error::Unsupported);
        }
        let accepted = match &self.public {
            Public::Classical(ed) => ed_strict(ed, msg, &sig.raw),
            Public::Hybrid { ed, ml } => {
                let framed = h1_message(msg);
                let (ed_sig, ml_sig) = sig.raw.split_at(ED_SIG);
                // Both halves are always checked, so the time taken says nothing about which
                // one refused.
                let classical = ed_strict(ed, &framed, ed_sig);
                let lattice = ml_ok(ml, &framed, ml_sig);
                classical & lattice
            }
        };
        match accepted {
            true => Ok(Verified::under(self.suite)),
            false => Err(Error::Invalid),
        }
    }

    /// Verifies a `c1` signature with the cofactor, the rule of classical room events:
    /// canonical encodings, no small-order key, `s` below the group order and
    /// `[8](sB - R - kA) = 0`. Every replica of a room must give one answer for an event, so
    /// those events keep this rule. Other suites have no such rule.
    pub fn verify_cofactored(&self, msg: &[u8], sig: &Signature) -> Result<Verified, Error> {
        let (Public::Classical(ed), Suite::C1) = (&self.public, sig.suite) else {
            return Err(Error::Unsupported);
        };
        match ed_cofactored(ed, msg, &sig.raw) {
            true => Ok(Verified::under(self.suite)),
            false => Err(Error::Invalid),
        }
    }
}

fn ed_strict(key: &ed25519_dalek::VerifyingKey, msg: &[u8], sig: &[u8]) -> bool {
    let Ok(sig) = <[u8; ED_SIG]>::try_from(sig) else {
        return false;
    };
    key.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&sig))
        .is_ok()
}

fn ed_cofactored(key: &ed25519_dalek::VerifyingKey, msg: &[u8], sig: &[u8]) -> bool {
    let Ok(sig) = <[u8; ED_SIG]>::try_from(sig) else {
        return false;
    };
    let (r_bytes, s_bytes) = sig.split_at(32);
    let (Ok(r_bytes), Ok(s_bytes)) = (<[u8; 32]>::try_from(r_bytes), <[u8; 32]>::try_from(s_bytes))
    else {
        return false;
    };
    let Some(r) = canonical_point(&r_bytes) else {
        return false;
    };
    let Some(s) = Option::<Scalar>::from(Scalar::from_canonical_bytes(s_bytes)) else {
        return false;
    };
    let a = key.to_edwards();
    let mut hash = Sha512::new();
    hash.update(r_bytes);
    hash.update(key.as_bytes());
    hash.update(msg);
    let k = Scalar::from_bytes_mod_order_wide(&hash.finalize().into());
    // sB - kA - R, cleared of its small-order part.
    let left = EdwardsPoint::vartime_double_scalar_mul_basepoint(&k, &-a, &s) - r;
    left.mul_by_cofactor().is_identity()
}

fn ml_ok(key: &ml_dsa::VerifyingKey<MlDsa65>, msg: &[u8], sig: &[u8]) -> bool {
    let Ok(encoded) = <[u8; ML_SIG]>::try_from(sig) else {
        return false;
    };
    ml_dsa::Signature::<MlDsa65>::decode(&encoded.into())
        .is_some_and(|sig| key.verify_with_context(msg, &[], &sig))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "pem")]
    #[test]
    fn a_pem_key_gives_its_seed() {
        // RFC 8410, section 10.3: an Ed25519 private key.
        let pem = "-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEINTuctv5E1hK1bbY8fdp+K06/nwoy/HU++CXqI9EdVhC\n-----END PRIVATE KEY-----\n";
        let seed = seed_from_pkcs8_pem(pem).expect("a key");
        assert_eq!(
            seed.to_vec(),
            unhex("d4ee72dbf913584ad5b6d8f1f769f8ad3afe7c28cbf1d4fbe097a88f44755842")
        );
        let key = SigningKey::from_seed(Suite::C1, &seed);
        assert_eq!(
            key.verifying_key().raw(),
            unhex("19bf44096984cdfe8541bac167dc3b96c85086aa30b6b6cb0c5c38ad703166e1")
        );
        assert_eq!(seed_from_pkcs8_pem("not a key"), Err(Error::Malformed));
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn a_classical_key_signs_what_rfc_8032_signs() {
        // RFC 8032, 7.1, test 2.
        let seed: [u8; 32] =
            unhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
                .try_into()
                .expect("32 bytes");
        let key = SigningKey::from_seed(Suite::C1, &seed);
        assert_eq!(
            key.verifying_key().raw(),
            unhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
        );
        let sig = key.sign(&[0x72]);
        assert_eq!(
            sig.raw(),
            unhex(concat!(
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da",
                "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
            ))
        );
        assert_eq!(
            key.verifying_key().verify(&[0x72], &sig).map(|v| v.suite()),
            Ok(Suite::C1)
        );
        assert!(key.verifying_key().verify_cofactored(&[0x72], &sig).is_ok());
        assert_eq!(
            key.verifying_key().verify(&[0x73], &sig),
            Err(Error::Invalid)
        );
        assert_eq!(
            key.verifying_key().verify_cofactored(&[0x73], &sig),
            Err(Error::Invalid)
        );
    }

    #[test]
    fn a_seed_keeps_its_ed25519_key_under_both_suites() {
        let seed = [3u8; 32];
        let classical = SigningKey::from_seed(Suite::C1, &seed);
        let hybrid = SigningKey::from_seed(Suite::H1, &seed);
        assert_eq!(
            classical.verifying_key().classical_bytes(),
            hybrid.verifying_key().classical_bytes()
        );
        assert_eq!(classical.verifying_key().encode().len(), 1 + 32);
        assert_eq!(hybrid.verifying_key().encode().len(), 1 + 32 + 1952);
        assert_eq!(hybrid.sign(b"m").encode().len(), 1 + 64 + 3309);
    }

    #[test]
    fn a_hybrid_signature_needs_both_halves() {
        let key = SigningKey::from_seed(Suite::H1, &[4; 32]);
        let public = VerifyingKey::decode(&key.verifying_key().encode()).expect("decodes");
        assert_eq!(&public, key.verifying_key());
        let sig = key.sign(b"message");
        assert_eq!(sig, key.sign(b"message"));
        assert_eq!(
            public.verify(b"message", &sig).map(|v| v.suite()),
            Ok(Suite::H1)
        );
        assert_eq!(public.verify(b"other", &sig), Err(Error::Invalid));

        let other = SigningKey::from_seed(Suite::H1, &[5; 32]).sign(b"message");
        // The Ed25519 half of another key with this key's ML-DSA half, and the other way round.
        let mixed = |ed: &Signature, ml: &Signature| {
            Signature::from_raw(Suite::H1, &[&ed.raw()[..64], &ml.raw()[64..]].concat())
                .expect("a signature")
        };
        assert_eq!(
            public.verify(b"message", &mixed(&other, &sig)),
            Err(Error::Invalid)
        );
        assert_eq!(
            public.verify(b"message", &mixed(&sig, &other)),
            Err(Error::Invalid)
        );
        assert!(public.verify(b"message", &mixed(&sig, &sig)).is_ok());
    }

    #[test]
    fn neither_half_of_a_hybrid_signature_is_a_classical_signature() {
        let seed = [6u8; 32];
        let hybrid = SigningKey::from_seed(Suite::H1, &seed);
        let classical = SigningKey::from_seed(Suite::C1, &seed);
        let sig = hybrid.sign(b"message");
        let half = Signature::from_raw(Suite::C1, &sig.raw()[..64]).expect("64 bytes");
        assert_eq!(
            classical.verifying_key().verify(b"message", &half),
            Err(Error::Invalid)
        );
        // A signature of one suite is never checked against a key of the other.
        assert_eq!(
            hybrid.verifying_key().verify(b"message", &half),
            Err(Error::Unsupported)
        );
        assert_eq!(
            classical.verifying_key().verify(b"message", &sig),
            Err(Error::Unsupported)
        );
        assert_eq!(
            hybrid.verifying_key().verify_cofactored(b"message", &sig),
            Err(Error::Unsupported)
        );
    }

    #[test]
    fn keys_and_signatures_say_their_suite_first() {
        let key = SigningKey::from_seed(Suite::H1, &[7; 32]);
        let encoded = key.verifying_key().encode();
        assert_eq!(encoded[0], 2);
        let sig = key.sign(b"m").encode();
        assert_eq!(sig[0], 2);
        assert_eq!(Signature::decode(&sig).expect("decodes").suite(), Suite::H1);

        let mut unknown = encoded.clone();
        unknown[0] = 9;
        assert_eq!(
            VerifyingKey::decode(&unknown).err(),
            Some(Error::UnknownSuite(9))
        );
        assert_eq!(
            VerifyingKey::decode(&encoded[..100]).err(),
            Some(Error::Malformed)
        );
        assert_eq!(VerifyingKey::decode(&[]).err(), Some(Error::Malformed));
        assert_eq!(
            Signature::decode(&[9, 0]).err(),
            Some(Error::UnknownSuite(9))
        );
        assert_eq!(Signature::decode(&sig[..100]).err(), Some(Error::Malformed));
    }

    #[test]
    fn small_order_and_non_canonical_keys_are_refused() {
        // The identity point, a point of order 8, and the identity with y written as y + p.
        let identity = unhex("0100000000000000000000000000000000000000000000000000000000000000");
        let order8 = unhex("26e8958fc2b227b045c3f489f2ef98f0d5dfac05d3c63339b13802886d53fc05");
        let wrapped = unhex("eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f");
        for raw in [identity, order8, wrapped] {
            assert_eq!(
                VerifyingKey::from_raw(Suite::C1, &raw).err(),
                Some(Error::Malformed)
            );
            let hybrid = [raw.as_slice(), &[0u8; 1952]].concat();
            assert_eq!(
                VerifyingKey::from_raw(Suite::H1, &hybrid).err(),
                Some(Error::Malformed)
            );
        }
    }
}
