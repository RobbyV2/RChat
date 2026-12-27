//! Typed access to a single RChat instance.
//!
//! The client is cheap to clone. Clones share a connection pool, a session and
//! the offset measured from the instance's clock. No files are written unless
//! the caller selects a data directory.
#![forbid(unsafe_code)]

mod call;
#[cfg(feature = "e2ee")]
pub mod encryption;
mod events;
pub use events::{Commands, Context, Event, EventHandler, Events};
mod gateway;
#[cfg(feature = "p2p")]
pub use gateway::{PeerFiles, Receipt};
mod http;
mod pace;
#[cfg(feature = "p2p")]
mod peer;
#[cfg(feature = "p2p")]
pub use peer::{Identity, PeerCall, PeerCallEvent, PeerEvents, PeerOptions};
mod places;
pub use places::{Author, Channel, Member, Message, Place, PlaceKind};
mod session;
mod storage;
pub use session::{SecondFactor, SignedIn};
pub use storage::StorageVault;
mod trust;
pub use call::{Api, Call, Operation, RawBody};
pub use gateway::{Gateway, GatewayEvent, Subscriptions};
pub use reqwest::multipart;
#[rustfmt::skip]
#[path="gen.rs"]
pub mod api;
pub use http::{Client, ClientBuilder, Response};
pub use rchat_wire as wire;
pub use reqwest::Method;
use std::fmt;
use zeroize::{Zeroize, Zeroizing};

/// A secret can only be read explicitly. It cannot be serialized as part of a request.
pub struct Secret<T: Zeroize>(Zeroizing<T>);

impl<T: Zeroize> Secret<T> {
    pub fn new(value: T) -> Self {
        Self(Zeroizing::new(value))
    }

    pub fn expose(&self) -> &T {
        &self.0
    }
}

impl<T: Zeroize> fmt::Debug for Secret<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[redacted]")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReasonKind {
    Known(wire::ReasonKind),
    Other(String),
}

/// Metadata describing a failed request. The instance's message and fields
/// remain available to the caller, but are never included in diagnostic output.
pub struct Refusal {
    pub api: wire::ApiError,
    pub kind: Option<ReasonKind>,
}

pub enum Error {
    Origin,
    Path,
    Credential,
    Proxy,
    Transport,
    TooLarge,
    Content,
    Encrypted,
    Attachment,
    #[cfg(feature = "p2p")]
    Peer,
    Storage,
    Trust,
    Encode,
    Decode,
    Api(Box<Refusal>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Origin => "invalid RChat origin",
            Self::Path => "invalid API path",
            Self::Credential => "invalid credential",
            Self::Proxy => "invalid proxy configuration",
            Self::Transport => "could not reach the instance",
            Self::Storage => "could not open private client storage",
            Self::Trust => "the instance trust check could not be completed",
            #[cfg(feature = "p2p")]
            Self::Peer => "peer operation unavailable",
            Self::Attachment => "peer attachment unavailable",
            Self::Content => "invalid message content",
            Self::Encrypted => "this message requires an encryption device",
            Self::TooLarge => "response exceeded the size limit",
            Self::Encode => "could not encode the request",
            Self::Decode => "invalid response from the instance",
            Self::Api(e) => return write!(f, "RChat returned HTTP {}", e.api.status),
        })
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;
