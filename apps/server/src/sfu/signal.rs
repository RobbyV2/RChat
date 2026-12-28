pub(crate) mod placement;

use crate::api::SettingsExt as _;
use std::borrow::Cow;
use std::time::Duration;

use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message as Frame, WebSocket, WebSocketUpgrade};
use axum::response::{IntoResponse, Response};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::StreamExt;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use tokio::time::Instant;
use utoipa::ToSchema;

use super::video::Role;
use super::{Layers, Refusal, Sid, Signal};
use crate::api::access::perms::held;
use crate::api::access::switches::{On, Switches};
use crate::api::access::{Proof, acting_refusal, not_found, resolve_channel, resolve_dm};
use crate::api::error::Reason;
use crate::api::{ApiError, Settings, user_for_token};
use crate::db::{ChannelKind, User};
use crate::infrastructure::domains::{SocketDomain, caps};
use crate::limits::bucket::{Policy, Single};
use crate::state::AppState;
use placement::{Control, Peer};
use rchat_access_policy::Switch;
use rchat_settings::features::{Calls, P2pFeature, ScreenShare, Sfu as SfuFeature, Video};

mod protobuf;
pub(crate) mod relay;
mod stage;

/// What a call through the media server belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum SfuTarget {
    /// A voice channel of this instance.
    Voice { channel_id: i64 },
    /// The call of a DM.
    Dm { dm_id: i64 },
    /// A P2P call: `rid` is 32 random bytes, base64url without padding, that the call's
    /// participants share among themselves.
    P2p {
        #[serde(serialize_with = "rid_out", deserialize_with = "rid_in")]
        #[schema(value_type = String)]
        rid: [u8; 32],
    },
}

fn rid_out<S: Serializer>(rid: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&URL_SAFE_NO_PAD.encode(rid))
}

fn rid_in<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
    let raw = String::deserialize(d)?;
    URL_SAFE_NO_PAD
        .decode(raw.as_bytes())
        .ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| serde::de::Error::custom("rid is 32 bytes in base64url"))
}

/// The video the rules of a call let a participant publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sends {
    camera: bool,
    screen: bool,
}

impl Sends {
    /// What the switches `at` leave on, for someone who holds the right to video there.
    fn at(switches: &Switches, video: bool) -> Sends {
        Sends {
            camera: video && switches.on::<Video>().is_ok(),
            screen: video && switches.on::<ScreenShare>().is_ok(),
        }
    }
}

/// A participant the access rules let into a call, and the video they let it publish. Only
/// `admit` makes one, and the media server takes nobody, and forwards no video, without it.
#[derive(Debug)]
pub(crate) struct Admitted {
    user: String,
    floor: Option<stage::Floor>,
    relay: Option<relay::Grant>,
    target: SfuTarget,
    shown: bool,
    sends: Sends,
}

impl Admitted {
    pub(crate) fn user(&self) -> &str {
        &self.user
    }

    pub(crate) fn target(&self) -> &SfuTarget {
        &self.target
    }

    /// The name the others in the call see: none in P2P calls, whose people the instance
    /// doesn't name.
    pub(crate) fn shown(&self) -> Option<&str> {
        self.shown.then_some(self.user.as_str())
    }

    /// Whether the call's rules let it publish video of `role`.
    pub(super) fn sends(&self, role: Role) -> bool {
        match role {
            Role::Camera => self.sends.camera,
            Role::Screen => self.sends.screen,
        }
    }

    #[cfg(test)]
    pub(crate) fn fixture(user: &str, target: SfuTarget) -> Admitted {
        Admitted {
            user: user.to_string(),
            floor: None,
            relay: None,
            shown: !matches!(target, SfuTarget::P2p { .. }),
            target,
            sends: Sends {
                camera: true,
                screen: true,
            },
        }
    }

    /// The same participant, allowed to publish this video only.
    #[cfg(test)]
    pub(crate) fn sending(mut self, camera: bool, screen: bool) -> Admitted {
        self.sends = Sends { camera, screen };
        self
    }
}

/// Lets `user` into a call of `target`, or refuses with a uniform 404: guests, a switched-off
/// media server or call kind, a channel or DM the gate hides, and someone not in the call. In a
/// voice channel, camera and screen need what their signals need there: the Video permission,
/// no timeout, and the channel's Video and Screen share switches. Elsewhere the site's switches
/// decide.
pub(crate) async fn admit(
    state: &AppState,
    user: Option<&User>,
    target: SfuTarget,
) -> Result<Admitted, ApiError> {
    let user = user.ok_or_else(not_found)?;
    let settings = Settings::cached(&state.read()).await;
    On::<SfuFeature>::at_site(&settings).ok_or_else(not_found)?;
    let flag = match &target {
        SfuTarget::Voice { .. } | SfuTarget::Dm { .. } => {
            On::<Calls>::at_site(&settings).ok_or_else(not_found)?;
            Switch::Calls
        }
        SfuTarget::P2p { .. } => {
            On::<P2pFeature>::at_site(&settings).ok_or_else(not_found)?;
            Switch::P2p
        }
    };
    // A federated seat has no local account. Its signed grant and voice
    // ownership are checked by relay::authorize. For local sessions repeat
    // the account and address checks on the writer at join and every renewal.
    if user.uid != 0
        && (!caps::select_media_session(state, user)
            || !crate::api::access_profiles::enabled(&state.db, &user.username, flag, true)
                .await
                .map_err(|_| not_found())?)
    {
        return Err(not_found());
    }
    let (shown, sends) = match &target {
        SfuTarget::Voice { channel_id } => {
            let channel = resolve_channel(&state.read(), *channel_id, Some(user), &Proof::none())
                .await
                .map_err(|_| not_found())?;
            let server = channel.server().name();
            let here = channel.kind() == ChannelKind::Voice
                && crate::ws::calls::in_voice(state, server, *channel_id, &user.username);
            if !here {
                return Err(not_found());
            }
            let acts = acting_refusal(&state.db, server, &user.username)
                .await
                .map_err(|_| not_found())?
                .is_none();
            let rights = channel
                .member_rights(&state.db)
                .await
                .map_err(|_| not_found())?;
            let video = acts && rights.holds(held::VIDEO);
            (true, Sends::at(&channel.switches(&settings), video))
        }
        SfuTarget::Dm { dm_id } => {
            resolve_dm(&state.read(), *dm_id, user)
                .await
                .map_err(|_| not_found())?;
            if !crate::ws::calls::in_call(state, *dm_id, &user.username) {
                return Err(not_found());
            }
            (true, Sends::at(&Switches::site(&settings), true))
        }
        SfuTarget::P2p { rid: _ } => (false, Sends::at(&Switches::site(&settings), true)),
    };
    Ok(Admitted {
        user: user.username.clone(),
        floor: stage::Floor::for_target(&state.hub, &target),
        relay: None,
        target,
        shown,
        sends,
    })
}

/// The admission of `joined` as its session and the access rules say now; none once they no
/// longer let it in.
async fn still(state: &AppState, token: &str, joined: &Joined) -> Option<Admitted> {
    match user_for_token(state, token).await {
        Ok(Some(user)) if user.uid == joined.uid && user.username == joined.user => {
            admit(state, Some(&user), joined.target.clone()).await.ok()
        }
        Ok(_) | Err(_) => None,
    }
}

// An invalid target follows the same denial path as a hidden channel.
fn legacy_target<'de, D: Deserializer<'de>>(d: D) -> Result<Option<SfuTarget>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

impl<'de> Deserialize<'de> for Layers {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            last: Option<serde_json::Value>,
            rest: Option<serde_json::Value>,
            want: Option<serde_json::Value>,
        }
        let fields = Fields::deserialize(d)?;
        Ok(Self::parse(
            fields.last.as_ref(),
            fields.rest.as_ref(),
            fields.want.as_ref(),
        ))
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(PartialEq))]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientFrame {
    Auth {
        #[serde(default)]
        token: Option<String>,
    },
    Join {
        #[serde(deserialize_with = "legacy_target")]
        target: Option<SfuTarget>,
        sdp: String,
        #[serde(default)]
        subscriptions: bool,
    },
    Answer {
        sdp: String,
    },
    Offer {
        sdp: String,
        #[serde(default)]
        bindings: Vec<super::subscriptions::Binding>,
    },
    Leave,
    Layers(Layers),
    #[serde(other)]
    Other,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum ServerFrame<'a> {
    Subscriptions {
        tracks: Cow<'a, [super::subscriptions::Subscription]>,
    },
    Joined {
        sid: Sid,
        sdp: &'a str,
        subscriptions: bool,
    },
    Offer {
        sdp: &'a str,
    },
    Answer {
        sdp: &'a str,
    },
    Peer {
        sid: Sid,
        user: Option<&'a str>,
        subscriptions: bool,
    },
    Gone {
        sid: Sid,
    },
    Error {
        message: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<Box<Reason>>,
    },
    Left,
}

impl<'a> ServerFrame<'a> {
    fn error(e: &'a ApiError) -> ServerFrame<'a> {
        ServerFrame::Error {
            message: e.error(),
            reason: e.reason().cloned().map(Box::new),
        }
    }

    fn of(signal: &'a Signal, refused: &'a mut Option<ApiError>) -> ServerFrame<'a> {
        match signal {
            Signal::Subscriptions(tracks) => ServerFrame::Subscriptions {
                tracks: Cow::Borrowed(tracks),
            },
            Signal::Offer(sdp) => ServerFrame::Offer { sdp },
            Signal::Answer(sdp) => ServerFrame::Answer { sdp },
            Signal::Peer {
                sid,
                user,
                subscriptions,
            } => ServerFrame::Peer {
                subscriptions: *subscriptions,
                sid: *sid,
                user: user.as_deref(),
            },
            Signal::Gone { sid } => ServerFrame::Gone { sid: *sid },
            Signal::Error(r) => ServerFrame::error(refused.insert(r.error())),
            Signal::Left => ServerFrame::Left,
        }
    }
}

/// A frame is at most this long, and this much longer for each participant a call may hold: a
/// browser's SDP answer takes about 1 KiB for each of the three tracks of each other
/// participant.
const FRAME_BASE: usize = 64 * 1024;
const FRAME_PER_PARTICIPANT: usize = 3 * 1024;
const FRAME_CEILING: usize = 4 * 1024 * 1024;

/// The longest frame a signaling socket takes while calls hold up to `max_participants`.
pub(super) fn frame_max(max_participants: usize) -> usize {
    FRAME_BASE
        .saturating_add(max_participants.saturating_mul(FRAME_PER_PARTICIPANT))
        .min(FRAME_CEILING)
}

const AUTH_WAIT: Duration = Duration::from_secs(10);
/// How often a participant's account and access are read again.
const RECHECK_EVERY: Duration = Duration::from_secs(5);
const SEND_WAIT: Duration = Duration::from_secs(10);
const FRAME_BURST: f64 = 20.0;
const FRAMES_PER_SEC: f64 = 10.0;

/// Signaling for calls through the media server.
///
/// Off (404) unless a local media worker or sealed signaling to the site's
/// SFU workers is available. With the `rchat.sfu.v1` subprotocol, each binary message carries
/// a Protobuf `ClientFrame` or `ServerFrame`. Without it, frames are JSON objects tagged by
/// `type`. The encoding stays fixed for the connection. The client sends `auth`
/// `{token}` first, then `join` `{target, sdp}` with its SDP offer (`target` is
/// `{"kind": "voice", "channel_id": n}`, `{"kind": "dm", "dm_id": n}` or
/// `{"kind": "p2p", "rid": "<base64url of 32 bytes>"}`), `answer` `{sdp}` to each server offer,
/// `offer` `{sdp}` to renegotiate, `layers` `{rest, want, last}` for the video it gets, and
/// `leave`. In `layers`, a `want` entry `{sid, q}` caps one sender's camera and
/// `{sid, q, screen: true}` its screen (`q` is `h`, `m`, `l` or `off`), video without an entry
/// gets `rest` (`h` when absent), and `last` limits cameras to those of that many most recent
/// speakers. A client can send `subscriptions: true` in `join` to negotiate its own receivers.
/// The server then sends `subscriptions` with a `tracks` list of `{sid, track, source}` for the
/// speakers and video it should receive. Sources are `audio`, `camera`, `screen` and
/// `screen_audio`. A screen's audio follows its video and does not compete with microphones.
/// The client offers a recvonly m-line per publication,
/// with `bindings: [{sid, track, mid}]` mapping the publication to its receive MID. Changed
/// selections stop retired receivers. Video starts off until the first layer request.
/// The server sends `joined` `{sid, sdp, subscriptions}` with its answer. When
/// `subscriptions` is true, a second outgoing audio m-line carries the screen's audio.
/// Otherwise the server sends `offer` `{sdp}` when tracks are added or removed. It also sends
/// `answer` `{sdp}`, `peer` `{sid, user, subscriptions}` for each other
/// participant (`user` is null in P2P calls; on server offers a track's stream id is the sender's
/// `sid`, followed by `-screen` for a screen), `gone` `{sid}`, `error` `{message}` and `left`.
/// A voice channel needs the account in it, a DM call needs the account in the answered call,
/// and P2P calls need an account; anything else is `Not found`. Video is forwarded only from
/// participants the call lets publish it. A frame is at most 64 KiB plus 3 KiB for each
/// participant `SFU_MAX_PARTICIPANTS` allows, and at most 4 MiB.
#[utoipa::path(get, path = "/api/v1/sfu/ws", tag = "Realtime", responses((status = 101, description = "WebSocket upgrade"), (status = 404, description = "The media server does not run here", body = crate::api::ApiErrorBody)), security(()))]
pub async fn sfu_socket(
    State(state): State<AppState>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let Some(capacity) = placement::capacity(&state) else {
        return not_found().into_response();
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(rejection) => return rejection.into_response(),
    };
    let longest = frame_max(capacity);
    let domain = SocketDomain::capture(&state);
    ws.protocols([protobuf::PROTOCOL])
        .max_message_size(longest)
        .max_frame_size(longest)
        .on_upgrade(move |socket| Box::pin(domain.run(session(state, socket))))
}

async fn send(socket: &mut WebSocket, frame: &ServerFrame<'_>) -> bool {
    let message = if socket.protocol().is_some() {
        Frame::Binary(frame.protobuf().into())
    } else {
        let Ok(text) = serde_json::to_string(frame) else {
            return false;
        };
        Frame::Text(text.into())
    };
    matches!(
        tokio::time::timeout(SEND_WAIT, socket.send(message)).await,
        Ok(Ok(()))
    )
}

fn decode(binary: bool, frame: Frame) -> Option<ClientFrame> {
    match frame {
        Frame::Binary(bytes) if binary => ClientFrame::protobuf(&bytes),
        Frame::Text(text) if !binary => serde_json::from_str(&text).ok(),
        _ => None,
    }
}

async fn first_token(socket: &mut WebSocket) -> Option<Option<String>> {
    loop {
        let message = socket.next().await?.ok()?;
        if matches!(message, Frame::Ping(_) | Frame::Pong(_)) {
            continue;
        }
        return match decode(socket.protocol().is_some(), message)? {
            ClientFrame::Auth { token } => Some(token),
            _ => None,
        };
    }
}

struct Joined {
    peer: Peer,
    uid: i64,
    user: String,
    target: SfuTarget,
}

async fn next_signal(joined: &mut Option<Joined>) -> Option<Signal> {
    match joined {
        Some(j) => j.peer.next().await,
        None => std::future::pending().await,
    }
}

async fn session(state: AppState, mut socket: WebSocket) {
    let Ok(Some(token)) = tokio::time::timeout(AUTH_WAIT, first_token(&mut socket)).await else {
        return;
    };
    let user = match &token {
        Some(t) => match user_for_token(&state, t).await {
            Ok(user) => user,
            Err(e) => {
                let _ = send(&mut socket, &ServerFrame::error(&e)).await;
                return;
            }
        },
        None => None,
    };
    let mut joined: Option<Joined> = None;
    let mut frames = Single::new(
        Policy::Tokens {
            burst: FRAME_BURST,
            per_sec: FRAMES_PER_SEC,
        },
        Instant::now(),
    );
    let mut recheck = tokio::time::interval_at(Instant::now() + RECHECK_EVERY, RECHECK_EVERY);
    loop {
        tokio::select! {
            frame = socket.next() => {
                let message = match frame {
                    Some(Ok(data @ (Frame::Text(_) | Frame::Binary(_)))) => data,
                    Some(Ok(Frame::Ping(_) | Frame::Pong(_))) => continue,
                    Some(Ok(Frame::Close(_)) | Err(_)) | None => break,
                };
                match frames.spend(1.0, Instant::now()) {
                    left if left >= 0.0 => {}
                    left if left < -FRAME_BURST => break,
                    _ => continue,
                }
                let Some(frame) = decode(socket.protocol().is_some(), message) else {
                    continue;
                };
                let go_on = Box::pin(client_frame(
                    &state, token.as_deref(), &mut socket, user.as_ref(), &mut joined, frame,
                ))
                .await;
                if !go_on {
                    break;
                }
            }
            signal = next_signal(&mut joined) => {
                if let Some(signal) = signal {
                    let mut refused = None;
                    if !send(&mut socket, &ServerFrame::of(&signal, &mut refused)).await {
                        break;
                    }
                } else {
                    if let Some(j) = joined.take() {
                        j.peer.leave(&state).await;
                    }
                    if !send(&mut socket, &ServerFrame::Left).await {
                        break;
                    }
                }
            }
            _ = recheck.tick(), if joined.is_some() => {
                let (Some(j), Some(token)) = (joined.as_mut(), &token) else { continue };
                let checked = Box::pin(still(&state, token, j)).await;
                if let Some(admitted) = checked && j.peer.renew(&state, admitted).await
                {
                    continue;
                }
                if let Some(j) = joined.take() {
                    j.peer.leave(&state).await;
                }
                if !send(&mut socket, &ServerFrame::Left).await {
                    break;
                }
            }
        }
    }
    if let Some(j) = joined {
        j.peer.leave(&state).await;
    }
}

async fn client_frame(
    state: &AppState,
    token: Option<&str>,
    socket: &mut WebSocket,
    user: Option<&User>,
    joined: &mut Option<Joined>,
    frame: ClientFrame,
) -> bool {
    match frame {
        ClientFrame::Join {
            target,
            sdp,
            subscriptions,
        } => {
            if let Some(j) = joined.take() {
                j.peer.leave(state).await;
            }
            // An authenticated signaling socket may have been idle for a
            // long time. Check the bearer again before assigning any work.
            let (Some(token), Some(original)) = (token, user) else {
                return send(socket, &ServerFrame::error(&not_found())).await;
            };
            let Ok(Some(user)) = user_for_token(state, token).await else {
                return send(socket, &ServerFrame::error(&not_found())).await;
            };
            let uid = user.uid;
            let admitted = match target {
                Some(target) if uid == original.uid => admit(state, Some(&user), target).await,
                _ => Err(not_found()),
            };
            let admitted = match admitted {
                Ok(a) => a,
                Err(_) => {
                    let e = Refusal::NotFound.error();
                    return send(socket, &ServerFrame::error(&e)).await;
                }
            };
            let (user, target) = (admitted.user.clone(), admitted.target.clone());
            match Peer::join(state, token, uid, admitted, sdp, subscriptions).await {
                Ok((peer, answer)) => {
                    let sid = peer.sid;
                    *joined = Some(Joined {
                        peer,
                        uid,
                        user,
                        target,
                    });
                    send(
                        socket,
                        &ServerFrame::Joined {
                            sid,
                            sdp: &answer,
                            subscriptions,
                        },
                    )
                    .await
                }
                Err(r) => send(socket, &ServerFrame::error(&r.error())).await,
            }
        }
        ClientFrame::Answer { sdp } => {
            if let Some(j) = joined {
                return j.peer.command(state, Control::Answer(sdp)).await;
            }
            true
        }
        ClientFrame::Offer { sdp, bindings } => {
            if let Some(j) = joined {
                return j.peer.command(state, Control::Offer(sdp, bindings)).await;
            }
            true
        }
        ClientFrame::Leave => {
            if let Some(j) = joined.take() {
                j.peer.leave(state).await;
                return send(socket, &ServerFrame::Left).await;
            }
            true
        }
        ClientFrame::Layers(layers) => {
            if let Some(j) = joined {
                return j.peer.command(state, Control::Layers(layers)).await;
            }
            true
        }
        ClientFrame::Auth { token: _ } | ClientFrame::Other => true,
    }
}
