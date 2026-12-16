//! Who asks: what the trust service binds a string to and counts a requester by.

use std::net::{IpAddr, Ipv4Addr};

use axum::http::HeaderMap;
use axum::http::header::USER_AGENT;
use rchat_pow::service::{Request, Session};
use sha2::{Digest, Sha256};

use crate::api::{ApiError, ResolvedCaller, budget};

/// The request header that carries a device's client id.
pub const CLIENT_HEADER: &str = "x-trust-client";
/// The request header that carries a trust token.
pub const TOKEN_HEADER: &str = "x-trust-token";

/// The caller of one request: the address group and the wider network around it, the client
/// id and user agent it sent, and its session.
pub struct Asker {
    group: IpAddr,
    wide: IpAddr,
    client: Option<String>,
    agent: String,
    session: Option<Held>,
}

struct Held {
    /// The session token as the database stores it.
    stored: String,
    /// When the account was made.
    created: u64,
    sso: bool,
}

fn text(headers: &HeaderMap, name: impl axum::http::header::AsHeaderName) -> Option<&str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The trust token a request carries.
pub fn token(headers: &HeaderMap) -> Option<&str> {
    text(headers, TOKEN_HEADER)
}

impl Asker {
    /// The caller of the request being handled. Its address is the one the API router set.
    pub fn of(headers: &HeaderMap, caller: Option<&ResolvedCaller>) -> Asker {
        let group = budget::client().unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        Asker {
            group,
            wide: budget::wide(group),
            client: text(headers, CLIENT_HEADER)
                .filter(|id| rchat_pow::client_id_ok(id))
                .map(str::to_string),
            agent: text(headers, USER_AGENT).unwrap_or_default().to_string(),
            session: caller.map(|caller| Held {
                stored: caller.stored().to_string(),
                created: u64::try_from(caller.user.created_at).unwrap_or(0),
                sso: caller.sso,
            }),
        }
    }

    /// The caller of a socket, whose upgrade request is gone by the time it signs in: the
    /// address group the upgrade came from and the headers it sent.
    pub fn of_socket(group: IpAddr, headers: &HeaderMap, caller: Option<&ResolvedCaller>) -> Asker {
        Asker {
            group,
            wide: budget::wide(group),
            ..Asker::of(headers, caller)
        }
    }

    pub fn signed_in(&self) -> bool {
        self.session.is_some()
    }

    pub fn group(&self) -> IpAddr {
        self.group
    }

    /// The caller as the service takes it. A user agent too long to bind is refused.
    pub fn request(&self) -> Result<Request<'_>, ApiError> {
        let session = match &self.session {
            Some(held) => Some(
                Session::resolved(&held.stored, held.created, held.sso)
                    .ok_or_else(|| ApiError::internal("a session without a stored key"))?,
            ),
            None => None,
        };
        Request::new(
            self.group,
            self.wide,
            self.client.as_deref(),
            &self.agent,
            session,
        )
        .map_err(|_| ApiError::invalid("Invalid user agent", "user_agent"))
    }

    /// The keys of the caps counted across copies: the requester's and its wider network's.
    pub fn shares(&self) -> (String, String) {
        let requester = rchat_pow::requester(
            self.session.as_ref().map(|held| held.stored.as_str()),
            &self.group.to_string(),
            self.client.as_deref(),
            &self.agent,
        );
        (
            hex::encode(&Sha256::digest(requester.as_bytes())[..16]),
            self.wide.to_string(),
        )
    }
}
