//! The suites: one table decides every algorithm.
//!
//! Adding a suite is a new [`Suite`], its row in [`SUITES`] and its vectors. A new algorithm is a
//! new variant of the role's enum, and the compiler lists every `match` that must learn it.

use crate::Error;
use crate::aead::Aead;
use crate::hash::Hash;

/// A versioned set of algorithms. The id is the first byte of everything made under it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Suite {
    /// Classical: Ed25519 and X25519 alone. Kept to read and verify what exists under it.
    C1 = 1,
    /// Hybrid: a classical and a post-quantum algorithm together, safe while either holds.
    H1 = 2,
}

/// How a suite signs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SigAlg {
    Ed25519,
    /// Ed25519 and ML-DSA-65 over the same framed message; both must verify.
    Ed25519MlDsa65,
}

/// How a suite agrees on a secret with the holder of a key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KemAlg {
    /// X25519 as a KEM: the ciphertext is an ephemeral public key.
    X25519,
    /// X25519 and ML-KEM-768 combined (X-Wing).
    XWing,
}

/// One row of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub suite: Suite,
    pub name: &'static str,
    pub sig: SigAlg,
    pub kem: KemAlg,
    pub aead: Aead,
    /// The hash of transcripts and signature inputs.
    pub hash: Hash,
    /// The hash under HKDF.
    pub kdf: Hash,
    /// Whether the suite seals to a public key.
    pub hpke: bool,
    /// Higher holds against more attackers. An identity never goes back to a lower rank.
    pub rank: u8,
    /// Whether new objects are made under the suite. Otherwise it only reads what exists.
    pub writes: bool,
    /// Whether a pairing over a transport of very small frames may run its key exchange under
    /// the suite.
    pub constrained: bool,
    pub verifying_key_len: usize,
    pub signature_len: usize,
    pub encapsulation_key_len: usize,
    pub ciphertext_len: usize,
}

pub const SUITES: [Info; 2] = [
    Info {
        suite: Suite::C1,
        name: "c1",
        sig: SigAlg::Ed25519,
        kem: KemAlg::X25519,
        aead: Aead::Aes256Gcm,
        hash: Hash::Sha256,
        kdf: Hash::Sha256,
        hpke: false,
        rank: 1,
        writes: false,
        constrained: false,
        verifying_key_len: 32,
        signature_len: 64,
        encapsulation_key_len: 32,
        ciphertext_len: 32,
    },
    Info {
        suite: Suite::H1,
        name: "h1",
        sig: SigAlg::Ed25519MlDsa65,
        kem: KemAlg::XWing,
        aead: Aead::Aes256Gcm,
        hash: Hash::Sha512,
        kdf: Hash::Sha512,
        hpke: true,
        rank: 2,
        writes: true,
        constrained: true,
        verifying_key_len: 32 + 1952,
        signature_len: 64 + 3309,
        encapsulation_key_len: 1216,
        ciphertext_len: 1120,
    },
];

impl Suite {
    /// The suite of everything new.
    pub const DEFAULT: Suite = Suite::H1;

    pub const fn id(self) -> u8 {
        self as u8
    }

    pub const fn from_id(id: u8) -> Result<Suite, Error> {
        match id {
            1 => Ok(Suite::C1),
            2 => Ok(Suite::H1),
            other => Err(Error::UnknownSuite(other)),
        }
    }

    pub const fn info(self) -> &'static Info {
        match self {
            Suite::C1 => &SUITES[0],
            Suite::H1 => &SUITES[1],
        }
    }

    pub const fn name(self) -> &'static str {
        self.info().name
    }

    /// Whether this suite holds against at least what `other` holds against.
    pub const fn at_least(self, other: Suite) -> bool {
        self.info().rank >= other.info().rank
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_row_is_its_own_suite() {
        for info in &SUITES {
            assert_eq!(info.suite.info(), info);
            assert_eq!(Suite::from_id(info.suite.id()), Ok(info.suite));
        }
        assert_eq!(Suite::from_id(0), Err(Error::UnknownSuite(0)));
        assert_eq!(Suite::from_id(3), Err(Error::UnknownSuite(3)));
    }

    #[test]
    fn new_objects_use_the_hybrid_suite() {
        assert_eq!(Suite::DEFAULT, Suite::H1);
        assert!(Suite::H1.info().writes);
        assert!(!Suite::C1.info().writes);
        assert!(Suite::H1.at_least(Suite::C1));
        assert!(!Suite::C1.at_least(Suite::H1));
    }
}
