// A Wayland client uses the compositor's shortcut session. X11 uses a call-scoped RECORD context.
// Direct input is an explicit device setting and requires an active, unlocked logind session.
mod direct;
mod portal;
mod x11;

use super::{Availability, CallInputs, Event, Shortcut, Sink, Stop};
use crate::voice_keys::evdev_code;
use std::time::Duration;
use zbus::blocking::{Connection, Proxy};

fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s == "wayland")
}

pub(super) fn availability(direct: bool) -> Availability {
    if direct {
        return if LoginSession::new().is_some_and(|s| s.active()) && direct::available() {
            Availability::Ready
        } else {
            Availability::Focused
        };
    }
    if wayland() {
        portal::availability()
    } else if x11::available() {
        Availability::Ready
    } else {
        Availability::Focused
    }
}

pub(super) fn run(
    shortcuts: Vec<Shortcut>,
    direct: bool,
    setup: bool,
    stop: &Stop,
    sink: &Sink,
) -> Result<(), Availability> {
    if direct {
        direct::run(&shortcuts, stop, sink)
    } else if wayland() {
        portal::run(&shortcuts, setup, stop, sink)
    } else {
        x11::run(&shortcuts, stop, sink)
    }
}

fn inputs(shortcuts: &[Shortcut]) -> CallInputs {
    CallInputs::new(
        shortcuts,
        (0..=194).filter_map(|n| evdev_code(n).map(|s| (n, s))),
    )
}

struct LoginSession(Proxy<'static>);

impl LoginSession {
    fn new() -> Option<Self> {
        let bus = Connection::system().ok()?;
        let session = Proxy::new_owned(
            bus,
            "org.freedesktop.login1",
            "/org/freedesktop/login1/session/auto",
            "org.freedesktop.login1.Session",
        )
        .ok()?;
        let _: bool = session.get_property("Active").ok()?;
        Some(Self(session))
    }

    fn active(&self) -> bool {
        matches!(self.0.get_property("Active"), Ok(true))
            && matches!(self.0.get_property("LockedHint"), Ok(false))
    }
}

fn wait(stop: &Stop, duration: Duration) {
    use futures_lite::FutureExt;
    async_io::block_on(async {
        async {
            stop.recv().await;
        }
        .or(async {
            async_io::Timer::after(duration).await;
        })
        .await;
    });
}
