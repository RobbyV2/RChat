//! Every key exchange, signature and cipher the app uses, named by role and chosen by suite.
//!
//! A caller asks for a role (`sig`, `kem`, `hpke`, `aead`, `kdf`, `hash`) under a [`Suite`]; the
//! table in [`suite`] decides the algorithm. Every key, signature, ciphertext and sealed blob
//! starts with its suite id, so a reader knows what it holds before it parses the rest.

pub mod aead;
pub mod cache;
pub mod file;
pub mod hash;
pub mod hpke;
pub mod kdf;
pub mod kem;
pub mod pairing;
pub mod pinned;
pub mod random;
pub mod record;
pub mod sig;
pub mod suite;

mod codec;

pub use pinned::{Pinned, Upgrade};
pub use sig::Verified;
pub use suite::Suite;

/// Why a step was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The bytes name a suite this build does not know. A reader that takes input from peers
    /// ignores the object.
    UnknownSuite(u8),
    /// The suite is known and the bytes are not a valid object of it.
    Malformed,
    /// The suite is known and has no such role, or the object's suite is not the key's.
    Unsupported,
    /// The signature does not verify, or the sealed bytes do not open.
    Invalid,
    /// The object is of a weaker suite than the identity has published.
    Downgrade,
    /// A length or parameter is outside what the algorithm takes.
    Length,
    /// The system gave no randomness.
    Random,
}

impl Error {
    /// Every refusal's name, at the index of its code less one.
    pub const KINDS: [&'static str; 7] = [
        "unknown-suite",
        "malformed",
        "unsupported",
        "invalid",
        "downgrade",
        "length",
        "random",
    ];

    /// A number for the refusal, from 1. Zero is left for "no refusal".
    pub const fn code(&self) -> u8 {
        match self {
            Error::UnknownSuite(_) => 1,
            Error::Malformed => 2,
            Error::Unsupported => 3,
            Error::Invalid => 4,
            Error::Downgrade => 5,
            Error::Length => 6,
            Error::Random => 7,
        }
    }

    /// A stable name for the refusal.
    pub const fn kind(&self) -> &'static str {
        Error::KINDS[self.code() as usize - 1]
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(self.kind())
    }
}

impl core::error::Error for Error {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_refusal_has_its_own_code_and_name() {
        let all = [
            Error::UnknownSuite(9),
            Error::Malformed,
            Error::Unsupported,
            Error::Invalid,
            Error::Downgrade,
            Error::Length,
            Error::Random,
        ];
        for (at, error) in all.iter().enumerate() {
            assert_eq!(usize::from(error.code()), at + 1);
            assert_eq!(error.kind(), Error::KINDS[at]);
            assert_eq!(error.to_string(), Error::KINDS[at]);
        }
    }
}
