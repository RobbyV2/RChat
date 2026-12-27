//! One foreground P2P identity call. Only the selected contact's signed
//! session can supply a media plan and exchange DTLS fingerprints.
use super::{
    Exit, PeerCallArgs, Result,
    audio::Audio,
    control::{self, Controls, Intent, Owner, Terminal},
    media::Mesh,
    name,
};
use rchat_cli_core::account::config::Preferences;
use rchat_client::{Identity, PeerCallEvent as Event, PlaceKind};
use std::{path::Path, time::Duration};
use tokio::time::{Instant, MissedTickBehavior, interval, timeout};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Waiting,
    Prompt,
    Negotiating,
    Accepted,
}

pub(crate) async fn p2p_call(
    identity: &Identity,
    root: &Path,
    account: &str,
    mut args: PeerCallArgs,
) -> Result<()> {
    if !control::foreground() {
        eprintln!("A P2P call requires a foreground terminal.");
        return Err(Exit::Refused);
    }
    let place = identity.room(&args.room).await.map_err(|_| Exit::Missing)?;
    if place.kind() != PlaceKind::PeerDm || place.id() != args.room {
        eprintln!("Choose a saved direct conversation from p2p contacts.");
        return Err(Exit::Usage);
    }
    let prefs = Preferences::load(root)?;
    let idle = args.sound.preferences(|key| prefs.get(key))?;
    let mut owner = Owner::claim_peer(root, account.to_owned())?;
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let mut state = Controls::new(&args.sound);
    let devices = Audio::configured(&args.sound)?;
    let mut terminal = Terminal::open(idle)?;
    let label = format!("P2P DM with {} ({})", name(place.name()), name(&args.room));
    eprintln!(
        "Audio only. The encrypted contact session authenticates WebRTC media. No encoded frame transforms.\r"
    );
    terminal.show(&label, account, false, state, "")?;
    owner.publish(false, state)?;
    // Drop media streams before restoring the terminal, including on errors.
    let mut audio = devices;
    // The peer may be offline. A raw terminal delivers Ctrl+C as a key,
    // so keep processing input and hangup requests while dialing too.
    let dial = identity.call(&args.room, args.answer_only);
    tokio::pin!(dial);
    let mut poll = interval(Duration::from_millis(50));
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut call = loop {
        tokio::select! {
            _ = &mut stop => return Ok(()),
            result = &mut dial => break result.map_err(|_| {
                eprintln!("Could not reach this contact. Both people must have saved each other's cards and be online.\r");
                Exit::Unreachable
            })?,
            _ = poll.tick() => {
                let before = state;
                let op = owner.pending();
                if terminal.poll(&mut state)? == Intent::Leave || op.is_some_and(|op| state.apply(op)) {
                    return Ok(());
                }
                if state != before || op.is_some() {
                    terminal.show(&label, account, false, state, "")?;
                    owner.publish(false, state)?;
                }
            }
        }
    };
    let mut phase = if args.answer_only {
        eprintln!("Waiting for this contact to ring. Mic off. Q to cancel.\r");
        Phase::Waiting
    } else {
        eprintln!("Ringing. Mic off until the call connects.\r");
        Phase::Negotiating
    };
    let peer = call.peer().to_owned();
    let mut mesh: Option<Mesh> = None;
    let mut last = (false, state);
    let mut timer = interval(Duration::from_millis(20));
    timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut check = Instant::now();
    loop {
        tokio::select! {
            _ = &mut stop => break,
            event = call.next() => match event.ok_or(Exit::Unreachable)? {
                Event::Incoming { video } => {
                    if phase != Phase::Waiting { return Err(Exit::Refused); }
                    if terminal.poll(&mut state)? == Intent::Leave { break; }
                    phase = Phase::Prompt;
                    let kind = if video { "video call" } else { "call" };
                    let mic = if state.mic() { "Mic will turn on when connected." } else { "Mic will stay off." };
                    eprintln!("Incoming {kind} from {}. Press Y to answer with audio only, Q to decline. {mic}\r", name(place.name()));
                }
                Event::Accepted(plan) => {
                    if phase != Phase::Negotiating { return Err(Exit::Refused); }
                    phase = Phase::Accepted;
                    let mut link = Mesh::new(*plan, identity.id())?;
                    link.roster(std::slice::from_ref(&peer))?;
                    mesh = Some(link);
                }
                Event::Signal(payload) => {
                    mesh.as_mut().ok_or(Exit::Refused)?.signal(&peer, &payload)?;
                }
                Event::Ended => break,
                Event::Declined => {
                    eprintln!("The contact declined the call.\r");
                    break;
                }
                Event::Busy => {
                    eprintln!("This contact is busy.\r");
                    return Err(Exit::Busy);
                }
                Event::TimedOut => {
                    eprintln!("The call timed out.\r");
                    return Err(Exit::Unreachable);
                }
                Event::RelayDenied => {
                    eprintln!("Cannot use this contact's relay policy. Review approved relays or use --relay-only.\r");
                    return Err(Exit::Refused);
                }
            },
            _ = timer.tick() => {
                let intent = terminal.poll(&mut state)?;
                if intent == Intent::Leave { break; }
                let mut requested = false;
                if check <= Instant::now() {
                    check = Instant::now() + Duration::from_millis(100);
                    if let Some(op) = owner.pending() {
                        if state.apply(op) { break; }
                        requested = true;
                    }
                }
                if phase == Phase::Prompt && intent == Intent::Answer {
                    timeout(Duration::from_millis(700), call.accept()).await
                        .map_err(|_| Exit::Unreachable)?.map_err(|_| Exit::Refused)?;
                    phase = Phase::Negotiating;
                    eprintln!("Connecting to the contact. Mic off.\r");
                }
                let active = mesh.as_ref().is_some_and(Mesh::connected);
                let changed = (active, state) != last;
                let capture = active && state.mic();
                if changed || requested {
                    if !capture { audio.set(false, active && !state.deafened)?; }
                    terminal.show(&label, account, active, state, "")?;
                    if capture { audio.set(true, !state.deafened)?; }
                    owner.publish(active, state)?;
                    last = (active, state);
                }
                let Some(link) = &mut mesh else { continue };
                let (frames, output) = link.direct_tick(&peer, audio.read()?, capture, changed, !state.deafened)?;
                audio.play(output)?;
                timeout(Duration::from_millis(700), async {
                    for payload in frames {
                        call.signal(payload).await.map_err(|_| Exit::Unreachable)?;
                    }
                    Ok::<_, Exit>(())
                }).await.map_err(|_| Exit::Unreachable)??;
            }
        }
    }
    drop(audio);
    drop(mesh);
    drop(terminal);
    let _ = timeout(Duration::from_millis(700), call.hangup()).await;
    eprintln!("Left P2P call. Mic off.");
    Ok(())
}
