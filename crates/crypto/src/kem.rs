//! Key encapsulation: a secret shared with the holder of a key.
//!
//! `c1` is X25519 used as a KEM, the exchange of the classical pairwise handshake: the
//! ciphertext is the sender's ephemeral public key and the secret is the shared point. `h1` is
//! X-Wing, X25519 and ML-KEM-768 combined, and its secret holds while either does.

use crate::codec::{exact, split, tagged};
use crate::suite::KemAlg;
use crate::{Error, Suite, random};
use x_wing::{Decapsulate as _, Decapsulator as _, KeyExport as _};
use zeroize::Zeroize;

pub const SEED_LEN: usize = 32;
pub const SECRET_LEN: usize = 32;

/// What both sides hold after an encapsulation. Wiped when dropped.
#[derive(Clone, PartialEq, Eq)]
pub struct SharedSecret([u8; SECRET_LEN]);

impl Drop for SharedSecret {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl SharedSecret {
    pub fn as_bytes(&self) -> &[u8; SECRET_LEN] {
        &self.0
    }
}

#[derive(Clone)]
enum Public {
    X25519(x25519_dalek::PublicKey),
    XWing(Box<x_wing::EncapsulationKey>),
}

/// A key others encapsulate to.
#[derive(Clone)]
pub struct EncapsulationKey {
    suite: Suite,
    public: Public,
}

impl core::fmt::Debug for EncapsulationKey {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("EncapsulationKey")
            .field("suite", &self.suite)
            .finish_non_exhaustive()
    }
}

impl PartialEq for EncapsulationKey {
    fn eq(&self, other: &EncapsulationKey) -> bool {
        self.encode() == other.encode()
    }
}

impl Eq for EncapsulationKey {}

/// A ciphertext, and the secret it carries.
pub struct Encapsulated {
    pub suite: Suite,
    /// What goes to the key's holder, without a suite id.
    pub ciphertext: Vec<u8>,
    pub secret: SharedSecret,
}

impl Encapsulated {
    /// The suite id and the ciphertext.
    pub fn encode(&self) -> Vec<u8> {
        tagged(self.suite, &self.ciphertext)
    }
}

impl EncapsulationKey {
    /// Reads a key that starts with its suite id.
    pub fn decode(bytes: &[u8]) -> Result<EncapsulationKey, Error> {
        let (suite, raw) = split(bytes)?;
        EncapsulationKey::from_raw(suite, raw)
    }

    /// A key whose suite the field it came in decides.
    pub fn from_raw(suite: Suite, raw: &[u8]) -> Result<EncapsulationKey, Error> {
        if raw.len() != suite.info().encapsulation_key_len {
            return Err(Error::Malformed);
        }
        let public = match suite.info().kem {
            KemAlg::X25519 => Public::X25519(x25519_dalek::PublicKey::from(exact::<32>(raw)?)),
            KemAlg::XWing => Public::XWing(Box::new(
                x_wing::EncapsulationKey::try_from(raw).map_err(|_| Error::Malformed)?,
            )),
        };
        Ok(EncapsulationKey { suite, public })
    }

    pub fn suite(&self) -> Suite {
        self.suite
    }

    /// The key without its suite id.
    pub fn raw(&self) -> Vec<u8> {
        match &self.public {
            Public::X25519(key) => key.as_bytes().to_vec(),
            Public::XWing(key) => key.to_bytes().to_vec(),
        }
    }

    /// The suite id and the key.
    pub fn encode(&self) -> Vec<u8> {
        tagged(self.suite, &self.raw())
    }

    /// A fresh secret, and the ciphertext that carries it to the key's holder.
    pub fn encapsulate(&self) -> Result<Encapsulated, Error> {
        let mut randomness = random::array::<64>()?;
        let out = self.encapsulate_with(&randomness);
        randomness.zeroize();
        out
    }

    /// Encapsulates with the given randomness: X25519 takes the first 32 bytes as its ephemeral
    /// secret, X-Wing all 64. Only for known-answer tests; the bytes must never repeat.
    #[doc(hidden)]
    pub fn encapsulate_with(&self, randomness: &[u8; 64]) -> Result<Encapsulated, Error> {
        match &self.public {
            Public::X25519(key) => {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&randomness[..32]);
                let ephemeral = x25519_dalek::StaticSecret::from(seed);
                seed.zeroize();
                Ok(Encapsulated {
                    suite: self.suite,
                    ciphertext: x25519_dalek::PublicKey::from(&ephemeral)
                        .as_bytes()
                        .to_vec(),
                    secret: contributory(ephemeral.diffie_hellman(key))?,
                })
            }
            Public::XWing(key) => {
                let (ciphertext, secret) = key.encapsulate_deterministic(&(*randomness).into());
                Ok(Encapsulated {
                    suite: self.suite,
                    ciphertext: ciphertext.to_vec(),
                    secret: SharedSecret(secret.into()),
                })
            }
        }
    }
}

/// The shared point, unless it is the all-zero one a low-order public key forces.
fn contributory(shared: x25519_dalek::SharedSecret) -> Result<SharedSecret, Error> {
    match shared.was_contributory() {
        true => Ok(SharedSecret(shared.to_bytes())),
        false => Err(Error::Invalid),
    }
}

enum Secret {
    X25519(x25519_dalek::StaticSecret),
    XWing(Box<x_wing::DecapsulationKey>),
}

/// A key that opens what was encapsulated to its public half.
pub struct DecapsulationKey {
    public: EncapsulationKey,
    secret: Secret,
}

impl DecapsulationKey {
    /// The key of `seed` under `suite`. A seed serves one role: see [`crate::kdf::role_seed`].
    pub fn from_seed(suite: Suite, seed: &[u8; SEED_LEN]) -> DecapsulationKey {
        match suite.info().kem {
            KemAlg::X25519 => {
                let secret = x25519_dalek::StaticSecret::from(*seed);
                DecapsulationKey {
                    public: EncapsulationKey {
                        suite,
                        public: Public::X25519(x25519_dalek::PublicKey::from(&secret)),
                    },
                    secret: Secret::X25519(secret),
                }
            }
            KemAlg::XWing => {
                let secret = x_wing::DecapsulationKey::from(*seed);
                DecapsulationKey {
                    public: EncapsulationKey {
                        suite,
                        public: Public::XWing(Box::new(secret.encapsulation_key().clone())),
                    },
                    secret: Secret::XWing(Box::new(secret)),
                }
            }
        }
    }

    /// A key from fresh randomness, for one exchange.
    pub fn ephemeral(suite: Suite) -> Result<DecapsulationKey, Error> {
        let mut seed = random::array::<SEED_LEN>()?;
        let key = DecapsulationKey::from_seed(suite, &seed);
        seed.zeroize();
        Ok(key)
    }

    pub fn suite(&self) -> Suite {
        self.public.suite
    }

    pub fn encapsulation_key(&self) -> &EncapsulationKey {
        &self.public
    }

    /// The secret a ciphertext that starts with its suite id carries.
    pub fn decapsulate_encoded(&self, bytes: &[u8]) -> Result<SharedSecret, Error> {
        let (suite, raw) = split(bytes)?;
        match suite == self.public.suite {
            true => self.decapsulate(raw),
            false => Err(Error::Unsupported),
        }
    }

    /// The secret a ciphertext (without a suite id) carries.
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<SharedSecret, Error> {
        if ciphertext.len() != self.public.suite.info().ciphertext_len {
            return Err(Error::Malformed);
        }
        match &self.secret {
            Secret::X25519(secret) => {
                let theirs = x25519_dalek::PublicKey::from(exact::<32>(ciphertext)?);
                contributory(secret.diffie_hellman(&theirs))
            }
            Secret::XWing(secret) => {
                let ciphertext =
                    x_wing::Ciphertext::try_from(ciphertext).map_err(|_| Error::Malformed)?;
                Ok(SharedSecret(secret.decapsulate(&ciphertext).into()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
            .collect()
    }

    #[test]
    fn the_classical_exchange_is_the_rfc_7748_one() {
        // RFC 7748, 6.1: Alice's and Bob's keys and their shared secret.
        let alice: [u8; 32] =
            unhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
                .try_into()
                .expect("32 bytes");
        let bob: [u8; 32] =
            unhex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
                .try_into()
                .expect("32 bytes");
        let key = DecapsulationKey::from_seed(Suite::C1, &alice);
        assert_eq!(
            key.encapsulation_key().raw(),
            unhex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        );
        let mut randomness = [0u8; 64];
        randomness[..32].copy_from_slice(&bob);
        let sent = key
            .encapsulation_key()
            .encapsulate_with(&randomness)
            .expect("encapsulates");
        assert_eq!(
            sent.ciphertext,
            unhex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
        );
        let shared = unhex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        assert_eq!(sent.secret.as_bytes().as_slice(), shared);
        assert_eq!(
            key.decapsulate(&sent.ciphertext)
                .expect("decapsulates")
                .as_bytes()
                .as_slice(),
            shared
        );
    }

    #[test]
    fn both_sides_hold_one_secret_under_each_suite() {
        for suite in [Suite::C1, Suite::H1] {
            let key = DecapsulationKey::ephemeral(suite).expect("a key");
            let public =
                EncapsulationKey::decode(&key.encapsulation_key().encode()).expect("decodes");
            assert_eq!(&public, key.encapsulation_key());
            assert_eq!(public.raw().len(), suite.info().encapsulation_key_len);
            let sent = public.encapsulate().expect("encapsulates");
            assert_eq!(sent.ciphertext.len(), suite.info().ciphertext_len);
            let got = key.decapsulate(&sent.ciphertext).expect("decapsulates");
            assert!(got == sent.secret);
            let got = key
                .decapsulate_encoded(&sent.encode())
                .expect("decapsulates");
            assert!(got == sent.secret);
            let other = match suite {
                Suite::C1 => Suite::H1,
                Suite::H1 => Suite::C1,
            };
            let mut relabeled = sent.encode();
            relabeled[0] = other.id();
            assert_eq!(
                key.decapsulate_encoded(&relabeled).err(),
                Some(Error::Unsupported)
            );
            let again = public.encapsulate().expect("encapsulates");
            assert!(again.secret != sent.secret);
            assert_eq!(
                key.decapsulate(&sent.ciphertext[1..]).err(),
                Some(Error::Malformed)
            );
        }
    }

    #[test]
    fn a_low_order_classical_key_gives_no_secret() {
        let key = DecapsulationKey::from_seed(Suite::C1, &[1; 32]);
        assert_eq!(key.decapsulate(&[0; 32]).err(), Some(Error::Invalid));
        let zero = EncapsulationKey::from_raw(Suite::C1, &[0; 32]).expect("32 bytes");
        assert_eq!(zero.encapsulate().err(), Some(Error::Invalid));
    }

    #[test]
    fn a_changed_hybrid_ciphertext_gives_another_secret() {
        let key = DecapsulationKey::from_seed(Suite::H1, &[2; 32]);
        let sent = key
            .encapsulation_key()
            .encapsulate_with(&[3; 64])
            .expect("encapsulates");
        let mut changed = sent.ciphertext.clone();
        changed[0] ^= 1;
        let got = key.decapsulate(&changed).expect("decapsulates");
        assert!(got != sent.secret);
    }

    #[test]
    fn keys_say_their_suite_first() {
        let key = DecapsulationKey::from_seed(Suite::H1, &[4; 32]);
        let encoded = key.encapsulation_key().encode();
        assert_eq!(encoded.len(), 1 + 1216);
        assert_eq!(encoded[0], 2);
        let mut unknown = encoded.clone();
        unknown[0] = 7;
        assert_eq!(
            EncapsulationKey::decode(&unknown).err(),
            Some(Error::UnknownSuite(7))
        );
        assert_eq!(
            EncapsulationKey::decode(&encoded[..40]).err(),
            Some(Error::Malformed)
        );
    }
}
