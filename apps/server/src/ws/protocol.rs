use std::collections::{BTreeMap, HashMap};

use axum::extract::ws::{CloseFrame, Message as Frame, Utf8Bytes, WebSocket};
use serde::Deserialize;
use tokio::time::Instant;
use tracing::{debug, warn};

use super::access::AUTH_FAILED;
use super::event::{RefusedRequest, WsEvent};
use super::p2p::RelaySet;
use crate::api::{ApiError, Reason};

/// What an `error` frame tells a client: the text and, when the error has one, its reason.
#[derive(Debug, PartialEq)]
pub(super) enum Refused {
    NoSharedVoice,
    // The join already broadcast its state. Its end follows that broadcast.
    AfterJoin(Box<Refused>),
    Error {
        message: String,
        reason: Option<Box<Reason>>,
    },
}

impl Refused {
    pub(super) fn into_parts(self) -> (String, Option<Reason>) {
        match self {
            Self::NoSharedVoice => Self::state("No shared voice session").into_parts(),
            Self::AfterJoin(refusal) => refusal.into_parts(),
            Self::Error { message, reason } => (message, reason.map(|r| *r)),
        }
    }

    pub(super) fn frame(self, request: Option<RefusedRequest>) -> WsEvent {
        let request = match self {
            Self::AfterJoin(_) => request.map(|_| RefusedRequest::Other),
            _ => request,
        };
        let (message, reason) = self.into_parts();
        WsEvent::Error {
            message,
            reason,
            request,
        }
    }
}

impl Refused {
    /// A value of the request is wrong: `field` names it.
    pub(super) fn invalid(message: impl Into<String>, field: &str) -> Refused {
        ApiError::invalid(message, field).into()
    }

    /// What the request acts on is not in the state it needs.
    pub(super) fn state(message: impl Into<String>) -> Refused {
        ApiError::conflict(axum::http::StatusCode::CONFLICT, message).into()
    }

    /// The caller lacks the permission or membership `control`.
    pub(super) fn perm(message: impl Into<String>, control: &str) -> Refused {
        ApiError::perm(message, control).into()
    }

    /// Too many requests of this kind.
    pub(super) fn rate(message: impl Into<String>) -> Refused {
        ApiError::rate(message, None).into()
    }

    /// The channel or conversation is not one the caller can open.
    pub(super) fn missing(what: crate::api::access::Missing) -> Refused {
        crate::api::access::missing(what).into()
    }

    /// Voice and calls need an account.
    pub(super) fn account(message: impl Into<String>) -> Refused {
        ApiError::sign_in(message).into()
    }

    /// The connection is not ready yet.
    pub(super) fn unavailable(message: impl Into<String>) -> Refused {
        ApiError::unavailable(message, None).into()
    }

    /// The server keeps guests out of voice.
    pub(super) fn guests_off(message: impl Into<String>) -> Refused {
        ApiError::off_server(
            axum::http::StatusCode::FORBIDDEN,
            message,
            rchat_settings::features::GUEST_VOICE.key,
        )
        .into()
    }
}

impl From<ApiError> for Refused {
    fn from(e: ApiError) -> Refused {
        Self::Error {
            message: e.error().to_string(),
            reason: e.reason().cloned().map(Box::new),
        }
    }
}

impl From<crate::hub::VoiceJoinError> for Refused {
    fn from(error: crate::hub::VoiceJoinError) -> Self {
        match error {
            crate::hub::VoiceJoinError::Full => ApiError::capacity(
                axum::http::StatusCode::CONFLICT,
                error.message(),
                crate::api::error::Cap::VoiceChannel,
                None,
            )
            .into(),
            crate::hub::VoiceJoinError::Blocked(left) => ApiError::rate(
                error.message(),
                Some(u64::try_from((left.max(1) + 999) / 1000).unwrap_or(1)),
            )
            .into(),
            crate::hub::VoiceJoinError::Unavailable => Self::unavailable(error.message()),
        }
    }
}

impl From<sqlx::Error> for Refused {
    fn from(e: sqlx::Error) -> Refused {
        ApiError::from(e).into()
    }
}

#[derive(Deserialize, utoipa::ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum ClientMsg {
    Auth {
        #[serde(default)]
        token: Option<String>,
        /// What the app supports: `e2ee1` for end-to-end encryption.
        #[serde(default)]
        caps: Vec<String>,
        /// A general trust token, while the instance asks for them.
        #[serde(default)]
        trust: Option<String>,
    },
    /// A new general trust token for the socket, after `trust_low` or before the old one ends.
    Trust {
        trust: String,
    },
    Viewing {
        server: Option<String>,
    },
    Subscribe {
        servers: Vec<String>,
        #[serde(default)]
        grants: HashMap<String, String>,
    },
    VoiceJoin {
        channel_id: i64,
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        deafened: bool,
    },
    VoiceLeave,
    VoiceAudio {
        #[serde(default)]
        muted: bool,
        #[serde(default)]
        deafened: bool,
        #[serde(default)]
        camera: bool,
        #[serde(default)]
        screen: bool,
    },
    CallStart {
        attempt_id: Option<u64>,
        dm_id: i64,
        #[serde(default)]
        p2p: bool,
        #[serde(default)]
        video: bool,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    P2pHosting {
        peer_id: String,
        ids: Vec<String>,
        #[serde(default)]
        relays: BTreeMap<String, Vec<String>>,
        #[serde(default)]
        relay_sets: Vec<RelaySet>,
    },
    P2pWho {
        hosters: Vec<String>,
    },
    P2pPeer {
        message_id: i64,
        peer_id: String,
    },
    CallAccept {
        attempt_id: Option<u64>,
        dm_id: i64,
        #[serde(default)]
        peer_id: Option<String>,
        #[serde(default)]
        relays: Vec<String>,
    },
    CallDecline {
        dm_id: i64,
    },
    CallLeave {
        dm_id: i64,
    },
    RtcSignal {
        to: String,
        channel_id: Option<i64>,
        dm_id: Option<i64>,
        #[schema(value_type = Object)]
        payload: serde_json::Value,
    },
    Typing {
        scope: String,
    },
    TypingStop {
        scope: String,
    },
    RoomFollow {
        publications: Vec<String>,
    },
    RoomVoiceJoin {
        publication: String,
        channel: String,
    },
    RoomVoiceLeave,
    RoomRtc {
        to: String,
        #[schema(value_type = Object)]
        payload: serde_json::Value,
    },
    E2eeVerify {
        to: String,
        #[serde(default)]
        device: Option<String>,
        txn: String,
        #[schema(value_type = Object)]
        payload: serde_json::Value,
    },
    E2eeCall {
        scope: String,
        #[schema(value_type = Object)]
        payload: serde_json::Value,
    },
}

impl ClientMsg {
    pub(super) fn refusal_target(&self) -> RefusedRequest {
        match self {
            Self::CallStart {
                attempt_id: Some(id),
                ..
            }
            | Self::CallAccept {
                attempt_id: Some(id),
                ..
            } => RefusedRequest::Call { attempt_id: *id },
            Self::VoiceJoin {
                channel_id,
                muted: _,
                deafened: _,
            } => RefusedRequest::VoiceJoin {
                channel_id: *channel_id,
            },
            _ => RefusedRequest::Other,
        }
    }
}

/// Close codes of realtime connections closed for a limit: the user opened more than
/// `CONNS_PER_USER` at once (this, the oldest, was closed; reconnect only when used again), or
/// opened too many in a short time (retry later, like a 429).
pub const CLOSE_TOO_MANY: (u16, &str) = (4008, "Too many open connections for this account");
pub const CLOSE_TOO_OFTEN: (u16, &str) = (4029, "Too many connection attempts, try again later");
/// Close codes of realtime connections from an address with too many open (as guests), and
/// of connections that sent no `auth` frame in time.
pub const CLOSE_TOO_MANY_ADDR: (u16, &str) = (
    4029,
    "Too many open connections from this address, try again later",
);
/// Close code of guest connections past the guest connections of the whole instance.
pub const CLOSE_TOO_MANY_GUESTS: (u16, &str) = (
    4029,
    "Too many guest connections right now, try again later",
);
pub const CLOSE_NO_AUTH: (u16, &str) = (4001, "No auth frame in time");
/// Close code of a realtime connection whose session must change its temporary password
/// first.
pub const CLOSE_PASSWORD_CHANGE: (u16, &str) = (4403, "password_change");

pub(super) fn setup_close(why: rchat_identity::protections::Reason) -> (u16, &'static str) {
    match why {
        rchat_identity::protections::Reason::PasswordChange => CLOSE_PASSWORD_CHANGE,
        rchat_identity::protections::Reason::Setup => (4403, "setup"),
    }
}

pub(super) fn close_frame((code, reason): (u16, &str)) -> Frame {
    Frame::Close(Some(CloseFrame {
        code,
        reason: Utf8Bytes::from(reason),
    }))
}

pub(super) fn refuse(e: sqlx::Error) {
    match AUTH_FAILED.admit(Instant::now()) {
        true => warn!(
            "refused a realtime connection because its account could not be loaded; the client retries: {e}"
        ),
        false => debug!("refused a realtime connection whose account could not be loaded: {e}"),
    }
}

/// The connection's announced app support.
#[derive(Clone, Copy, Default)]
pub(super) struct Caps {
    pub(super) e2ee: bool,
}

impl Caps {
    fn of(names: &[String]) -> Caps {
        Caps {
            e2ee: names.iter().any(|c| c == E2EE_CAP),
        }
    }
}

/// The cap of apps that take part in end-to-end encryption.
pub const E2EE_CAP: &str = "e2ee1";

/// The first frame's session token, what the app supports and its trust token.
pub(super) struct First {
    pub token: Option<String>,
    pub caps: Caps,
    pub trust: Option<String>,
}

pub(super) async fn first_frame(socket: &mut WebSocket) -> Option<First> {
    loop {
        match socket.recv().await {
            Some(Ok(Frame::Text(text))) => {
                return Some(match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(ClientMsg::Auth { token, caps, trust }) => First {
                        token,
                        caps: Caps::of(&caps),
                        trust,
                    },
                    Ok(_) | Err(_) => First {
                        token: None,
                        caps: Caps::default(),
                        trust: None,
                    },
                });
            }
            Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}
