//! The end-to-end encryption protocol shared by the server and the client.

pub mod profile;

use std::fmt;

/// Why a protocol step failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// A KeyPackage lifetime outside 1 to `KEYPACKAGE_DAYS_MAX` days, or a time it cannot hold.
    Lifetime,
    /// Group context extensions that cannot stand together.
    Extensions,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Error::Lifetime => "KeyPackage lifetime out of range",
            Error::Extensions => "Invalid group extensions",
        })
    }
}

impl std::error::Error for Error {}

/// The crate's version, as its builds report it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
