use axum::extract::ws::{CloseFrame, Message as Frame, Utf8Bytes, WebSocket};
use rchat_fed::pb::realtime;
use tokio::time::Instant;
use tracing::{debug, warn};

use super::access::AUTH_FAILED;
use super::event::{RefusedRequest, WsEvent};
use crate::api::{ApiError, Reason};
pub(super) use rchat_wire::ClientMsg;

pub(super) fn protobuf(socket: &WebSocket) -> bool {
    socket.protocol().is_some_and(|p| p == realtime::PROTOCOL)
}

// Keep the existing auth, trust, rate and permission gates in one place
// for both encodings. A binary frame is never interpreted as UTF-8 text.
pub(super) fn command(frame: Frame, binary: bool) -> Option<Utf8Bytes> {
    match frame {
        Frame::Text(text) => Some(text),
        Frame::Binary(bytes) if binary => {
            realtime::decode_command(&bytes, super::FRAME_MAX).map(Into::into)
        }
        _ => None,
    }
}

pub(super) fn outgoing(frame: Frame, binary: bool) -> Frame {
    if binary
        && let Frame::Text(text) = &frame
        && let Some(bytes) = realtime::encode_event(text)
    {
        return Frame::Binary(bytes.into());
    }
    frame
}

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
    pub(super) fn into_parts(self) -> (String, Option<Box<Reason>>) {
        match self {
            Self::NoSharedVoice => Self::state("No shared voice session").into_parts(),
            Self::AfterJoin(refusal) => refusal.into_parts(),
            Self::Error { message, reason } => (message, reason),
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

pub use rchat_wire::close::{
    CLOSE_NO_AUTH, CLOSE_PASSWORD_CHANGE, CLOSE_TOO_MANY, CLOSE_TOO_MANY_ADDR,
    CLOSE_TOO_MANY_GUESTS, CLOSE_TOO_OFTEN,
};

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

pub use rchat_wire::E2EE_CAP;

/// The first frame's session token, what the app supports, its trust token and client id.
pub(super) struct First {
    pub token: Option<String>,
    pub tab: Option<String>,
    pub caps: Caps,
    pub trust: Option<String>,
    pub client: Option<String>,
}

pub(super) async fn first_frame(socket: &mut WebSocket) -> Option<First> {
    let binary = protobuf(socket);
    loop {
        match socket.recv().await {
            Some(Ok(frame @ (Frame::Text(_) | Frame::Binary(_)))) => {
                let Some(text) = command(frame, binary) else {
                    continue;
                };
                return Some(match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(ClientMsg::Auth {
                        token,
                        caps,
                        trust,
                        client,
                    }) => First {
                        token,
                        tab: crate::infrastructure::placement::sockets::tab(&text, &caps),
                        caps: Caps::of(&caps),
                        trust,
                        client,
                    },
                    Ok(_) | Err(_) => First {
                        token: None,
                        tab: None,
                        caps: Caps::default(),
                        trust: None,
                        client: None,
                    },
                });
            }
            Some(Ok(Frame::Close(_))) | Some(Err(_)) | None => return None,
            Some(Ok(_)) => {}
        }
    }
}
