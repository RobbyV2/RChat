//! The end-to-end encryption protocol shared by the server and the client.

pub mod codec;
pub mod envelope;
pub mod ephemeral;
pub mod notice;
pub mod profile;

use std::fmt;

/// Why a protocol step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A KeyPackage lifetime outside 1 to `KEYPACKAGE_DAYS_MAX` days, or a time it cannot hold.
    Lifetime,
    /// Group context extensions that cannot stand together.
    Extensions,
    /// A field too long for its two-byte length.
    TooLong,
    /// Credential identity bytes that do not name a device, a guest or the compliance member.
    Identity,
    /// Group binding bytes that do not decode.
    Group,
    /// A notice body that does not parse.
    Notice,
    /// Envelope bytes that do not decode, or content that cannot be sealed.
    Envelope,
    /// Content that does not open under its key in its place.
    Decrypt,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Lifetime => "KeyPackage lifetime out of range",
            Error::Extensions => "Invalid group extensions",
            Error::TooLong => "Field too long",
            Error::Identity => "Invalid credential identity",
            Error::Group => "Invalid group binding",
            Error::Notice => "Invalid notice",
            Error::Envelope => "Invalid envelope",
            Error::Decrypt => "Could not decrypt",
        })
    }
}

impl std::error::Error for Error {}

/// The crate's version, as its builds report it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
