//! An identity as one context knows it, and the one direction it may move.
//!
//! A context (a room, a contact list, the instances a site has met) pins each identity at the
//! strongest suite the identity has published there. [`Pinned::verify`] is the only way to
//! check a signature against a pinned identity, and a hybrid identity has no classical check:
//! once it has published a hybrid key, a classical signature under its name is refused.
//!
//! An identity is named by its Ed25519 key under either suite, and its hybrid key holds that
//! same Ed25519 key. A context that replays its history holds each identity as it stood at each
//! position: classical up to the position of its upgrade statement, hybrid from there on.

use crate::sig::{Signature, Verified, VerifyingKey};
use crate::{Error, Suite};

const UPGRADE_TAG: &[u8] = b"rchat-upgrade1\0";

/// What an upgrade statement signs: the context's label, the classical key the identity is
/// named by, and the hybrid key it signs with from here on.
pub fn upgrade_message(context: &[u8], classical: &[u8; 32], hybrid: &VerifyingKey) -> Vec<u8> {
    let key = hybrid.encode();
    [
        UPGRADE_TAG,
        &(context.len() as u32).to_be_bytes(),
        context,
        classical.as_slice(),
        &(key.len() as u32).to_be_bytes(),
        &key,
    ]
    .concat()
}

/// A statement that moves an identity to a hybrid key: the classical key signs the hybrid key,
/// and the hybrid key signs back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgrade {
    pub hybrid: VerifyingKey,
    /// The classical key's signature over [`upgrade_message`].
    pub by_classical: Signature,
    /// The hybrid key's signature over the same bytes.
    pub by_hybrid: Signature,
}

impl Upgrade {
    /// The hybrid key, then the two signatures, each with its suite id.
    pub fn encode(&self) -> Vec<u8> {
        [
            self.hybrid.encode(),
            self.by_classical.encode(),
            self.by_hybrid.encode(),
        ]
        .concat()
    }

    /// Reads what [`Upgrade::encode`] wrote.
    pub fn decode(bytes: &[u8]) -> Result<Upgrade, Error> {
        let (hybrid, rest) = take(bytes, |suite| suite.info().verifying_key_len)?;
        let (by_classical, rest) = take(rest, |suite| suite.info().signature_len)?;
        let (by_hybrid, rest) = take(rest, |suite| suite.info().signature_len)?;
        if !rest.is_empty() {
            return Err(Error::Malformed);
        }
        Ok(Upgrade {
            hybrid: VerifyingKey::decode(hybrid)?,
            by_classical: Signature::decode(by_classical)?,
            by_hybrid: Signature::decode(by_hybrid)?,
        })
    }
}

/// Splits off one object that starts with its suite id and has the length its suite gives it.
fn take(bytes: &[u8], len: fn(Suite) -> usize) -> Result<(&[u8], &[u8]), Error> {
    let suite = Suite::from_id(*bytes.first().ok_or(Error::Malformed)?)?;
    bytes
        .split_at_checked(1 + len(suite))
        .ok_or(Error::Malformed)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum State {
    Classical(VerifyingKey),
    Hybrid(VerifyingKey),
}

/// An identity at the strongest suite it has published in one context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinned(State);

impl Pinned {
    /// An identity known by a classical key alone.
    pub fn classical(key: VerifyingKey) -> Result<Pinned, Error> {
        match key.suite() {
            Suite::C1 => Ok(Pinned(State::Classical(key))),
            Suite::H1 => Err(Error::Unsupported),
        }
    }

    /// What a context stored with [`Pinned::encode`] for an identity it had pinned.
    pub fn stored(bytes: &[u8]) -> Result<Pinned, Error> {
        let key = VerifyingKey::decode(bytes)?;
        Ok(Pinned(match key.suite() {
            Suite::C1 => State::Classical(key),
            Suite::H1 => State::Hybrid(key),
        }))
    }

    /// The key the identity is pinned at, with its suite id: what a context stores.
    pub fn encode(&self) -> Vec<u8> {
        self.key().encode()
    }

    /// The identity after `upgrade`, read under the context's label. An identity that already
    /// holds a hybrid key keeps it: the first statement wins.
    pub fn upgraded(self, context: &[u8], upgrade: &Upgrade) -> Result<Pinned, Error> {
        let State::Classical(classical) = self.0 else {
            return Err(Error::Downgrade);
        };
        let Upgrade {
            hybrid,
            by_classical,
            by_hybrid,
        } = upgrade;
        if !hybrid.suite().at_least(Suite::H1) {
            return Err(Error::Downgrade);
        }
        let name = classical.classical_bytes();
        if hybrid.classical_bytes() != name {
            return Err(Error::Invalid);
        }
        let message = upgrade_message(context, &name, hybrid);
        classical.verify(&message, by_classical)?;
        hybrid.verify(&message, by_hybrid)?;
        Ok(Pinned(State::Hybrid(hybrid.clone())))
    }

    /// The suite a signature under this identity must have.
    pub fn suite(&self) -> Suite {
        match &self.0 {
            State::Classical(key) | State::Hybrid(key) => key.suite(),
        }
    }

    /// The Ed25519 key the identity is named by.
    pub fn name(&self) -> [u8; 32] {
        self.key().classical_bytes()
    }

    /// The key signatures are checked against.
    pub fn key(&self) -> &VerifyingKey {
        match &self.0 {
            State::Classical(key) | State::Hybrid(key) => key,
        }
    }

    /// Verifies `sig` over `msg` at the identity's suite. A signature of a weaker suite is
    /// refused as a downgrade, whatever key would have accepted it.
    pub fn verify(&self, msg: &[u8], sig: &Signature) -> Result<Verified, Error> {
        match &self.0 {
            State::Classical(key) => key.verify(msg, sig),
            State::Hybrid(key) => match sig.suite().at_least(key.suite()) {
                true => key.verify(msg, sig),
                false => Err(Error::Downgrade),
            },
        }
    }

    /// Verifies a room event of a classical identity with the cofactor rule (see
    /// [`VerifyingKey::verify_cofactored`]). A hybrid identity has no such check.
    pub fn verify_cofactored(&self, msg: &[u8], sig: &Signature) -> Result<Verified, Error> {
        match &self.0 {
            State::Classical(key) => key.verify_cofactored(msg, sig),
            State::Hybrid(_) => Err(Error::Downgrade),
        }
    }
}

/// Makes the statement that moves the identity of `seed` to its hybrid key under `context`.
pub fn upgrade(context: &[u8], seed: &[u8; 32]) -> Upgrade {
    let classical = crate::sig::SigningKey::from_seed(Suite::C1, seed);
    let hybrid = crate::sig::SigningKey::from_seed(Suite::H1, seed);
    let message = upgrade_message(
        context,
        &classical.verifying_key().classical_bytes(),
        hybrid.verifying_key(),
    );
    Upgrade {
        hybrid: hybrid.verifying_key().clone(),
        by_classical: classical.sign(&message),
        by_hybrid: hybrid.sign(&message),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sig::SigningKey;

    const CONTEXT: &[u8] = b"test identity";

    fn classical(seed: u8) -> (SigningKey, Pinned) {
        let key = SigningKey::from_seed(Suite::C1, &[seed; 32]);
        let pinned = Pinned::classical(key.verifying_key().clone()).expect("classical");
        (key, pinned)
    }

    #[test]
    fn a_classical_identity_verifies_classical_signatures() {
        let (key, pinned) = classical(1);
        assert_eq!(pinned.suite(), Suite::C1);
        assert_eq!(pinned.name(), key.verifying_key().classical_bytes());
        assert!(pinned.verify(b"m", &key.sign(b"m")).is_ok());
        assert!(pinned.verify_cofactored(b"m", &key.sign(b"m")).is_ok());
        assert_eq!(pinned.verify(b"n", &key.sign(b"m")), Err(Error::Invalid));
    }

    #[test]
    fn an_upgraded_identity_refuses_classical_signatures() {
        let seed = [2u8; 32];
        let (key, pinned) = classical(2);
        let name = pinned.name();
        let pinned = pinned
            .upgraded(CONTEXT, &upgrade(CONTEXT, &seed))
            .expect("upgrades");
        assert_eq!(pinned.suite(), Suite::H1);
        assert_eq!(pinned.name(), name);
        let hybrid = SigningKey::from_seed(Suite::H1, &seed);
        assert_eq!(
            pinned.verify(b"m", &hybrid.sign(b"m")).map(|v| v.suite()),
            Ok(Suite::H1)
        );
        // The classical key still makes valid signatures; the identity no longer takes them.
        let old = key.sign(b"m");
        assert!(key.verifying_key().verify(b"m", &old).is_ok());
        assert_eq!(pinned.verify(b"m", &old), Err(Error::Downgrade));
        assert_eq!(pinned.verify_cofactored(b"m", &old), Err(Error::Downgrade));
    }

    #[test]
    fn the_first_upgrade_wins() {
        let (_, pinned) = classical(3);
        let first = pinned
            .upgraded(CONTEXT, &upgrade(CONTEXT, &[3; 32]))
            .expect("upgrades");
        let again = first.clone().upgraded(CONTEXT, &upgrade(CONTEXT, &[3; 32]));
        assert_eq!(again, Err(Error::Downgrade));
    }

    #[test]
    fn an_upgrade_needs_both_keys_and_its_own_context() {
        let (_, pinned) = classical(4);
        let good = upgrade(CONTEXT, &[4; 32]);
        // Another identity's statement.
        assert_eq!(
            pinned
                .clone()
                .upgraded(CONTEXT, &upgrade(CONTEXT, &[5; 32])),
            Err(Error::Invalid)
        );
        // The same statement read under another label.
        assert_eq!(
            pinned.clone().upgraded(b"other", &good),
            Err(Error::Invalid)
        );
        // A hybrid key that did not sign back.
        let stranger = SigningKey::from_seed(Suite::H1, &[6; 32]);
        let classical_key = SigningKey::from_seed(Suite::C1, &[4; 32]);
        let message = upgrade_message(CONTEXT, &pinned.name(), stranger.verifying_key());
        let forged = Upgrade {
            hybrid: stranger.verifying_key().clone(),
            by_classical: classical_key.sign(&message),
            by_hybrid: good.by_hybrid.clone(),
        };
        assert_eq!(
            pinned.clone().upgraded(CONTEXT, &forged),
            Err(Error::Invalid)
        );
        // A classical key in the hybrid key's place.
        let weak = Upgrade {
            hybrid: classical_key.verifying_key().clone(),
            by_classical: classical_key.sign(&message),
            by_hybrid: classical_key.sign(&message),
        };
        assert_eq!(
            pinned.clone().upgraded(CONTEXT, &weak),
            Err(Error::Downgrade)
        );
        assert!(pinned.upgraded(CONTEXT, &good).is_ok());
    }

    #[test]
    fn a_hybrid_key_with_another_ed25519_key_is_not_this_identity() {
        // Both keys sign, and the hybrid key is another seed's.
        let (_, pinned) = classical(8);
        let ours = SigningKey::from_seed(Suite::C1, &[8; 32]);
        let other = SigningKey::from_seed(Suite::H1, &[9; 32]);
        let message = upgrade_message(CONTEXT, &pinned.name(), other.verifying_key());
        let statement = Upgrade {
            hybrid: other.verifying_key().clone(),
            by_classical: ours.sign(&message),
            by_hybrid: other.sign(&message),
        };
        assert_eq!(pinned.upgraded(CONTEXT, &statement), Err(Error::Invalid));
    }

    #[test]
    fn a_stored_identity_and_a_statement_round_trip() {
        let (_, pinned) = classical(10);
        assert_eq!(Pinned::stored(&pinned.encode()), Ok(pinned.clone()));
        let statement = upgrade(CONTEXT, &[10; 32]);
        let read = Upgrade::decode(&statement.encode()).expect("decodes");
        assert_eq!(read, statement);
        let hybrid = pinned.upgraded(CONTEXT, &read).expect("upgrades");
        let stored = Pinned::stored(&hybrid.encode()).expect("decodes");
        assert_eq!(stored, hybrid);
        let old = SigningKey::from_seed(Suite::C1, &[10; 32]).sign(b"m");
        assert_eq!(stored.verify(b"m", &old), Err(Error::Downgrade));
        let mut long = statement.encode();
        long.push(0);
        assert_eq!(Upgrade::decode(&long), Err(Error::Malformed));
        assert_eq!(Upgrade::decode(&long[..100]), Err(Error::Malformed));
        assert_eq!(Upgrade::decode(&[]), Err(Error::Malformed));
    }

    #[test]
    fn a_hybrid_key_is_not_pinned_as_classical() {
        let hybrid = SigningKey::from_seed(Suite::H1, &[7; 32]);
        assert_eq!(
            Pinned::classical(hybrid.verifying_key().clone()),
            Err(Error::Unsupported)
        );
    }
}
