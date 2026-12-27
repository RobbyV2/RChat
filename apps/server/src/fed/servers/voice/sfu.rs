//! One media participant per virtual connection. Only the signed, ordered
//! stream carries control messages. The browser never opens a holder socket.
use super::{
    ApiError, AppState, ClientMsg, ScreenShare, Settings, SettingsExt, Switches, Value, Video,
    not_found, outbound, room,
};
use crate::sfu::{
    Admitted, Sfu,
    signal::relay::{self, Frame, Participant},
};
use rchat_settings::features::Sfu as MediaServer;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{self, Instant},
};

const RENEW_WITHIN: Duration = Duration::from_secs(40);
// Leave room for the authenticated stream and WebSocket envelopes.
const MAX_CONTROL: usize = rchat_fed::limits::relay::FRAME - 2048;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(rename = "type")]
    kind: String,
    channel_id: i64,
    link: String,
    frame: Frame,
    #[serde(default)]
    camera: bool,
    #[serde(default)]
    screen: bool,
}

fn read(channel: i64, value: Value) -> Result<Request, ApiError> {
    let request: Request = serde_json::from_value(value).map_err(|_| not_found())?;
    if request.kind != "voice_sfu"
        || request.channel_id != channel
        || channel <= 0
        || request.link.len() != 16
        || !request.link.bytes().all(|b| b.is_ascii_hexdigit())
        || !request.frame.valid()
        || serde_json::to_vec(&request)
            .map_err(ApiError::internal)?
            .len()
            > MAX_CONTROL
    {
        return Err(not_found());
    }
    Ok(request)
}

/// The account-side worker already checked the exact active membership and
/// the socket's uid. Ignore client assertions about its media permissions.
pub(crate) async fn sfu_outbound(
    state: &AppState,
    username: &str,
    channel: i64,
    msg: &Value,
) -> Result<Value, ApiError> {
    let mut request = read(channel, msg.clone())?;
    if !matches!(request.frame, Frame::Leave) {
        outbound(
            state,
            username,
            &ClientMsg::VoiceJoin {
                channel_id: channel,
                muted: true,
                deafened: false,
            },
        )
        .await?;
    }
    let site = Switches::site(&Settings::cached(&state.db).await);
    if site.part::<MediaServer>().is_none() {
        request.frame = Frame::Leave;
    }
    request.camera = site.part::<Video>().is_some();
    request.screen = site.part::<ScreenShare>().is_some();
    serde_json::to_value(request).map_err(ApiError::internal)
}

/// This value lives on the holder's virtual socket. Dropping it shuts the
/// queue and invalidates the worker's admission even during an in-flight join.
#[derive(Default)]
pub(crate) struct HolderSfu {
    channel: i64,
    sender: Option<mpsc::Sender<Request>>,
    owner: Arc<()>,
}

struct Worker {
    state: AppState,
    user: String,
    conn: u64,
    server: String,
    channel: i64,
    owner: Weak<()>,
    post: Box<dyn Fn(Value) + Send + Sync>,
}

impl HolderSfu {
    pub(crate) fn start(
        state: &AppState,
        user: &str,
        conn: u64,
        server: &str,
        channel: i64,
        post: impl Fn(Value) + Send + Sync + 'static,
    ) -> Self {
        let Some(sfu) = state.sfu.clone() else {
            return Self::default();
        };
        let (sender, rx) = mpsc::channel(8);
        let handle = Self {
            channel,
            sender: Some(sender),
            owner: Arc::new(()),
        };
        let worker = Worker {
            state: state.clone(),
            user: user.to_owned(),
            conn,
            server: server.to_owned(),
            channel,
            owner: Arc::downgrade(&handle.owner),
            post: Box::new(post),
        };
        tokio::spawn(worker.run(sfu, rx));
        handle
    }

    pub(crate) fn send(&self, msg: Value) -> Result<(), ApiError> {
        let req = read(self.channel, msg)?;
        self.sender
            .as_ref()
            .ok_or_else(not_found)?
            .try_send(req)
            .map_err(|_| not_found())
    }
}

#[derive(Clone, Copy)]
struct Media {
    camera: bool,
    screen: bool,
}

struct Active {
    link: String,
    participant: Participant,
    media: Media,
    until: Instant,
}

impl Worker {
    fn current(&self) -> bool {
        self.owner.strong_count() != 0
            && self
                .state
                .hub
                .owns_voice(&self.user, self.channel, self.conn)
            && self
                .state
                .hub
                .in_room(&self.server, self.channel, &self.user)
    }

    async fn admit(&self, media: Media) -> Result<Admitted, ApiError> {
        if !self.current() || !self.state.hub.ready() {
            return Err(not_found());
        }
        let current = room(&self.state, &self.user, &self.server, self.channel).await?;
        let muted =
            crate::api::rooms::controls::admit(&self.state, self.channel, &self.user).await?;
        let site = Switches::site(&Settings::cached(&self.state.db).await);
        site.on::<MediaServer>()?;
        let actor = current.channel.server().viewer().ok_or_else(not_found)?;
        relay::authorize(
            &self.state,
            actor,
            self.channel,
            relay::Seat {
                conn: self.conn,
                owner: self.owner.clone(),
                speak: current.speak && !muted,
                camera: !muted
                    && media.camera
                    && current.video
                    && current.switches.part::<Video>().is_some(),
                screen: !muted
                    && media.screen
                    && current.video
                    && current.switches.part::<ScreenShare>().is_some(),
            },
        )
        .await
    }

    fn emit(&self, link: &str, frame: Value) -> bool {
        if !self.current() {
            return false;
        }
        let event = json!({"type":"voice_sfu","channel_id":self.channel,"server":self.server,
            "link":link,"frame":frame});
        if serde_json::to_vec(&event).is_ok_and(|bytes| bytes.len() <= MAX_CONTROL) {
            (self.post)(event);
            return true;
        }
        false
    }

    async fn stop(&self, sfu: &Sfu, active: &mut Option<Active>) {
        if let Some(old) = active.take() {
            old.participant.leave(&self.state, sfu).await;
            self.emit(&old.link, json!({"type":"left"}));
        }
    }

    async fn control(&self, sfu: &Sfu, active: &mut Option<Active>, req: Request) {
        let media = Media {
            camera: req.camera,
            screen: req.screen,
        };
        if let Frame::Join { sdp } = req.frame {
            self.stop(sfu, active).await;
            if let Ok(grant) = Box::pin(self.admit(media)).await
                && let Some((participant, answer)) =
                    Participant::join(&self.state, sfu, grant, sdp).await
            {
                if self.emit(&req.link, answer) {
                    *active = Some(Active {
                        link: req.link,
                        participant,
                        media,
                        until: Instant::now() + RENEW_WITHIN,
                    });
                    return;
                }
                participant.leave(&self.state, sfu).await;
            }
            self.emit(&req.link, json!({"type":"left"}));
            return;
        }
        // Delayed control or close from an earlier link cannot operate on
        // the new participant, even when the voice seat never changed.
        let Some(link) = active.as_mut().filter(|l| l.link == req.link) else {
            self.emit(&req.link, json!({"type":"left"}));
            return;
        };
        if matches!(req.frame, Frame::Leave) {
            self.stop(sfu, active).await;
            return;
        }
        let Ok(grant) = Box::pin(self.admit(media)).await else {
            self.stop(sfu, active).await;
            return;
        };
        link.media = media;
        link.until = Instant::now() + RENEW_WITHIN;
        link.participant.update(sfu, grant).await;
        link.participant.command(sfu, req.frame).await;
    }

    async fn run(self, sfu: Arc<Sfu>, mut rx: mpsc::Receiver<Request>) {
        if !self.current() || !Settings::cached(&self.state.db).await.sfu {
            return;
        }
        (self.post)(json!({"type":"voice_sfu","server":self.server,
            "channel_id":self.channel,"ready":true}));
        let mut active: Option<Active> = None;
        let mut pace = relay::pace();
        let mut check = time::interval(relay::RECHECK);
        check.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = check.tick(), if active.is_some() => {
                    let Some(link) = &active else { continue; };
                    if Instant::now() < link.until
                        && link.participant.renew(&self.state).await
                        && let Ok(grant) = Box::pin(self.admit(link.media)).await {
                        link.participant.update(&sfu, grant).await;
                    } else {
                        self.stop(&sfu, &mut active).await;
                    }
                }
                input = rx.recv() => {
                    let Some(req) = input else { break; };
                    if !self.current() { break; }
                    if pace.spend(1.0, Instant::now()) < 0.0 {
                        self.stop(&sfu, &mut active).await;
                        continue;
                    }
                    self.control(&sfu, &mut active, req).await;
                }
                frame = async {
                    match &mut active {
                        Some(link) => link.participant.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if let (Some(link), Some(frame)) = (&active, frame)
                        && self.emit(&link.link, frame) { continue; }
                    self.stop(&sfu, &mut active).await;
                }
            }
        }
        self.stop(&sfu, &mut active).await;
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{REMOTE, SERVER, fixture};
    use super::*;
    use crate::api::test_util::{done, site_sets, temp_state};

    fn message(channel: i64, frame: Value) -> Value {
        json!({"type":"voice_sfu","channel_id":channel,"link":"1234567890abcdef","frame":frame})
    }

    #[test]
    fn media_controls_never_choose_a_target_account_or_session() {
        let join = message(7, json!({"type":"join","sdp":"v=0"}));
        assert!(read(7, join.clone()).is_ok());
        assert!(read(8, join).is_err());
        for frame in [
            json!({"type":"auth","token":"secret"}),
            json!({"type":"join","target":{"kind":"voice","channel_id":8},"sdp":"v=0"}),
            json!({"type":"join","user":"bob","sdp":"v=0"}),
            json!({"type":"offer","sid":1,"sdp":"v=0","bindings":[]}),
            json!({"type":"layers","want":[{"sid":1,"q":"bogus"}]}),
            json!({"type":"answer","sdp":"z".repeat(MAX_CONTROL)}),
        ] {
            assert!(read(7, message(7, frame)).is_err());
        }
        assert!(
            read(
                7,
                message(7, json!({"type":"layers","want":[{"sid":5,"q":"m"}]}))
            )
            .is_ok()
        );
    }

    #[tokio::test]
    async fn only_the_live_verified_seat_can_join_or_renew_holder_media() {
        let (state, path) = temp_state("fed_voice_sfu_seat").await;
        let channel = fixture(&state).await;
        site_sets(&state, json!({"sfu":true})).await;
        let owner = Arc::new(());
        let worker = Worker {
            state: state.clone(),
            user: REMOTE.into(),
            server: SERVER.into(),
            channel,
            conn: state.hub.next_conn(),
            owner: Arc::downgrade(&owner),
            post: Box::new(|_| panic!("no stream expected")),
        };
        let media = Media {
            camera: true,
            screen: true,
        };
        assert!(worker.admit(media).await.is_err());
        let _ = state
            .hub
            .voice_join(REMOTE, worker.conn, SERVER, channel)
            .await;
        let grant = worker.admit(media).await.unwrap();
        assert_eq!(grant.user(), REMOTE);
        assert_eq!(
            grant.target(),
            &crate::sfu::SfuTarget::Voice {
                channel_id: channel
            }
        );
        sqlx::query("UPDATE server_fed SET members_in='none' WHERE server=$1")
            .bind(SERVER)
            .execute(&state.db)
            .await
            .unwrap();
        assert!(worker.admit(media).await.is_err());
        sqlx::query("UPDATE server_fed SET members_in='any' WHERE server=$1")
            .bind(SERVER)
            .execute(&state.db)
            .await
            .unwrap();
        let _ = state
            .hub
            .voice_join(REMOTE, state.hub.next_conn(), SERVER, channel)
            .await;
        assert!(worker.admit(media).await.is_err());
        drop(worker);
        done(state, path).await;
    }

    #[tokio::test]
    async fn account_switches_replace_claims_sent_by_the_browser() {
        let (state, path) = temp_state("fed_voice_sfu_permissions").await;
        crate::db::NewUser::plain("alice").add(&state.db).await;
        site_sets(
            &state,
            json!({"sfu":true,"video":false,"screen_share":false}),
        )
        .await;
        let mut join = message(12, json!({"type":"join","sdp":"v=0"}));
        join["camera"] = true.into();
        join["screen"] = true.into();
        let forwarded = sfu_outbound(&state, "alice", 12, &join).await.unwrap();
        assert_eq!(forwarded["frame"]["type"], "join");
        assert_eq!(forwarded["camera"], false);
        assert_eq!(forwarded["screen"], false);
        site_sets(&state, json!({"sfu":false})).await;
        let closed = sfu_outbound(&state, "alice", 12, &join).await.unwrap();
        assert_eq!(closed["frame"]["type"], "leave");
        done(state, path).await;
    }
}
