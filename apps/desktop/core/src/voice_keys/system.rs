// The desktop call owns one registration. Its consumer can receive only registered voice actions.
use super::{Bind, Hit, Input, MODIFIERS, Matcher};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
use macos as platform;
#[cfg(windows)]
use windows as platform;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Talk,
    Mute,
    ToggleMute,
    ToggleDeafen,
    ToggleCamera,
    Disconnect,
}

impl Action {
    #[cfg(target_os = "linux")]
    fn id(self) -> &'static str {
        match self {
            Self::Talk => "talk",
            Self::Mute => "mute",
            Self::ToggleMute => "toggle-mute",
            Self::ToggleDeafen => "toggle-deafen",
            Self::ToggleCamera => "toggle-camera",
            Self::Disconnect => "disconnect",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Talk => "Push to talk",
            Self::Mute => "Push to mute",
            Self::ToggleMute => "Toggle mute",
            Self::ToggleDeafen => "Toggle deafen",
            Self::ToggleCamera => "Toggle camera",
            Self::Disconnect => "Disconnect",
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Shortcut {
    pub action: Action,
    pub bind: Bind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Availability {
    Ready,
    Focused,
    Permission,
    Setup,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Event {
    Status { state: Availability },
    Bind { index: usize, down: bool },
    Portal { indices: Vec<usize> },
    Release,
}

pub type Sink = Arc<dyn Fn(Event) + Send + Sync>;
// A renderer crash can leave a hidden desktop window alive. Its registration expires even if
// there are no more matching inputs on which IPC could discover the missing page.
const CALL_TIMEOUT: Duration = Duration::from_secs(120);

#[derive(Clone)]
struct Stop {
    closed: async_channel::Receiver<()>,
    heartbeat: Arc<Mutex<Instant>>,
}

impl Stop {
    fn remaining(&self) -> Duration {
        CALL_TIMEOUT.saturating_sub(
            self.heartbeat
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .elapsed(),
        )
    }
    fn is_closed(&self) -> bool {
        self.closed.is_closed() || self.remaining().is_zero()
    }

    #[cfg(target_os = "linux")]
    async fn recv(&self) {
        use futures_lite::FutureExt;
        while !self.is_closed() {
            async {
                let _ = self.closed.recv().await;
            }
            .or(async {
                async_io::Timer::after(self.remaining()).await;
            })
            .await;
        }
    }
}

pub struct Listener {
    stop: async_channel::Sender<()>,
    heartbeat: Arc<Mutex<Instant>>,
}

impl Listener {
    pub fn renew(&self) -> bool {
        let mut last = self.heartbeat.lock().unwrap_or_else(|e| e.into_inner());
        if self.stop.is_closed() || last.elapsed() >= CALL_TIMEOUT {
            return false;
        }
        *last = Instant::now();
        true
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.close();
    }
}

pub fn supported(shortcuts: &[Shortcut]) -> bool {
    // Six voice actions with at most four keys each. Browser gamepads stay in the focused page.
    let mut counts = [0_u8; 6];
    shortcuts.len() <= 24
        && shortcuts.iter().all(|s| {
            counts[s.action as usize] += 1;
            counts[s.action as usize] <= 4
        })
        && shortcuts.iter().all(|shortcut| match &shortcut.bind {
            Bind::Key { code, .. } => {
                !code.is_empty()
                    && code.len() <= 32
                    && code.bytes().all(|b| b.is_ascii_alphanumeric())
            }
            Bind::Mouse { button } => matches!(button, 1 | 3 | 4),
            Bind::Pad { .. } => false,
        })
}

fn forward(sink: &Sink, hits: Vec<Hit>) {
    for hit in hits {
        sink(Event::Bind {
            index: hit.index,
            down: hit.down,
        });
    }
}

fn matcher(shortcuts: &[Shortcut]) -> Matcher {
    Matcher::new(shortcuts.iter().map(|s| s.bind.clone()).collect())
}

// Native backends resolve physical codes against this set before passing a transition to the matcher.
// An unconfigured key has no entry. No key name or scan code crosses the native channel.
struct CallInputs {
    keys: BTreeMap<u16, &'static str>,
    buttons: [bool; 5],
}

impl CallInputs {
    fn new(shortcuts: &[Shortcut], codes: impl IntoIterator<Item = (u16, &'static str)>) -> Self {
        let keyboard = shortcuts.iter().any(|s| matches!(s.bind, Bind::Key { .. }));
        let keys = codes
            .into_iter()
            .filter(|(_, name)| {
                keyboard
                    && (MODIFIERS.iter().any(|(modifier, _)| modifier == name)
                        || shortcuts
                            .iter()
                            .any(|s| matches!(&s.bind, Bind::Key { code, .. } if code == name)))
            })
            .collect();
        let mut buttons = [false; 5];
        for s in shortcuts {
            if let Bind::Mouse { button } = s.bind
                && let Some(enabled) = buttons.get_mut(usize::from(button))
            {
                *enabled = true;
            }
        }
        Self { keys, buttons }
    }

    fn key(&self, code: u16, down: bool) -> Option<Input<'static>> {
        self.keys
            .get(&code)
            .map(|name| Input::Key { code: name, down })
    }

    fn button(&self, button: u8, down: bool) -> Option<Input<'static>> {
        self.buttons
            .get(usize::from(button))
            .copied()
            .filter(|b| *b)
            .map(|_| Input::Mouse { button, down })
    }
}

pub fn availability(direct: bool) -> Availability {
    platform::availability(direct)
}

pub fn request_permission() -> Availability {
    #[cfg(target_os = "macos")]
    {
        macos::request_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        availability(false)
    }
}

pub fn start(
    shortcuts: Vec<Shortcut>,
    direct: bool,
    setup: bool,
    send: impl Fn(Event) -> bool + Send + Sync + 'static,
) -> Result<Listener, &'static str> {
    if !supported(&shortcuts) || shortcuts.is_empty() {
        return Err("Choose a voice shortcut first");
    }
    let (tx, closed) = async_channel::bounded(1);
    let heartbeat = Arc::new(Mutex::new(Instant::now()));
    let stop = Stop {
        closed,
        heartbeat: heartbeat.clone(),
    };
    let end = tx.clone();
    let send = Arc::new(send);
    let deliver = send.clone();
    let gate = stop.clone();
    let emit: Sink = Arc::new(move |event| {
        if !gate.is_closed() && !deliver(event) {
            end.close();
        }
    });
    std::thread::Builder::new()
        .name("voice shortcuts".into())
        .spawn(move || {
            let result = platform::run(shortcuts, direct, setup, &stop, &emit);
            send(Event::Release);
            if let Err(state) = result {
                emit(Event::Status { state });
            }
        })
        .map_err(|_| "Could not start voice shortcuts")?;
    Ok(Listener {
        stop: tx,
        heartbeat,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_keys::evdev_code;

    fn shortcut(code: &str) -> Shortcut {
        Shortcut {
            action: Action::Talk,
            bind: Bind::Key {
                code: code.into(),
                ctrl: false,
                shift: false,
                alt: false,
                meta: false,
            },
        }
    }

    #[test]
    fn registration_accepts_four_keys_per_voice_action_and_the_middle_and_side_buttons() {
        assert!(supported(&vec![shortcut("KeyV"); 4]));
        assert!(!supported(&vec![shortcut("KeyV"); 5]));
        for (button, expected) in [
            (0, false),
            (1, true),
            (2, false),
            (3, true),
            (4, true),
            (5, false),
        ] {
            assert_eq!(
                supported(&[Shortcut {
                    action: Action::Mute,
                    bind: Bind::Mouse { button }
                }]),
                expected
            );
        }
        assert!(!supported(&[shortcut("Space+F12")]));
        assert!(!supported(&[Shortcut {
            action: Action::Disconnect,
            bind: Bind::Pad { button: 7 }
        }]));
    }

    #[test]
    fn physical_inputs_are_limited_to_call_bindings_and_modifiers() {
        let binds = [
            shortcut("KeyV"),
            Shortcut {
                action: Action::ToggleMute,
                bind: Bind::Mouse { button: 3 },
            },
        ];
        let inputs = CallInputs::new(
            &binds,
            (1..195).filter_map(|n| evdev_code(n).map(|s| (n, s))),
        );
        assert_eq!(inputs.keys.len(), 9);
        assert_eq!(inputs.key(30, true), None);
        assert_eq!(
            inputs.key(47, true),
            Some(Input::Key {
                code: "KeyV",
                down: true
            })
        );
        assert_eq!(
            inputs.button(3, true),
            Some(Input::Mouse {
                button: 3,
                down: true
            })
        );
        assert_eq!(inputs.button(4, true), None);
        let mouse_only = CallInputs::new(&binds[1..], [(29, "ControlLeft"), (47, "KeyV")]);
        assert!(mouse_only.keys.is_empty());
    }

    #[test]
    fn held_keys_on_join_or_unlock_need_a_fresh_press() {
        let mut keys = matcher(&[shortcut("KeyV")]);
        let press = Input::Key {
            code: "KeyV",
            down: true,
        };
        let release = Input::Key {
            code: "KeyV",
            down: false,
        };
        keys.prime([press]);
        assert!(keys.feed(press).is_empty());
        assert!(keys.feed(release).is_empty());
        assert_eq!(
            keys.feed(press),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
    }

    #[test]
    fn a_dead_renderer_cannot_renew_an_expired_registration() {
        let (tx, closed) = async_channel::bounded(1);
        let heartbeat = Arc::new(Mutex::new(Instant::now()));
        let stop = Stop {
            closed,
            heartbeat: heartbeat.clone(),
        };
        let listener = Listener {
            stop: tx,
            heartbeat: heartbeat.clone(),
        };
        assert!(listener.renew());
        *heartbeat.lock().unwrap() = Instant::now() - CALL_TIMEOUT;
        assert!(stop.is_closed());
        assert!(!listener.renew());
        drop(listener);
        assert!(stop.closed.is_closed());
    }
}
