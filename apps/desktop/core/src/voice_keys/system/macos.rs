use super::{Availability, CallInputs, Event, Shortcut, Sink, Stop, forward, matcher};
use crate::voice_keys::mac_code;
use core_foundation::{
    base::{CFType, TCFType},
    boolean::CFBoolean,
    dictionary::{CFDictionary, CFDictionaryRef},
    runloop::{CFRunLoop, kCFRunLoopDefaultMode},
    string::CFString,
};
use core_graphics::event::{
    CGEventTap, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement, CGEventType,
    CallbackResult, EventField,
};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightListenEventAccess() -> bool;
    fn CGRequestListenEventAccess() -> bool;
    fn CGEventSourceKeyState(state: i32, key: u16) -> bool;
    fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
}

pub(super) fn availability(_: bool) -> Availability {
    if unsafe { CGPreflightListenEventAccess() } {
        Availability::Ready
    } else {
        Availability::Permission
    }
}
pub(super) fn request_permission() -> Availability {
    unsafe {
        CGRequestListenEventAccess();
    }
    availability(false)
}

fn unlocked() -> bool {
    let raw = unsafe { CGSessionCopyCurrentDictionary() };
    if raw.is_null() {
        return false;
    }
    let session: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_create_rule(raw) };
    let flag = |key: &str| {
        session
            .find(CFString::new(key))
            .and_then(|v| v.downcast::<CFBoolean>())
            .map(bool::from)
    };
    flag("kCGSSessionOnConsoleKey") == Some(true) && flag("CGSSessionScreenIsLocked") != Some(true)
}

pub(super) fn run(
    shortcuts: Vec<Shortcut>,
    _: bool,
    _: bool,
    stop: &Stop,
    sink: &Sink,
) -> Result<(), Availability> {
    if availability(false) != Availability::Ready {
        return Err(Availability::Permission);
    }
    let inputs = CallInputs::new(
        &shortcuts,
        (0..128).filter_map(|n| mac_code(n).map(|s| (n, s))),
    );
    let mut kinds = Vec::new();
    if !inputs.keys.is_empty() {
        kinds.extend([
            CGEventType::KeyDown,
            CGEventType::KeyUp,
            CGEventType::FlagsChanged,
        ]);
    }
    if inputs.buttons.iter().any(|b| *b) {
        kinds.extend([CGEventType::OtherMouseDown, CGEventType::OtherMouseUp]);
    }
    let prime_keys: Vec<_> = inputs
        .keys
        .iter()
        .map(|(code, name)| (*code, *name))
        .collect();
    let prime = |keys: &mut crate::voice_keys::Matcher| {
        keys.prime(prime_keys.iter().filter_map(|(code, name)| {
            unsafe { CGEventSourceKeyState(1, *code) }.then_some(crate::voice_keys::Input::Key {
                code: name,
                down: true,
            })
        }))
    };
    let keys = Arc::new(Mutex::new(matcher(&shortcuts)));
    if unlocked() {
        prime(&mut keys.lock().unwrap_or_else(|e| e.into_inner()));
    }
    let active = Arc::new(AtomicBool::new(unlocked()));
    let disabled = Arc::new(AtomicBool::new(false));
    let (bindings, allowed, reset, emit) =
        (keys.clone(), active.clone(), disabled.clone(), sink.clone());
    let tap = CGEventTap::new(
        CGEventTapLocation::Session,
        CGEventTapPlacement::TailAppendEventTap,
        CGEventTapOptions::ListenOnly,
        kinds,
        move |_, kind, event| {
            use CGEventType::*;
            if matches!(kind, TapDisabledByTimeout | TapDisabledByUserInput) {
                reset.store(true, Ordering::Release);
                allowed.store(false, Ordering::Release);
                return CallbackResult::Keep;
            }
            if !allowed.load(Ordering::Acquire) {
                return CallbackResult::Keep;
            }
            let input = match kind {
                KeyDown | KeyUp | FlagsChanged => {
                    if matches!(kind, KeyDown)
                        && event.get_integer_value_field(EventField::KEYBOARD_EVENT_AUTOREPEAT) != 0
                    {
                        return CallbackResult::Keep;
                    }
                    let code =
                        event.get_integer_value_field(EventField::KEYBOARD_EVENT_KEYCODE) as u16;
                    inputs.keys.get(&code).and_then(|_| {
                        let down = match kind {
                            FlagsChanged => unsafe { CGEventSourceKeyState(1, code) },
                            KeyDown => true,
                            _ => false,
                        };
                        inputs.key(code, down)
                    })
                }
                OtherMouseDown | OtherMouseUp => {
                    let button = match event
                        .get_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER)
                    {
                        2 => 1,
                        3 => 3,
                        4 => 4,
                        _ => return CallbackResult::Keep,
                    };
                    inputs.button(button, matches!(kind, OtherMouseDown))
                }
                _ => None,
            };
            if let Some(input) = input {
                forward(
                    &emit,
                    bindings
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .feed(input),
                );
            }
            CallbackResult::Keep
        },
    )
    .map_err(|_| availability(false))
    .map_err(|s| {
        if s == Availability::Ready {
            Availability::Focused
        } else {
            s
        }
    })?;
    let source = tap
        .mach_port()
        .create_runloop_source(0)
        .map_err(|_| Availability::Focused)?;
    let mode = unsafe { kCFRunLoopDefaultMode };
    let runloop = CFRunLoop::get_current();
    runloop.add_source(&source, mode);
    tap.enable();
    sink(Event::Status {
        state: Availability::Ready,
    });
    let interval = Duration::from_millis(120);
    while !stop.is_closed() {
        let before = SystemTime::now();
        CFRunLoop::run_in_mode(mode, interval, false);
        let resumed = before
            .elapsed()
            .map_or(true, |d| d > Duration::from_secs(2));
        let enabled = unlocked();
        let was_enabled = active.swap(enabled, Ordering::AcqRel);
        let reset = disabled.swap(false, Ordering::AcqRel);
        if reset || resumed || (was_enabled && !enabled) {
            keys.lock().unwrap_or_else(|e| e.into_inner()).release_all();
            sink(Event::Release);
        }
        if enabled && (reset || resumed || !was_enabled) {
            prime(&mut keys.lock().unwrap_or_else(|e| e.into_inner()));
        }
        if reset {
            if availability(false) != Availability::Ready {
                return Err(Availability::Permission);
            }
            tap.enable();
        }
    }
    runloop.remove_source(&source, mode);
    Ok(())
}
