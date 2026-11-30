use super::{Availability, Event, LoginSession, Shortcut, Sink, Stop, inputs, wait};
use crate::voice_keys::system::{forward, matcher};
use std::os::fd::AsRawFd;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use x11rb::{
    connection::Connection,
    protocol::{
        record::{self, ConnectionExt as _},
        screensaver::{self, ConnectionExt as _},
        xproto::{self, ConnectionExt as _},
    },
    rust_connection::RustConnection,
};

pub(super) fn available() -> bool {
    x11rb::connect(None).ok().is_some_and(|(conn, screen)| {
        conn.record_query_version(1, 13)
            .ok()
            .and_then(|q| q.reply().ok())
            .is_some()
            && unlocked(
                &conn,
                conn.setup().roots[screen].root,
                LoginSession::new().as_ref(),
            )
            .is_some()
    })
}

fn unlocked(conn: &RustConnection, root: u32, login: Option<&LoginSession>) -> Option<bool> {
    let saver_off = conn
        .screensaver_query_info(root)
        .ok()
        .and_then(|q| q.reply().ok())
        .map(|s| s.state != u8::from(screensaver::State::ON));
    session_unlocked(login.map(LoginSession::active), saver_off)
}

fn session_unlocked(login_active: Option<bool>, saver_off: Option<bool>) -> Option<bool> {
    match (login_active, saver_off) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (None, None) => None,
        _ => Some(true),
    }
}

fn prime(
    conn: &RustConnection,
    inputs: &crate::voice_keys::system::CallInputs,
    keys: &mut crate::voice_keys::Matcher,
) {
    let pressed = conn.query_keymap().ok().and_then(|q| q.reply().ok());
    keys.prime(inputs.keys.keys().filter_map(|code| {
        let xkey = (*code as usize) + 8;
        let held = pressed.as_ref()?.keys.get(xkey / 8)? & (1 << (xkey % 8)) != 0;
        held.then(|| inputs.key(*code, true)).flatten()
    }));
}

pub(super) fn run(shortcuts: &[Shortcut], stop: &Stop, sink: &Sink) -> Result<(), Availability> {
    let unavailable = |_| Availability::Focused;
    let (ctrl, screen) = x11rb::connect(None).map_err(unavailable)?;
    let (data, _) = x11rb::connect(None).map_err(unavailable)?;
    let root = ctrl.setup().roots[screen].root;
    let login = LoginSession::new();
    let active = unlocked(&ctrl, root, login.as_ref()).ok_or(Availability::Focused)?;
    let inputs = inputs(shortcuts);
    let mouse = inputs.buttons.iter().any(|b| *b);
    let ctx = ctrl.generate_id().map_err(|_| Availability::Focused)?;
    let range = record::Range {
        device_events: record::Range8 {
            first: if inputs.keys.is_empty() {
                xproto::BUTTON_PRESS_EVENT
            } else {
                xproto::KEY_PRESS_EVENT
            },
            last: if mouse {
                xproto::BUTTON_RELEASE_EVENT
            } else {
                xproto::KEY_RELEASE_EVENT
            },
        },
        ..Default::default()
    };
    ctrl.record_create_context(ctx, 0, &[u32::from(record::CS::ALL_CLIENTS)], &[range])
        .map_err(|_| Availability::Focused)?
        .check()
        .map_err(|_| Availability::Focused)?;
    let state = Arc::new(Mutex::new((active, matcher(shortcuts))));
    {
        let mut gate = state.lock().unwrap_or_else(|e| e.into_inner());
        if gate.0 {
            prime(&ctrl, &inputs, &mut gate.1);
        }
    }
    let flow = state.clone();
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| -> Result<(), Availability> {
            let replies = data
                .record_enable_context(ctx)
                .map_err(|_| Availability::Focused)?;
            for reply in replies {
                let reply = reply.map_err(|_| Availability::Focused)?;
                match reply.category {
                    4 => sink(Event::Status {
                        state: Availability::Ready,
                    }),
                    5 => return Ok(()),
                    0 => {
                        let mut state = flow.lock().unwrap_or_else(|e| e.into_inner());
                        if !state.0 || stop.is_closed() {
                            continue;
                        }
                        let (events, _) = reply.data.as_chunks::<32>();
                        for event in events {
                            let input = match event[0] {
                                xproto::KEY_PRESS_EVENT | xproto::KEY_RELEASE_EVENT => {
                                    event[1].checked_sub(8).and_then(|code| {
                                        inputs.key(
                                            u16::from(code),
                                            event[0] == xproto::KEY_PRESS_EVENT,
                                        )
                                    })
                                }
                                xproto::BUTTON_PRESS_EVENT | xproto::BUTTON_RELEASE_EVENT => {
                                    let button = match event[1] {
                                        2 => 1,
                                        8 => 3,
                                        9 => 4,
                                        _ => continue,
                                    };
                                    inputs.button(button, event[0] == xproto::BUTTON_PRESS_EVENT)
                                }
                                _ => None,
                            };
                            if let Some(input) = input {
                                forward(sink, state.1.feed(input));
                            }
                        }
                    }
                    _ => {}
                }
            }
            Ok(())
        });
        let mut previous = SystemTime::now();
        let mut monitor = Ok(());
        while !reader.is_finished() && !stop.is_closed() {
            wait(stop, Duration::from_millis(150));
            let active = unlocked(&ctrl, root, login.as_ref());
            let mut gate = state.lock().unwrap_or_else(|e| e.into_inner());
            let Some(active) = active else {
                gate.0 = false;
                monitor = Err(Availability::Focused);
                break;
            };
            let resumed = previous
                .elapsed()
                .map_or(true, |d| d > Duration::from_secs(2));
            previous = SystemTime::now();
            if (gate.0 && !active) || resumed {
                gate.1.release_all();
                sink(Event::Release);
            }
            if active && (!gate.0 || resumed) {
                prime(&ctrl, &inputs, &mut gate.1);
            }
            gate.0 = active;
        }
        // The data connection can be asleep in the RECORD stream, including before StartOfData.
        // Closing just this connection also unblocks that case on leave or a disappearing server.
        let _ = ctrl.record_disable_context(ctx);
        let _ = ctrl.flush();
        unsafe {
            libc::shutdown(data.stream().as_raw_fd(), libc::SHUT_RDWR);
        }
        let _ = ctrl.record_free_context(ctx);
        reader
            .join()
            .unwrap_or(Err(Availability::Focused))
            .and(monitor)
    })
}

#[cfg(test)]
mod tests {
    use super::session_unlocked;

    #[test]
    fn a_missing_session_monitor_differs_from_a_locked_session() {
        assert_eq!(session_unlocked(None, None), None);
        for other in [None, Some(false), Some(true)] {
            assert_eq!(session_unlocked(Some(false), other), Some(false));
            assert_eq!(session_unlocked(other, Some(false)), Some(false));
        }
        assert_eq!(session_unlocked(None, Some(true)), Some(true));
        assert_eq!(session_unlocked(Some(true), None), Some(true));
        assert_eq!(session_unlocked(Some(true), Some(true)), Some(true));
    }
}
