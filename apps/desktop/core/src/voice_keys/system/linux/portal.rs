use super::{Availability, Event, LoginSession, Shortcut, Sink, Stop};
use crate::voice_keys::Bind;
use ashpd::desktop::{
    Session,
    global_shortcuts::{GlobalShortcuts, NewShortcut},
};
use futures_lite::{FutureExt, StreamExt};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    time::{Duration, SystemTime},
};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

pub(super) fn availability() -> Availability {
    async_io::block_on(async {
        let check = async {
            let conn = zbus::Connection::session().await?;
            let portal = zbus::Proxy::new(
                &conn,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.GlobalShortcuts",
            )
            .await?;
            portal.get_property::<u32>("version").await
        };
        if check.await.is_ok_and(|v| v > 0) {
            Availability::Setup
        } else {
            Availability::Focused
        }
    })
}

// The desktop remembers a grant by ID. Changing a binding gets a fresh ID, so the old trigger
// cannot silently control another action or persist under a moved row.
fn binding(s: &Shortcut) -> (String, Option<String>) {
    let action = s.action.id();
    let Bind::Key {
        code,
        ctrl,
        shift,
        alt,
        meta,
    } = &s.bind
    else {
        let button = match &s.bind {
            Bind::Mouse { button } | Bind::Pad { button } => *button,
            _ => unreachable!(),
        };
        return (format!("{action}-button{button}"), None);
    };
    let mut chord = String::new();
    for (held, modifier) in [
        (ctrl, "CTRL"),
        (shift, "SHIFT"),
        (alt, "ALT"),
        (meta, "LOGO"),
    ] {
        if *held {
            chord.push_str(modifier);
            chord.push('+');
        }
    }
    let id = format!("{action}-{}{code}", chord.replace('+', "-"));
    let key = match code.as_str() {
        "Space" => "space",
        "Enter" => "Return",
        "Escape" => "Escape",
        "Backspace" => "BackSpace",
        "ArrowLeft" => "Left",
        "ArrowRight" => "Right",
        "ArrowUp" => "Up",
        "ArrowDown" => "Down",
        "ControlLeft" => "Control_L",
        "ControlRight" => "Control_R",
        "ShiftLeft" => "Shift_L",
        "ShiftRight" => "Shift_R",
        "AltLeft" => "Alt_L",
        "AltRight" => "Alt_R",
        "MetaLeft" => "Super_L",
        "MetaRight" => "Super_R",
        "BracketLeft" => "bracketleft",
        "BracketRight" => "bracketright",
        "Semicolon" => "semicolon",
        "Quote" => "apostrophe",
        "Backquote" => "grave",
        "Minus" => "minus",
        "Equal" => "equal",
        "Comma" => "comma",
        "Period" => "period",
        "Slash" => "slash",
        "Backslash" => "backslash",
        "PageUp" => "Page_Up",
        "PageDown" => "Page_Down",
        "PrintScreen" => "Print",
        "CapsLock" => "Caps_Lock",
        "ScrollLock" => "Scroll_Lock",
        "NumLock" => "Num_Lock",
        value if value.starts_with("Key") && value.len() == 4 => {
            chord.push_str(&value[3..].to_ascii_lowercase());
            return (id, Some(chord));
        }
        value if value.starts_with("Digit") && value.len() == 6 => &value[5..],
        value
            if value.starts_with('F')
                && value[1..]
                    .parse::<u8>()
                    .is_ok_and(|n| (1..=24).contains(&n)) =>
        {
            value
        }
        "Tab" | "Home" | "End" | "Insert" | "Delete" | "Pause" => code,
        // The compositor can still offer its own trigger for a key with no portable XKB name.
        _ => return (id, None),
    };
    chord.push_str(key);
    (id, Some(chord))
}

type Options = HashMap<String, OwnedValue>;

async fn listen(
    portal: &GlobalShortcuts,
    session: &Session<GlobalShortcuts>,
    shortcuts: &[Shortcut],
    setup: bool,
    sink: &Sink,
) -> Result<(), Availability> {
    let descriptors: Vec<_> = shortcuts.iter().map(binding).collect();
    let ids: HashMap<_, _> = descriptors
        .iter()
        .enumerate()
        .map(|(i, (id, _))| (id.as_str(), i))
        .collect();
    // ashpd serializes a session as the same object path carried by the compositor's signals.
    let path = serde_json::to_value(session).map_err(|_| Availability::Focused)?;
    let path = path.as_str().ok_or(Availability::Focused)?;
    // One stream keeps down/up ordering, including two complete presses queued in the same frame.
    let mut signals = portal
        .receive_all_signals()
        .await
        .map_err(|_| Availability::Focused)?;
    let mut closed = session
        .receive_closed()
        .await
        .map_err(|_| Availability::Focused)?;
    let listed = portal
        .list_shortcuts(session, Default::default())
        .await
        .and_then(|r| r.response())
        .map_err(|_| Availability::Setup)?;
    // A prior grant can be reused without a dialog. Only the Set up action proposes new bindings.
    // The list refers to past registrations; each session must bind the granted shortcuts afresh.
    let known: HashSet<_> = listed.shortcuts().iter().map(|s| s.id()).collect();
    let request: Vec<_> = descriptors
        .iter()
        .zip(shortcuts)
        .filter(|((id, _), _)| setup || known.contains(id.as_str()))
        .map(|((id, hint), s)| {
            NewShortcut::new(id, s.action.label()).preferred_trigger(hint.as_deref())
        })
        .collect();
    if request.is_empty() {
        return Err(Availability::Setup);
    }
    let granted = portal
        .bind_shortcuts(session, &request, None, Default::default())
        .await
        .and_then(|r| r.response())
        .map_err(|_| Availability::Setup)?;
    let mut allowed: BTreeSet<_> = granted
        .shortcuts()
        .iter()
        .filter_map(|s| ids.get(s.id()).copied())
        .collect();
    if allowed.is_empty() {
        return Err(Availability::Setup);
    }
    if setup
        && descriptors
            .iter()
            .all(|(id, _)| known.contains(id.as_str()))
        && portal.version() >= 2
    {
        portal
            .configure_shortcuts(session, None, Default::default())
            .await
            .map_err(|_| Availability::Setup)?;
    }
    sink(Event::Portal {
        indices: allowed.iter().copied().collect(),
    });
    let login = LoginSession::new();
    let mut unlocked = login.as_ref().is_none_or(LoginSession::active);
    let mut last = SystemTime::now();
    let events = async {
        let mut ticks = async_io::Timer::interval(Duration::from_millis(200));
        loop {
            enum Next {
                Signal(Option<zbus::Message>),
                Tick,
            }
            match async { Next::Signal(signals.next().await) }
                .or(async {
                    ticks.next().await;
                    Next::Tick
                })
                .await
            {
                Next::Tick => {
                    let active = login.as_ref().is_none_or(LoginSession::active);
                    if (unlocked && !active)
                        || last.elapsed().map_or(true, |d| d > Duration::from_secs(2))
                    {
                        sink(Event::Release);
                    }
                    unlocked = active;
                    last = SystemTime::now();
                }
                Next::Signal(None) => break,
                Next::Signal(Some(message)) => {
                    let header = message.header();
                    let name = header.member().map(|m| m.as_str());
                    if name == Some("ShortcutsChanged") {
                        let body = message.body();
                        if let Ok((session, bindings)) =
                            body.deserialize::<(OwnedObjectPath, Vec<(String, Options)>)>()
                            && session.as_str() == path
                        {
                            allowed = bindings
                                .iter()
                                .filter_map(|(id, _)| ids.get(id.as_str()).copied())
                                .collect();
                            sink(Event::Release);
                            sink(Event::Portal {
                                indices: allowed.iter().copied().collect(),
                            });
                        }
                    } else if matches!(name, Some("Activated" | "Deactivated")) && unlocked {
                        let body = message.body();
                        if let Ok((session, id, _, _)) =
                            body.deserialize::<(OwnedObjectPath, String, u64, Options)>()
                            && session.as_str() == path
                            && let Some(index) = ids.get(id.as_str())
                            && allowed.contains(index)
                        {
                            sink(Event::Bind {
                                index: *index,
                                down: name == Some("Activated"),
                            });
                        }
                    }
                }
            }
        }
    };
    events
        .or(async {
            closed.next().await;
        })
        .await;
    Err(Availability::Focused)
}

pub(super) fn run(
    shortcuts: &[Shortcut],
    setup: bool,
    stop: &Stop,
    sink: &Sink,
) -> Result<(), Availability> {
    async_io::block_on(async {
        let begin = async {
            // A private connection also tears down a CreateSession request interrupted before it
            // returns a handle. Once the handle exists, every exit path explicitly closes it.
            let conn = zbus::Connection::session()
                .await
                .map_err(|_| Availability::Focused)?;
            let portal = GlobalShortcuts::with_connection(conn)
                .await
                .map_err(|_| Availability::Focused)?;
            let session = portal
                .create_session(Default::default())
                .await
                .map_err(|_| Availability::Focused)?;
            Ok(Some((portal, session)))
        };
        let Some((portal, session)) = begin
            .or(async {
                stop.recv().await;
                Ok(None)
            })
            .await?
        else {
            return Ok(());
        };
        let result = listen(&portal, &session, shortcuts, setup, sink)
            .or(async {
                stop.recv().await;
                Ok(())
            })
            .await;
        let _ = session.close().await;
        result
    })
}
