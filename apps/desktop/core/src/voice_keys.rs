// The keys the page bound to voice actions, matched against the keys and mouse buttons the
// system reports while a call runs. Keys are named by the page's key codes (`KeyM`, `ShiftRight`),
// mouse buttons by the page's numbers (0 left, 1 middle, 2 right, 3 back, 4 forward). Only the
// bound keys leave the matcher, as a bind's index going down or up.

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub mod system;

use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Bind {
    Key {
        code: String,
        ctrl: bool,
        shift: bool,
        alt: bool,
        meta: bool,
    },
    Mouse {
        button: u8,
    },
    Pad {
        button: u8,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input<'a> {
    Key { code: &'a str, down: bool },
    Mouse { button: u8, down: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Hit {
    pub index: usize,
    pub down: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Mods {
    ctrl: bool,
    shift: bool,
    alt: bool,
    meta: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Modifier {
    Ctrl,
    Shift,
    Alt,
    Meta,
}

const MODIFIERS: [(&str, Modifier); 8] = [
    ("ControlLeft", Modifier::Ctrl),
    ("ControlRight", Modifier::Ctrl),
    ("ShiftLeft", Modifier::Shift),
    ("ShiftRight", Modifier::Shift),
    ("AltLeft", Modifier::Alt),
    ("AltRight", Modifier::Alt),
    ("MetaLeft", Modifier::Meta),
    ("MetaRight", Modifier::Meta),
];

fn modifier_of(code: &str) -> Option<Modifier> {
    MODIFIERS
        .iter()
        .find(|(key, _)| *key == code)
        .map(|(_, kind)| *kind)
}

impl Mods {
    fn has(&self, m: Modifier) -> bool {
        match m {
            Modifier::Ctrl => self.ctrl,
            Modifier::Shift => self.shift,
            Modifier::Alt => self.alt,
            Modifier::Meta => self.meta,
        }
    }
}

#[derive(Default)]
pub struct Matcher {
    binds: Vec<Bind>,
    modifiers: [bool; 8],
    pressed: Vec<bool>,
    active: Vec<bool>,
}

impl Matcher {
    pub fn new(binds: Vec<Bind>) -> Self {
        let active = vec![false; binds.len()];
        Self {
            binds,
            modifiers: [false; 8],
            pressed: active.clone(),
            active,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.binds.iter().all(|b| matches!(b, Bind::Pad { .. }))
    }

    // Whether any bind needs a mouse button or a key held alone (what only an input hook sees).
    pub fn needs_hook(&self) -> bool {
        self.binds.iter().any(|b| match b {
            Bind::Mouse { .. } => true,
            Bind::Key {
                ctrl,
                shift,
                alt,
                meta,
                ..
            } => !(*ctrl || *shift || *alt || *meta),
            Bind::Pad { .. } => false,
        })
    }

    pub fn binds(&self) -> &[Bind] {
        &self.binds
    }

    // The web keyboard event excludes a modifier's own flag, regardless of which side holds it.
    fn mods(&self, except: &str) -> Mods {
        let own = modifier_of(except);
        let held = |kind| {
            own != Some(kind)
                && MODIFIERS
                    .iter()
                    .zip(self.modifiers)
                    .any(|((_, m), down)| *m == kind && down)
        };
        Mods {
            ctrl: held(Modifier::Ctrl),
            shift: held(Modifier::Shift),
            alt: held(Modifier::Alt),
            meta: held(Modifier::Meta),
        }
    }

    fn starts(&self, bind: &Bind, input: Input) -> bool {
        match (bind, input) {
            (
                Bind::Key {
                    code,
                    ctrl,
                    shift,
                    alt,
                    meta,
                },
                Input::Key {
                    code: at,
                    down: true,
                },
            ) => {
                code == at
                    && self.mods(at)
                        == Mods {
                            ctrl: *ctrl,
                            shift: *shift,
                            alt: *alt,
                            meta: *meta,
                        }
            }
            (
                Bind::Mouse { button },
                Input::Mouse {
                    button: at,
                    down: true,
                },
            ) => *button == at,
            _ => false,
        }
    }

    fn ends(bind: &Bind, input: Input) -> bool {
        match (bind, input) {
            (
                Bind::Key {
                    code,
                    ctrl,
                    shift,
                    alt,
                    meta,
                },
                Input::Key {
                    code: at,
                    down: false,
                },
            ) => {
                let needs = Mods {
                    ctrl: *ctrl,
                    shift: *shift,
                    alt: *alt,
                    meta: *meta,
                };
                code == at || modifier_of(at).is_some_and(|m| needs.has(m))
            }
            (
                Bind::Mouse { button },
                Input::Mouse {
                    button: at,
                    down: false,
                },
            ) => *button == at,
            _ => false,
        }
    }

    // What one key or button going down or up does to the bound keys.
    pub fn feed(&mut self, input: Input) -> Vec<Hit> {
        let mut hits = Vec::new();
        for (index, bind) in self.binds.iter().enumerate() {
            let press = match (bind, input) {
                (Bind::Key { code, .. }, Input::Key { code: at, down }) if code == at => Some(down),
                (Bind::Mouse { button }, Input::Mouse { button: at, down }) if *button == at => {
                    Some(down)
                }
                _ => None,
            };
            if press == Some(true) && !self.pressed[index] && self.starts(bind, input) {
                self.active[index] = true;
                hits.push(Hit { index, down: true });
            } else if self.active[index] && Self::ends(bind, input) {
                self.active[index] = false;
                hits.push(Hit { index, down: false });
            }
            if let Some(down) = press {
                self.pressed[index] = down;
            }
        }
        if let Input::Key { code, down } = input
            && let Some(index) = MODIFIERS.iter().position(|(at, _)| *at == code)
        {
            self.modifiers[index] = down;
        }
        hits
    }

    // Learn the state when a call starts or a session resumes. A key already held can serve as
    // a modifier, but a bound action must wait for its own fresh press.
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn prime<'a>(&mut self, held: impl IntoIterator<Item = Input<'a>>) {
        self.release_all();
        for input in held {
            self.feed(input);
        }
        self.active.fill(false);
    }

    // Lets go of every bound key held (the session locked, the hook stopped).
    pub fn release_all(&mut self) -> Vec<Hit> {
        self.modifiers.fill(false);
        self.pressed.fill(false);
        self.active
            .iter_mut()
            .enumerate()
            .filter(|(_, on)| **on)
            .map(|(index, on)| {
                *on = false;
                Hit { index, down: false }
            })
            .collect()
    }
}

// Linux key codes (evdev; X11 adds 8) and PC set 1 scan codes (Windows), which share their numbers
// up to 88, as the page's key codes. `extended` is Windows' E0 prefix.
pub fn scan_code(code: u16, extended: bool) -> Option<&'static str> {
    if extended {
        return Some(match code {
            0x1c => "NumpadEnter",
            0x1d => "ControlRight",
            0x35 => "NumpadDivide",
            0x37 => "PrintScreen",
            0x38 => "AltRight",
            0x47 => "Home",
            0x48 => "ArrowUp",
            0x49 => "PageUp",
            0x4b => "ArrowLeft",
            0x4d => "ArrowRight",
            0x4f => "End",
            0x50 => "ArrowDown",
            0x51 => "PageDown",
            0x52 => "Insert",
            0x53 => "Delete",
            0x5b => "MetaLeft",
            0x5c => "MetaRight",
            0x5d => "ContextMenu",
            _ => return None,
        });
    }
    Some(match code {
        0x64..=0x6e => F13_TO_F23[(code - 0x64) as usize],
        0x76 => "F24",
        _ => return evdev_code(code),
    })
}

const F13_TO_F23: [&str; 11] = [
    "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20", "F21", "F22", "F23",
];

const EVDEV_LOW: [&str; 89] = [
    "",
    "Escape",
    "Digit1",
    "Digit2",
    "Digit3",
    "Digit4",
    "Digit5",
    "Digit6",
    "Digit7",
    "Digit8",
    "Digit9",
    "Digit0",
    "Minus",
    "Equal",
    "Backspace",
    "Tab",
    "KeyQ",
    "KeyW",
    "KeyE",
    "KeyR",
    "KeyT",
    "KeyY",
    "KeyU",
    "KeyI",
    "KeyO",
    "KeyP",
    "BracketLeft",
    "BracketRight",
    "Enter",
    "ControlLeft",
    "KeyA",
    "KeyS",
    "KeyD",
    "KeyF",
    "KeyG",
    "KeyH",
    "KeyJ",
    "KeyK",
    "KeyL",
    "Semicolon",
    "Quote",
    "Backquote",
    "ShiftLeft",
    "Backslash",
    "KeyZ",
    "KeyX",
    "KeyC",
    "KeyV",
    "KeyB",
    "KeyN",
    "KeyM",
    "Comma",
    "Period",
    "Slash",
    "ShiftRight",
    "NumpadMultiply",
    "AltLeft",
    "Space",
    "CapsLock",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "NumLock",
    "ScrollLock",
    "Numpad7",
    "Numpad8",
    "Numpad9",
    "NumpadSubtract",
    "Numpad4",
    "Numpad5",
    "Numpad6",
    "NumpadAdd",
    "Numpad1",
    "Numpad2",
    "Numpad3",
    "Numpad0",
    "NumpadDecimal",
    "",
    "",
    "IntlBackslash",
    "F11",
    "F12",
];

// A Linux key code (evdev) as the page's key code.
pub fn evdev_code(code: u16) -> Option<&'static str> {
    let name = match code {
        0..=88 => EVDEV_LOW[code as usize],
        89 => "IntlRo",
        96 => "NumpadEnter",
        97 => "ControlRight",
        98 => "NumpadDivide",
        99 => "PrintScreen",
        100 => "AltRight",
        102 => "Home",
        103 => "ArrowUp",
        104 => "PageUp",
        105 => "ArrowLeft",
        106 => "ArrowRight",
        107 => "End",
        108 => "ArrowDown",
        109 => "PageDown",
        110 => "Insert",
        111 => "Delete",
        119 => "Pause",
        124 => "IntlYen",
        125 => "MetaLeft",
        126 => "MetaRight",
        127 => "ContextMenu",
        183..=193 => F13_TO_F23[(code - 183) as usize],
        194 => "F24",
        _ => "",
    };
    (!name.is_empty()).then_some(name)
}

// A macOS virtual key code (`kVK_*`) as the page's key code.
pub fn mac_code(code: u16) -> Option<&'static str> {
    Some(match code {
        0x00 => "KeyA",
        0x01 => "KeyS",
        0x02 => "KeyD",
        0x03 => "KeyF",
        0x04 => "KeyH",
        0x05 => "KeyG",
        0x06 => "KeyZ",
        0x07 => "KeyX",
        0x08 => "KeyC",
        0x09 => "KeyV",
        0x0a => "IntlBackslash",
        0x0b => "KeyB",
        0x0c => "KeyQ",
        0x0d => "KeyW",
        0x0e => "KeyE",
        0x0f => "KeyR",
        0x10 => "KeyY",
        0x11 => "KeyT",
        0x12 => "Digit1",
        0x13 => "Digit2",
        0x14 => "Digit3",
        0x15 => "Digit4",
        0x16 => "Digit6",
        0x17 => "Digit5",
        0x18 => "Equal",
        0x19 => "Digit9",
        0x1a => "Digit7",
        0x1b => "Minus",
        0x1c => "Digit8",
        0x1d => "Digit0",
        0x1e => "BracketRight",
        0x1f => "KeyO",
        0x20 => "KeyU",
        0x21 => "BracketLeft",
        0x22 => "KeyI",
        0x23 => "KeyP",
        0x24 => "Enter",
        0x25 => "KeyL",
        0x26 => "KeyJ",
        0x27 => "Quote",
        0x28 => "KeyK",
        0x29 => "Semicolon",
        0x2a => "Backslash",
        0x2b => "Comma",
        0x2c => "Slash",
        0x2d => "KeyN",
        0x2e => "KeyM",
        0x2f => "Period",
        0x30 => "Tab",
        0x31 => "Space",
        0x32 => "Backquote",
        0x33 => "Backspace",
        0x35 => "Escape",
        0x36 => "MetaRight",
        0x37 => "MetaLeft",
        0x38 => "ShiftLeft",
        0x39 => "CapsLock",
        0x3a => "AltLeft",
        0x3b => "ControlLeft",
        0x3c => "ShiftRight",
        0x3d => "AltRight",
        0x3e => "ControlRight",
        0x40 => "F17",
        0x41 => "NumpadDecimal",
        0x43 => "NumpadMultiply",
        0x45 => "NumpadAdd",
        0x47 => "NumLock",
        0x4b => "NumpadDivide",
        0x4c => "NumpadEnter",
        0x4e => "NumpadSubtract",
        0x4f => "F18",
        0x50 => "F19",
        0x51 => "NumpadEqual",
        0x52 => "Numpad0",
        0x53 => "Numpad1",
        0x54 => "Numpad2",
        0x55 => "Numpad3",
        0x56 => "Numpad4",
        0x57 => "Numpad5",
        0x58 => "Numpad6",
        0x59 => "Numpad7",
        0x5a => "F20",
        0x5b => "Numpad8",
        0x5c => "Numpad9",
        0x60 => "F5",
        0x61 => "F6",
        0x62 => "F7",
        0x63 => "F3",
        0x64 => "F8",
        0x65 => "F9",
        0x67 => "F11",
        0x69 => "F13",
        0x6a => "F16",
        0x6b => "F14",
        0x6d => "F10",
        0x6f => "F12",
        0x71 => "F15",
        0x72 => "Insert",
        0x73 => "Home",
        0x74 => "PageUp",
        0x75 => "Delete",
        0x76 => "F4",
        0x77 => "End",
        0x78 => "F2",
        0x79 => "PageDown",
        0x7a => "F1",
        0x7b => "ArrowLeft",
        0x7c => "ArrowRight",
        0x7d => "ArrowDown",
        0x7e => "ArrowUp",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: &str, ctrl: bool, shift: bool) -> Bind {
        Bind::Key {
            code: code.into(),
            ctrl,
            shift,
            alt: false,
            meta: false,
        }
    }

    fn down(code: &str) -> Input<'_> {
        Input::Key { code, down: true }
    }

    fn up(code: &str) -> Input<'_> {
        Input::Key { code, down: false }
    }

    #[test]
    fn a_combination_goes_down_with_its_modifiers_and_up_with_either() {
        let mut m = Matcher::new(vec![key("KeyM", true, true)]);
        assert!(m.feed(down("ControlLeft")).is_empty());
        assert!(m.feed(down("KeyM")).is_empty());
        m.feed(up("KeyM"));
        m.feed(down("ShiftRight"));
        assert_eq!(
            m.feed(down("KeyM")),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
        assert!(m.feed(down("KeyM")).is_empty());
        assert_eq!(
            m.feed(up("ControlLeft")),
            vec![Hit {
                index: 0,
                down: false
            }]
        );
    }

    #[test]
    fn a_modifier_alone_keeps_its_side_and_other_keys_never_leave() {
        let mut m = Matcher::new(vec![key("ShiftRight", false, false)]);
        assert!(m.feed(down("ShiftLeft")).is_empty());
        m.feed(up("ShiftLeft"));
        assert!(m.feed(down("KeyA")).is_empty());
        m.feed(up("KeyA"));
        assert_eq!(
            m.feed(down("ShiftRight")),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
        assert_eq!(
            m.release_all(),
            vec![Hit {
                index: 0,
                down: false
            }]
        );
        assert!(m.release_all().is_empty());
    }

    #[test]
    fn unrelated_input_uses_no_state_and_a_held_key_needs_a_fresh_press() {
        let mut m = Matcher::new(vec![key("KeyM", true, false)]);
        assert!(m.feed(down("KeyA")).is_empty());
        assert_eq!(m.pressed, vec![false]);
        assert_eq!(m.modifiers, [false; 8]);
        m.feed(down("KeyM"));
        m.feed(down("ControlLeft"));
        assert!(m.feed(down("KeyM")).is_empty());
        m.feed(up("KeyM"));
        assert_eq!(
            m.feed(down("KeyM")),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
        assert_eq!(
            m.release_all(),
            vec![Hit {
                index: 0,
                down: false
            }]
        );
    }

    #[test]
    fn both_sides_of_a_modifier_hold_their_own_binding() {
        let mut m = Matcher::new(vec![
            key("ShiftLeft", false, false),
            key("ShiftRight", false, false),
        ]);
        assert_eq!(
            m.feed(down("ShiftLeft")),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
        assert_eq!(
            m.feed(down("ShiftRight")),
            vec![Hit {
                index: 1,
                down: true
            }]
        );
        assert_eq!(
            m.feed(up("ShiftLeft")),
            vec![Hit {
                index: 0,
                down: false
            }]
        );
        assert_eq!(
            m.feed(up("ShiftRight")),
            vec![Hit {
                index: 1,
                down: false
            }]
        );
    }

    #[test]
    fn mouse_buttons() {
        let mut m = Matcher::new(vec![Bind::Mouse { button: 3 }]);
        assert!(m.needs_hook());
        assert!(
            m.feed(Input::Mouse {
                button: 4,
                down: true
            })
            .is_empty()
        );
        assert_eq!(
            m.feed(Input::Mouse {
                button: 3,
                down: true
            }),
            vec![Hit {
                index: 0,
                down: true
            }]
        );
    }

    #[test]
    fn combinations_alone_need_no_hook() {
        assert!(!Matcher::new(vec![key("KeyM", true, true)]).needs_hook());
        assert!(Matcher::new(vec![key("F13", false, false)]).needs_hook());
        assert!(Matcher::new(vec![Bind::Pad { button: 1 }]).is_empty());
    }

    #[test]
    fn binds_read_as_the_page_writes_them() {
        let read: Vec<Bind> = serde_json::from_str(
            r#"[{"kind":"key","code":"KeyD","ctrl":true,"shift":true,"alt":false,"meta":false},{"kind":"mouse","button":4}]"#,
        )
        .unwrap();
        assert_eq!(
            read,
            vec![key("KeyD", true, true), Bind::Mouse { button: 4 }]
        );
    }

    #[test]
    fn key_codes() {
        assert_eq!(evdev_code(50), Some("KeyM"));
        assert_eq!(evdev_code(54), Some("ShiftRight"));
        assert_eq!(evdev_code(183), Some("F13"));
        assert_eq!(evdev_code(84), None);
        assert_eq!(scan_code(0x1d, true), Some("ControlRight"));
        assert_eq!(scan_code(0x1d, false), Some("ControlLeft"));
        assert_eq!(scan_code(0x64, false), Some("F13"));
        assert_eq!(mac_code(0x2e), Some("KeyM"));
        assert_eq!(mac_code(0x3c), Some("ShiftRight"));
    }
}
