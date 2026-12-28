//! What a socket pays in trust tokens: 5 units when it signs in, then 1 every 5 minutes it stays
//! open, and 1 per server for a guest's subscription. A socket whose token ran out is told so
//! and has 10 minutes to send a new one before it is asked to reconnect.

use std::net::IpAddr;

use axum::http::{HeaderMap, HeaderValue, header};
use rchat_pow::service::{Advice, Error, Socket};

use crate::api::trust::asker::{Asker, CLIENT_HEADER};
use crate::api::trust::settings::PowSettings;
use crate::api::{ResolvedCaller, resolve_caller};
use crate::state::AppState;

/// The socket closes with this code when it has no accepted token: the code a client from
/// before trust tokens already backs off on.
pub(super) const CLOSE_TRUST: (u16, &str) =
    (4029, "This instance needs a newer version of the app");

/// What the upgrade request said that the socket needs once it signs in.
pub(super) struct Upgrade {
    pub group: IpAddr,
    pub headers: HeaderMap,
    /// Its network or this computer needs no token.
    pub exempt: bool,
}

impl Upgrade {
    /// Takes the client id of the first frame when the upgrade carried none: a browser can't
    /// send headers with one.
    pub(super) fn known_as(&mut self, client: Option<&str>) {
        if let Some(id) = client.and_then(|id| HeaderValue::from_str(id).ok()) {
            self.headers.entry(CLIENT_HEADER).or_insert(id);
        }
    }
}

/// Settles the rent of a socket that writes its own frames (a widget's): false when it must
/// close, after telling it to reconnect.
pub(super) async fn settle(
    paying: &mut Paying,
    state: &AppState,
    socket: &mut axum::extract::ws::WebSocket,
) -> bool {
    use axum::extract::ws::Message as Frame;
    match paying.tick(state).await {
        Next::Nothing => true,
        Next::Low => {
            let low = Frame::Text(r#"{"type":"trust_low"}"#.into());
            super::drain::send(socket, low).await
        }
        Next::Reconnect { after_ms } => {
            let notice = serde_json::json!({"type": "reconnect", "after_ms": after_ms});
            let _ = super::drain::send(socket, Frame::Text(notice.to_string().into())).await;
            let _ = super::drain::send(socket, super::protocol::close_frame(CLOSE_TRUST)).await;
            false
        }
    }
}

/// Tells a socket it has no accepted token and closes it with 4029.
pub(super) async fn refuse(socket: &mut axum::extract::ws::WebSocket) {
    use axum::extract::ws::Message as Frame;
    let refused = super::event::WsEvent::Error {
        message: CLOSE_TRUST.1.to_string(),
        reason: crate::api::ApiError::trust_required("general", None)
            .reason()
            .cloned()
            .map(Box::new),
        request: None,
    };
    if let Ok(text) = serde_json::to_string(&refused) {
        let _ = super::drain::send(socket, Frame::Text(text.into())).await;
    }
    let _ = socket.send(super::protocol::close_frame(CLOSE_TRUST)).await;
}

/// What a socket does next about its token.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    Nothing,
    /// Send `{"type": "trust_low"}`.
    Low,
    /// Send `{"type": "reconnect", "after_ms"}`, then close with 4029.
    Reconnect {
        after_ms: u32,
    },
}

/// A socket's account in trust tokens. `None` inside: nothing is asked of it.
pub(super) struct Paying {
    asker: Asker,
    socket: Option<Socket>,
    /// The `viewing` pace of every socket, paying or not: when it was last read, in
    /// milliseconds, and its credit in thousandths of a frame.
    pace: (u64, u64),
}

/// A `viewing` frame costs this much credit; two a second come back, up to ten frames.
const VIEW: u64 = 1000;
const VIEWS_HELD: u64 = 10 * VIEW;

/// The caller a session token names, as the REST gate resolves it.
async fn caller(state: &AppState, token: Option<&str>) -> Option<ResolvedCaller> {
    let token = token?;
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_str(&format!("Bearer {token}")).ok()?,
    );
    resolve_caller(state, &headers).await.ok().flatten()
}

impl Paying {
    /// Pays for the socket's sign-in with `wire`, the token of its first frame. `Err` when the
    /// socket needs a token and didn't send one that pays.
    pub(super) async fn open(
        state: &AppState,
        upgrade: &Upgrade,
        session: Option<&str>,
        wire: Option<&str>,
    ) -> Result<Paying, ()> {
        let settings = PowSettings::cached(&state.db, &state.limits).await;
        let caller = caller(state, session).await;
        let asker = Asker::of_socket(upgrade.group, &upgrade.headers, caller.as_ref());
        let free = !settings.core.enabled
            || upgrade.exempt
            || crate::api::trust::gate::exempt_account(
                &settings,
                caller.as_ref(),
                state.clock.unix(),
            );
        if free {
            return Ok(Paying {
                asker,
                socket: None,
                pace: (0, VIEWS_HELD),
            });
        }
        let Ok(request) = asker.request() else {
            return Err(());
        };
        let sealed: Vec<&str> = wire.into_iter().collect();
        let opened = state
            .trust
            .run(state, &sealed, |trust, now| {
                trust.connect(&request, wire, now)
            })
            .await
            .map_err(|_| ())?;
        let socket = opened.map_err(|_: Error| ())?;
        drop(request);
        Ok(Paying {
            asker,
            socket: Some(socket),
            pace: (0, VIEWS_HELD),
        })
    }

    /// The rent due by now, and what the socket must do about its token.
    pub(super) async fn tick(&mut self, state: &AppState) -> Next {
        let Some(socket) = self.socket.as_mut() else {
            return Next::Nothing;
        };
        let Ok(request) = self.asker.request() else {
            return Next::Nothing;
        };
        let advice = state
            .trust
            .run(state, &[], |trust, now| socket.tick(trust, &request, now))
            .await
            .unwrap_or(Advice::None);
        match advice {
            Advice::None => Next::Nothing,
            Advice::TrustLow => Next::Low,
            Advice::Reconnect { after_ms, close: _ } => Next::Reconnect { after_ms },
        }
    }

    /// Moves the socket to the token `wire`. A token that doesn't pay is ignored.
    pub(super) async fn renew(&mut self, state: &AppState, wire: &str) -> bool {
        let Some(socket) = self.socket.as_mut() else {
            return false;
        };
        let Ok(request) = self.asker.request() else {
            return false;
        };
        state
            .trust
            .run(state, &[wire], |trust, now| {
                socket.renew(trust, &request, wire, now)
            })
            .await
            .unwrap_or(false)
    }

    /// Pays for a guest's subscription to `servers` servers. False when it can't.
    pub(super) async fn subscribe(&mut self, state: &AppState, servers: usize) -> bool {
        let Some(socket) = self.socket.as_mut() else {
            return true;
        };
        let Ok(request) = self.asker.request() else {
            return false;
        };
        state
            .trust
            .run(state, &[], |trust, now| {
                socket.subscribe(trust, &request, servers, now)
            })
            .await
            .unwrap_or(false)
    }

    /// Whether a `viewing` frame is within the pace: two a second, ten at once. Frames past it
    /// are dropped.
    pub(super) fn viewing(&mut self, state: &AppState) -> bool {
        let now = u64::try_from(state.clock.unix_ms()).unwrap_or(0);
        let (at, credit) = &mut self.pace;
        if *at == 0 {
            *at = now;
        }
        let back = now.saturating_sub(*at).saturating_mul(2);
        *at = (*at).max(now);
        *credit = credit.saturating_add(back).min(VIEWS_HELD);
        if *credit < VIEW {
            return false;
        }
        *credit -= VIEW;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{Paying, VIEWS_HELD};
    use crate::api::trust::asker::Asker;

    #[tokio::test]
    async fn viewing_frames_are_paced_two_a_second_with_ten_at_once() {
        let (state, path) = crate::api::test_util::temp_state("ws_viewing_pace").await;
        let state = state.with_clock(crate::clock::Clock::fixed(1_800_000_000));
        let mut paying = Paying {
            asker: Asker::of_socket([192, 0, 2, 1].into(), &Default::default(), None),
            socket: None,
            pace: (0, VIEWS_HELD),
        };
        let allowed = (0..15).filter(|_| paying.viewing(&state)).count();
        assert_eq!(allowed, 10, "a burst of ten");
        assert!(!paying.viewing(&state));
        state.clock.advance(1);
        assert!(paying.viewing(&state) && paying.viewing(&state));
        assert!(!paying.viewing(&state), "two a second");
        state.clock.advance(3600);
        assert_eq!((0..15).filter(|_| paying.viewing(&state)).count(), 10);
        crate::api::test_util::done(state, path).await;
    }
}
