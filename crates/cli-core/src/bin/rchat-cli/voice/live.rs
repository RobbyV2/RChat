//! Only this foreground session may activate the mic. A gateway snapshot
//! describes existing calls, not permission to attach to another device.
use super::{
    Client, Exit, Options, Origin, Result, Target,
    audio::Audio,
    control::{Controls, Intent, Owner, Terminal},
    encryption_guard,
    media::{self, Mesh},
    name, requests,
};
use rchat_cli_core::account::config::Preferences;
use rchat_client::{
    Event, Events, Subscriptions,
    wire::{
        CallKind, CallPhase, ClientMsg, ReasonKind, VoiceStageAction, VoiceStageState, WsEvent,
    },
};
use std::{collections::HashSet, path::Path, time::Duration};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

impl Target {
    pub(super) fn ids(&self) -> (Option<i64>, Option<i64>) {
        match self {
            Target::Channel { id, .. } => (Some(*id), None),
            Target::Dm { id, .. } => (None, Some(*id)),
        }
    }

    fn channel(&self, key: &str, cid: i64) -> bool {
        matches!(self, Target::Channel {server, id, ..} if server == key && *id == cid)
    }

    fn dm(&self, did: i64) -> bool {
        matches!(self, Target::Dm {id, ..} if *id == did)
    }

    fn call_scope(&self, scope: &str) -> bool {
        // Match the server's numeric DM scope parser, including leading zeros.
        scope
            .strip_prefix("d:")
            .and_then(|s| s.parse().ok())
            .is_some_and(|id| self.dm(id))
    }

    fn label(&self) -> String {
        match self {
            Target::Channel {
                server,
                name: channel,
                ..
            } => format!("{}#{}", name(server), name(channel)),
            Target::Dm { peer, .. } => format!("DM with {}", name(peer)),
        }
    }

    fn leave(&self) -> ClientMsg {
        match self {
            Target::Channel { .. } => ClientMsg::VoiceLeave,
            Target::Dm { id, .. } => ClientMsg::CallLeave { dm_id: *id },
        }
    }
}

#[derive(Default)]
struct Restrictions {
    silenced: HashSet<(String, bool)>,
    stage: Option<VoiceStageState>,
}

impl Restrictions {
    fn blocked(&self, user: &str) -> bool {
        self.silenced.iter().any(|(name, _)| name == user)
            || self.stage.as_ref().is_some_and(|s| {
                s.live
                    && s.mode == "stage"
                    && (s.muted.iter().any(|m| m == user) || !s.speakers.iter().any(|m| m == user))
            })
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    #[default]
    Snapshot,
    Incoming,
    Requested,
    Answering,
    Ringing,
    Active,
    Ended,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Audience,
    Raised,
    Speaker,
}

struct Session<'a> {
    target: &'a Target,
    me: &'a str,
    controls: Controls,
    phase: Phase,
    restrictions: Restrictions,
    can_speak: bool,
}

impl Session<'_> {
    fn permissions_changed(&self, event: &WsEvent) -> bool {
        let Target::Channel {
            server: key, id, ..
        } = self.target
        else {
            return false;
        };
        match event {
            WsEvent::ChannelPermsChanged { server, channel_id } => {
                server == key && id == channel_id
            }
            WsEvent::ChannelsPermsChanged {
                server,
                channel_ids,
            } => server == key && channel_ids.contains(id),
            WsEvent::RolesChanged { server } => server == key,
            WsEvent::MemberRolesChanged {
                server, username, ..
            }
            | WsEvent::AdminChanged {
                server, username, ..
            } => server == key && username == self.me,
            _ => false,
        }
    }

    fn permissions(&mut self, can_speak: bool) {
        self.can_speak = can_speak;
        self.controls
            .block(!can_speak || self.restrictions.blocked(self.me));
    }

    fn stage(&self) -> Option<Stage> {
        let stage = self.restrictions.stage.as_ref()?;
        if self.phase != Phase::Active || !stage.live || stage.mode != "stage" {
            return None;
        }
        if stage.speakers.iter().any(|user| user == self.me) {
            Some(Stage::Speaker)
        } else if stage.hands.iter().any(|user| user == self.me) {
            Some(Stage::Raised)
        } else {
            Some(Stage::Audience)
        }
    }

    fn stage_hint(&self) -> &'static str {
        match self.stage() {
            Some(Stage::Speaker) => " On stage. S to step down.",
            Some(Stage::Raised) => " Hand raised. H to lower it.",
            Some(Stage::Audience) if self.controls.listen_only => " In the audience.",
            Some(Stage::Audience) => " In the audience. H to raise your hand.",
            None => "",
        }
    }

    fn stage_request(&mut self, intent: Intent) -> Option<ClientMsg> {
        let Target::Channel { id, .. } = self.target else {
            return None;
        };
        let action = match (intent, self.stage()?) {
            (Intent::Hand, Stage::Audience) if !self.controls.listen_only => {
                VoiceStageAction::RaiseHand
            }
            (Intent::Hand, Stage::Raised) => VoiceStageAction::LowerHand,
            (Intent::StepDown, Stage::Speaker) => {
                // Stop capture before sending. Returning to the stage will
                // still require an explicit unmute.
                self.controls.block(true);
                VoiceStageAction::MoveDown {
                    username: self.me.to_owned(),
                }
            }
            _ => return None,
        };
        Some(ClientMsg::VoiceStage {
            channel_id: *id,
            action,
        })
    }

    fn begin(&mut self, answer_only: bool) -> Result<ClientMsg> {
        let incoming = self.phase == Phase::Incoming;
        if answer_only && !incoming {
            eprintln!("No incoming call in this DM. No call was placed.\r");
            return Err(Exit::Missing);
        }
        if !matches!(self.phase, Phase::Snapshot | Phase::Incoming) {
            return Err(Exit::Refused);
        }
        self.phase = if incoming {
            Phase::Answering
        } else {
            Phase::Requested
        };
        Ok(match self.target {
            Target::Channel { id, .. } => ClientMsg::VoiceJoin {
                channel_id: *id,
                muted: !self.controls.mic(),
                deafened: self.controls.deafened,
            },
            Target::Dm { id, .. } if incoming => ClientMsg::CallAccept {
                attempt_id: Some(1),
                dm_id: *id,
                peer_id: None,
                relays: vec![],
            },
            Target::Dm { id, .. } => ClientMsg::CallStart {
                attempt_id: Some(1),
                dm_id: *id,
                p2p: false,
                video: false,
                peer_id: None,
                relays: vec![],
            },
        })
    }

    fn call(
        &mut self,
        kind: CallKind,
        phase: CallPhase,
        users: &[String],
        from: &str,
    ) -> Result<()> {
        let Target::Dm { peer, .. } = self.target else {
            return Err(Exit::Refused);
        };
        if users.len() != 2
            || !users.iter().any(|u| u == self.me)
            || !users.contains(peer)
            || (from != peer && from != self.me)
        {
            return Err(Exit::Refused);
        }
        if kind != CallKind::Rtc {
            eprintln!("This is a P2P call. Use --open to answer it in the app.\r");
            return Err(Exit::NeedsApp);
        }
        self.phase = match (self.phase, phase) {
            (Phase::Snapshot | Phase::Incoming, CallPhase::Ringing) if from == peer => {
                Phase::Incoming
            }
            (Phase::Snapshot, CallPhase::Ended) => Phase::Snapshot,
            (Phase::Snapshot | Phase::Incoming, CallPhase::Active | CallPhase::Ringing) => {
                eprintln!("A different client already owns this call.\r");
                return Err(Exit::Busy);
            }
            (_, CallPhase::Ended) => Phase::Ended,
            (Phase::Requested, CallPhase::Ringing) if from == self.me => {
                eprintln!("Ringing {}. Mic off until answered.\r", name(peer));
                Phase::Ringing
            }
            (Phase::Answering, CallPhase::Active) if from == peer => Phase::Active,
            (Phase::Requested | Phase::Ringing, CallPhase::Active) if from == self.me => {
                Phase::Active
            }
            (Phase::Active, CallPhase::Active) => Phase::Active,
            (_, CallPhase::Active) => return Err(Exit::Refused),
            (phase, _) => phase,
        };
        Ok(())
    }

    fn event(&mut self, event: WsEvent, mesh: &mut Mesh) -> Result<()> {
        match event {
            WsEvent::VoiceState {
                server,
                channel_id,
                users,
                ..
            } if self.target.channel(&server, channel_id) => {
                let present = users.iter().any(|n| n == self.me);
                if present && self.phase == Phase::Snapshot {
                    eprintln!("This account is already in the room on another client.\r");
                    return Err(Exit::Busy);
                }
                if !present && self.phase == Phase::Active {
                    self.phase = Phase::Ended;
                } else if present && matches!(self.phase, Phase::Requested | Phase::Active) {
                    self.phase = Phase::Active;
                    mesh.roster(&users)?;
                }
            }
            WsEvent::VoiceMuted {
                server,
                channel_id,
                username,
                muted,
                staff,
            } if self.target.channel(&server, channel_id) => {
                if muted {
                    self.restrictions.silenced.insert((username, staff));
                } else {
                    self.restrictions.silenced.remove(&(username, staff));
                }
                self.permissions(self.can_speak);
            }
            WsEvent::VoiceStage {
                server,
                channel_id,
                stage,
            } if self.target.channel(&server, channel_id) => {
                self.restrictions.stage = Some(stage);
                self.permissions(self.can_speak);
            }
            WsEvent::CallState {
                dm_id,
                dm_users,
                kind,
                state,
                from,
                ..
            } if self.target.dm(dm_id) => {
                self.call(kind, state, &dm_users, &from)?;
                if self.phase == Phase::Active {
                    mesh.roster(&dm_users)?;
                }
            }
            WsEvent::VoiceEnded { at, .. } if self.target.ids() == (at.channel_id, at.dm_id) => {
                self.phase = Phase::Ended;
            }
            WsEvent::RtcSignal {
                from,
                to,
                channel_id,
                dm_id,
                payload,
            } if self.phase == Phase::Active
                && self.target.ids() == (channel_id, dm_id)
                && to == self.me =>
            {
                mesh.signal(&from, &payload)?;
            }
            WsEvent::DmUpdated { dm_id, seal, .. } if self.target.dm(dm_id) => {
                encryption_guard(seal, true)?
            }
            WsEvent::ServerUpdated { server } if matches!(self.target, Target::Channel {server:key,..} if key == &server.name) => {
                encryption_guard(server.seal, true)?
            }
            WsEvent::E2eeCall { scope, .. } if self.target.call_scope(&scope) => {
                eprintln!("This call includes encrypted signaling. Open it in the app.\r");
                return Err(Exit::NeedsApp);
            }
            WsEvent::SettingsChanged { settings } if settings.encryption_required => {
                eprintln!("Encryption is now required. Continue in the app.\r");
                return Err(Exit::NeedsApp);
            }
            WsEvent::Error { reason, .. } => {
                eprintln!("The instance refused a voice request.\r");
                return Err(match reason.as_deref().map(|r| r.kind) {
                    Some(ReasonKind::Capacity | ReasonKind::Rate | ReasonKind::Busy) => Exit::Busy,
                    Some(ReasonKind::Limit) => Exit::Limit,
                    Some(ReasonKind::Invalid) => Exit::Usage,
                    Some(ReasonKind::Conflict) => Exit::Conflict,
                    Some(ReasonKind::Unavailable) => Exit::Server,
                    Some(ReasonKind::Encryption | ReasonKind::Encrypted) => Exit::NeedsApp,
                    Some(ReasonKind::SignIn) => Exit::SignIn,
                    Some(
                        ReasonKind::OffServer
                        | ReasonKind::OffSite
                        | ReasonKind::OffAccount
                        | ReasonKind::OffChannel,
                    ) => Exit::Disabled,
                    _ => Exit::Refused,
                });
            }
            _ => (),
        }
        Ok(())
    }
}

// Bound the whole batch so a slow socket with a large roster cannot keep
// capture running for one timeout per participant between terminal polls.
async fn send(events: &Events, frames: impl IntoIterator<Item = ClientMsg>) -> Result<()> {
    timeout(Duration::from_millis(700), async {
        for frame in frames {
            events
                .gateway()
                .voice(frame)
                .await
                .map_err(requests::failure)?;
        }
        Ok(())
    })
    .await
    .map_err(|_| Exit::Unreachable)?
}

async fn refresh(client: &Client, target: &Target) -> Result<bool> {
    let (server, id) = match target {
        Target::Channel { server, id, .. } => (server, id),
        Target::Dm { id, peer } => {
            let address = super::Address::Id(super::Place::Dm(*id));
            let current = super::resolve(client, address, true).await?;
            return match current {
                Target::Dm { peer: other, .. } if &other == peer => Ok(true),
                _ => Err(Exit::Refused),
            };
        }
    };
    let detail = super::server(client, server).await?;
    encryption_guard(detail.seal, true)?;
    let room = super::voice_channel(
        detail.name,
        detail.channels.into_iter().find(|c| c.id == *id),
    )?;
    Ok(matches!(
        room,
        Target::Channel {
            can_speak: true,
            ..
        }
    ))
}

impl Options {
    pub(super) fn preferences(&mut self, get: impl Fn(&str) -> Result<String>) -> Result<u16> {
        let device = |key: &str| -> Result<Option<String>> {
            let selected = get(key)?;
            Ok((!selected.is_empty()).then_some(selected))
        };
        if !self.listen_only && self.input.is_none() {
            self.input = device("voice.input")?;
        }
        if self.output_device.is_none() {
            self.output_device = device("voice.output")?;
        }
        match self.idle_leave {
            Some(n) => Ok(n),
            None => get("voice.idle_leave")?.parse().map_err(|_| Exit::Usage),
        }
    }
}

pub(super) async fn run(
    client: &Client,
    me: &str,
    target: Target,
    mut options: Options,
    answer_only: bool,
    relay_only: bool,
    root: &Path,
) -> Result<()> {
    let origin = Origin::parse(client.origin()).ok_or(Exit::Refused)?;
    let account = format!("{}@{}", me.to_lowercase(), origin.authority());
    let mut owner = Owner::claim(root, account.clone(), &target)?;
    let preferences = Preferences::load(root)?;
    let idle = options.preferences(|key| preferences.get(key))?;
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let mut sub = Subscriptions::default().voice_session();
    if let Target::Channel { server, .. } = &target {
        sub = sub.subscribe(server);
    }
    let mut audio = Audio::prepare(&options)?;
    let (plan, mut events) = tokio::select! {
        _ = &mut stop => return Ok(()),
        setup = async {
            let plan = media::plan(client,relay_only).await?;
            let events = client.events(sub).await.map_err(requests::failure)?;
            Ok((plan, events))
        } => setup?,
    };
    let mut mesh = Mesh::new(plan, me)?;
    let mut session = Session {
        target: &target,
        me,
        controls: Controls::new(&options),
        phase: Phase::Snapshot,
        restrictions: Restrictions::default(),
        can_speak: true,
    };
    if let Target::Channel { can_speak, .. } = &target {
        session.permissions(*can_speak);
    }
    let mut terminal = Terminal::open(idle)?;
    let label = target.label();
    eprintln!("Audio only. WebRTC transport encryption, no end-to-end frame encryption.\r");
    terminal.show(&label, &account, false, session.controls, "")?;
    owner.publish(false, session.controls)?;
    let mut timer = interval(Duration::from_millis(20));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut check = Instant::now();
    let mut ready = None;
    let mut checking = None;
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut last = (false, session.controls);
    let mut last_stage = None;
    loop {
        tokio::select! {
            _ = &mut stop => break,
            allowed = async {
                match &mut checking {
                    Some(check) => check.await,
                    None => std::future::pending::<Result<bool>>().await,
                }
            } => {
                checking = None;
                session.permissions(allowed?);
            }
            event = events.next() => match event.ok_or(Exit::Unreachable)?.map_err(requests::failure)? {
                // Allow the server's initial snapshot to finish reaching us
                // when its socket writer runs independently of its ping loop.
                Event::Ready => {
                    ready = Some(Instant::now() + Duration::from_millis(250));
                    // Close the gap between resolving the destination and
                    // subscribing to changes to its seal and permissions.
                    checking = Some(Box::pin(refresh(client, &target)));
                }
                Event::Disconnected { .. } | Event::Resumed { .. } => {
                    eprintln!("Voice disconnected. Join again to resume.\r");
                    return Err(Exit::Unreachable);
                }
                Event::Raw(event) => {
                    if session.permissions_changed(&event) {
                        // Pause capture immediately. Replace any older in-flight
                        // check so a stale response cannot override a revocation.
                        audio.set(false, !session.controls.deafened)?;
                        session.permissions(false);
                        checking = Some(Box::pin(refresh(client, &target)));
                    }
                    session.event(*event, &mut mesh)?;
                    if session.phase == Phase::Ended { break; }
                }
                _ => (),
            },
            _ = timer.tick() => {
                let intent = terminal.poll(&mut session.controls)?;
                if intent == Intent::Leave { break; }
                let mut requested = false;
                if check <= Instant::now() {
                    check = Instant::now() + Duration::from_millis(100);
                    if let Some(op) = owner.pending() {
                        if session.controls.apply(op) { break; }
                        requested = true;
                    }
                }
                if checking.is_none() && ready.is_some_and(|t| t <= Instant::now()) {
                    ready = None;
                    send(&events, [session.begin(answer_only)?]).await?;
                }
                // An accepted DM may still be negotiating or receiving
                // retained encrypted frames. Keep capture off until connected.
                let active = session.phase == Phase::Active
                    && (matches!(target, Target::Channel { .. }) || mesh.connected());
                if !active && deadline <= Instant::now() {
                    eprintln!("No answer from the room or peer.\r");
                    break;
                }
                let stage_request = if intent == Intent::Stay { None } else { session.stage_request(intent) };
                let stage = session.stage();
                let state = session.controls;
                let capture = active && state.mic();
                let changed = (active,state) != last;
                let mut announcement = None;
                if requested || changed || stage != last_stage {
                    // Always display the new microphone state before enabling
                    // capture. The device and all queued audio die on mute.
                    if !capture {
                        audio.set(false, !state.deafened)?;
                    }
                    terminal.show(&label, &account, active, state, session.stage_hint())?;
                    if capture {
                        audio.set(true, !state.deafened)?;
                    }
                    owner.publish(active,state)?;
                    last = (active,state);
                    last_stage = stage;
                    if changed && active && matches!(target, Target::Channel { .. }) {
                        announcement = Some(ClientMsg::VoiceAudio { muted: !capture, deafened:state.deafened, camera:false, screen:false });
                    }
                }
                let (frames, output) = mesh.tick(&target, audio.read()?, capture, changed, |user| {
                    !state.deafened && !session.restrictions.blocked(user)
                })?;
                audio.play(output)?;
                send(&events, announcement.into_iter().chain(stage_request).chain(frames)).await?;
            }
        }
    }
    drop(audio);
    drop(mesh);
    drop(terminal);
    if matches!(session.phase, Phase::Active | Phase::Ringing) {
        let _ = send(&events, [target.leave()]).await;
    }
    eprintln!("Left voice. Mic off.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn voice_preferences_respect_flags_and_skip_unused_inputs() {
        let mut options = Options::default();
        assert_eq!(
            options.preferences(|key| Ok(match key {
                "voice.input" => "mic",
                "voice.output" => "speakers",
                "voice.idle_leave" => "15",
                _ => panic!(),
            }
            .to_owned())),
            Ok(15)
        );
        assert_eq!(options.input.as_deref(), Some("mic"));
        assert_eq!(options.output_device.as_deref(), Some("speakers"));
        let mut explicit = Options {
            input: Some("headset".into()),
            output_device: Some("earbuds".into()),
            idle_leave: Some(0),
            ..Default::default()
        };
        assert_eq!(explicit.preferences(|_| panic!()), Ok(0));
        assert_eq!(explicit.input.as_deref(), Some("headset"));
        assert_eq!(explicit.output_device.as_deref(), Some("earbuds"));
        let mut listen = Options {
            listen_only: true,
            idle_leave: Some(1),
            ..Default::default()
        };
        listen
            .preferences(|key| {
                assert_eq!(key, "voice.output");
                Ok(String::new())
            })
            .unwrap();
        assert!(listen.input.is_none() && listen.output_device.is_none());
    }

    fn session(target: &Target) -> Session<'_> {
        Session {
            target,
            me: "alice",
            controls: Controls::default(),
            phase: Phase::Snapshot,
            restrictions: Restrictions::default(),
            can_speak: true,
        }
    }

    #[test]
    fn encrypted_signaling_matches_the_numeric_dm_scope() {
        let target = Target::Dm {
            id: 3,
            peer: "bob".into(),
        };
        for scope in ["d:3", "d:03", "d:+3"] {
            assert!(target.call_scope(scope));
        }
        for scope in ["d:30", "s:3", "d:3:4", "3"] {
            assert!(!target.call_scope(scope));
        }
    }

    #[test]
    fn answer_only_a_matching_incoming_hosted_call() {
        let target = Target::Dm {
            id: 3,
            peer: "bob".into(),
        };
        let mut s = session(&target);
        let people = ["alice".to_owned(), "bob".to_owned()];
        assert!(matches!(s.begin(true), Err(Exit::Missing)));
        assert!(s.phase == Phase::Snapshot);
        assert_eq!(
            s.call(CallKind::Rtc, CallPhase::Active, &people, "alice"),
            Err(Exit::Busy)
        );
        assert_eq!(
            s.call(CallKind::P2p, CallPhase::Ringing, &people, "bob"),
            Err(Exit::NeedsApp)
        );
        assert_eq!(
            s.call(CallKind::Rtc, CallPhase::Ringing, &people, "eve"),
            Err(Exit::Refused)
        );
        s.call(CallKind::Rtc, CallPhase::Ringing, &people, "bob")
            .unwrap();
        assert!(matches!(
            s.begin(true),
            Ok(ClientMsg::CallAccept { dm_id: 3, .. })
        ));
        assert_eq!(
            s.call(CallKind::Rtc, CallPhase::Active, &people, "alice"),
            Err(Exit::Refused)
        );
        assert!(s.phase == Phase::Answering);
        s.call(CallKind::Rtc, CallPhase::Active, &people, "bob")
            .unwrap();
        assert!(s.phase == Phase::Active);
        s.call(CallKind::Rtc, CallPhase::Ended, &people, "bob")
            .unwrap();
        assert!(s.phase == Phase::Ended);
        assert!(matches!(s.begin(true), Err(Exit::Missing)));
        assert!(matches!(s.begin(false), Err(Exit::Refused)));
    }

    #[test]
    fn an_outgoing_call_cannot_attach_to_someone_elses_incoming_call() {
        let target = Target::Dm {
            id: 3,
            peer: "bob".into(),
        };
        let mut s = session(&target);
        let people = ["alice".to_owned(), "bob".to_owned()];
        assert!(matches!(
            s.begin(false),
            Ok(ClientMsg::CallStart {
                dm_id: 3,
                p2p: false,
                video: false,
                ..
            })
        ));
        assert_eq!(
            s.call(CallKind::Rtc, CallPhase::Active, &people, "bob"),
            Err(Exit::Refused)
        );
        assert!(s.phase == Phase::Requested);
        s.call(CallKind::Rtc, CallPhase::Ringing, &people, "alice")
            .unwrap();
        s.call(CallKind::Rtc, CallPhase::Active, &people, "alice")
            .unwrap();
        assert!(s.phase == Phase::Active);
    }

    #[test]
    fn stage_actions_follow_the_live_role_and_never_grant_capture() {
        let target = Target::Channel {
            server: "club".into(),
            id: 9,
            name: "Lounge".into(),
            can_speak: true,
        };
        let mut s = session(&target);
        let stage = |speaker, hand| VoiceStageState {
            live: true,
            mode: "stage".into(),
            speakers: if speaker {
                vec!["alice".into()]
            } else {
                vec![]
            },
            hands: if hand { vec!["alice".into()] } else { vec![] },
            ..Default::default()
        };
        s.restrictions.stage = Some(stage(false, false));
        s.permissions(true);
        assert!(s.stage_request(Intent::Hand).is_none());
        assert!(matches!(
            s.begin(false),
            Ok(ClientMsg::VoiceJoin { muted: true, .. })
        ));
        s.phase = Phase::Active;
        assert!(matches!(
            s.stage_request(Intent::Hand),
            Some(ClientMsg::VoiceStage {
                channel_id: 9,
                action: VoiceStageAction::RaiseHand
            })
        ));
        assert!(s.stage_request(Intent::StepDown).is_none());
        assert!(!s.controls.mic());
        s.restrictions.stage = Some(stage(false, true));
        assert!(matches!(
            s.stage_request(Intent::Hand),
            Some(ClientMsg::VoiceStage {
                channel_id: 9,
                action: VoiceStageAction::LowerHand
            })
        ));
        s.restrictions.stage = Some(stage(true, false));
        s.permissions(true);
        assert!(!s.controls.mic());
        s.controls.apply(super::super::control::Operation::Mute);
        assert!(s.controls.mic());
        assert!(s.stage_request(Intent::Hand).is_none());
        assert!(matches!(s.stage_request(Intent::StepDown),
            Some(ClientMsg::VoiceStage { channel_id: 9, action: VoiceStageAction::MoveDown { username } }) if username == "alice"));
        assert!(!s.controls.mic());
        s.restrictions.stage = None;
        s.permissions(true);
        assert!(!s.controls.mic());
        assert!(s.stage_request(Intent::Hand).is_none());
    }

    #[test]
    fn refreshes_ignore_other_rooms_and_never_reopen_a_muted_capture() {
        let target = Target::Channel {
            server: "club".into(),
            id: 9,
            name: "Lounge".into(),
            can_speak: true,
        };
        let mut session = Session {
            target: &target,
            me: "alice",
            controls: Controls::default(),
            phase: Phase::Active,
            restrictions: Restrictions::default(),
            can_speak: true,
        };
        let changed = |server: &str, id| WsEvent::ChannelPermsChanged {
            server: server.into(),
            channel_id: id,
        };
        assert!(session.permissions_changed(&changed("club", 9)));
        assert!(!session.permissions_changed(&changed("club", 10)));
        assert!(!session.permissions_changed(&changed("other", 9)));
        assert!(session.controls.mic());
        session.permissions(false);
        session
            .controls
            .apply(super::super::control::Operation::Mute);
        assert!(!session.controls.mic());
        session.permissions(true);
        assert!(!session.controls.mic());
        session
            .controls
            .apply(super::super::control::Operation::Mute);
        assert!(session.controls.mic());
    }

    #[test]
    fn stage_and_staff_restrictions_are_independent() {
        let mut r = Restrictions {
            stage: Some(VoiceStageState {
                mode: "stage".into(),
                live: true,
                speakers: vec!["alice".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(!r.blocked("alice"));
        assert!(r.blocked("bob"));
        r.silenced.insert(("alice".into(), true));
        r.stage = None;
        assert!(r.blocked("alice"));
        assert!(!r.blocked("bob"));
    }
}
