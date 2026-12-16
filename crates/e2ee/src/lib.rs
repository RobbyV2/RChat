//! The end-to-end encryption protocol shared by the server and the client.

pub mod client;
pub mod codec;
pub mod derive;
pub mod device;
pub mod ds;
pub mod envelope;
pub mod ephemeral;
#[cfg(any(test, feature = "fixtures"))]
pub mod fixtures;
pub mod hpke;
pub mod notice;
pub mod profile;
mod store;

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
    /// An MLS step the library refused.
    Mls,
    /// Bytes that are not the MLS message expected.
    Message,
    /// A group this device is not in.
    NoGroup,
    /// A commit that removed this device from its group.
    Removed,
    /// Stored state that does not read back.
    Stored,
    /// A KeyPackage outside the profile.
    KeyPackage,
    /// A group whose keys are of an older suite than the profile's.
    OlderSuite,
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
            Error::Mls => "Group operation refused",
            Error::Message => "Invalid group message",
            Error::NoGroup => "Unknown group",
            Error::Removed => "Removed from the group",
            Error::Stored => "Invalid stored state",
            Error::KeyPackage => "Invalid KeyPackage",
            Error::OlderSuite => "Group of an older suite",
        })
    }
}

impl std::error::Error for Error {}

/// The crate's version, as its builds report it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
