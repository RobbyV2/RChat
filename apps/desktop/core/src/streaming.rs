// While the page shares its screen, a window or a camera as a stream, the app works for the share.
// On Windows it raises the CPU and GPU priority of the app and its webview and keeps the display
// awake; while a whole screen is shared on a Windows build that captures screens by duplicating
// the desktop, it also keeps a 2 px see-through window on every screen so the system keeps
// composing them and the capture does not freeze under a full screen game. Other systems keep
// only the count.

use std::collections::BTreeMap;

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use windows::build as windows_build;

// Windows builds from this one capture screens through Windows.Graphics.Capture, which needs no
// guard window.
pub const WGC_SCREEN_BUILD: u32 = 26100;

// Whether a screen capture on Windows build `build` needs the guard; an unknown build does.
pub fn guard_needed(build: Option<u32>) -> bool {
    build.is_none_or(|build| build < WGC_SCREEN_BUILD)
}

// What the running shares ask of the app.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Want {
    pub priority: bool,
    pub guard: bool,
}

// The shares running now, each with whether it captures a whole screen.
#[derive(Default)]
pub struct Holds {
    next: u32,
    held: BTreeMap<u32, bool>,
}

impl Holds {
    pub fn hold(&mut self, screen: bool) -> u32 {
        self.next = self.next.checked_add(1).unwrap_or(1);
        self.held.insert(self.next, screen);
        self.next
    }

    pub fn release(&mut self, id: u32) -> bool {
        self.held.remove(&id).is_some()
    }

    pub fn clear(&mut self) {
        self.held.clear();
    }

    pub fn want(&self) -> Want {
        Want {
            priority: !self.held.is_empty(),
            guard: self.held.values().any(|screen| *screen),
        }
    }
}

#[cfg(not(windows))]
#[derive(Default)]
struct Worker;

#[cfg(not(windows))]
impl Worker {
    fn set(&mut self, _: Want) {}
}

#[cfg(windows)]
use windows::Worker;

// The shares of the app's window and what they ask of the system.
#[derive(Default)]
pub struct Streaming {
    holds: Holds,
    applied: Want,
    worker: Worker,
}

impl Streaming {
    pub fn hold(&mut self, screen: bool) -> u32 {
        let id = self.holds.hold(screen);
        self.apply();
        id
    }

    pub fn release(&mut self, id: u32) {
        if self.holds.release(id) {
            self.apply();
        }
    }

    // The page went away: its shares with it.
    pub fn reset(&mut self) {
        self.holds.clear();
        self.apply();
    }

    fn apply(&mut self) {
        let want = self.holds.want();
        if want != self.applied {
            self.worker.set(want);
            self.applied = want;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_works_for_its_shares_while_any_runs_and_guards_while_a_screen_is_shared() {
        let mut holds = Holds::default();
        assert_eq!(holds.want(), Want::default());
        let window = holds.hold(false);
        assert_eq!(
            holds.want(),
            Want {
                priority: true,
                guard: false
            }
        );
        let screen = holds.hold(true);
        assert_ne!(window, screen);
        assert_eq!(
            holds.want(),
            Want {
                priority: true,
                guard: true
            }
        );
        assert!(holds.release(screen));
        assert!(!holds.release(screen));
        assert_eq!(
            holds.want(),
            Want {
                priority: true,
                guard: false
            }
        );
        holds.hold(true);
        holds.clear();
        assert_eq!(holds.want(), Want::default());
        assert!(!holds.release(window));
    }

    #[test]
    fn ids_stay_apart_past_the_largest() {
        let mut holds = Holds {
            next: u32::MAX,
            held: BTreeMap::new(),
        };
        assert_eq!(holds.hold(false), 1);
        assert_eq!(holds.hold(false), 2);
    }

    #[test]
    fn the_guard_is_for_builds_that_duplicate_the_desktop() {
        assert!(guard_needed(Some(22631)));
        assert!(guard_needed(Some(WGC_SCREEN_BUILD - 1)));
        assert!(!guard_needed(Some(WGC_SCREEN_BUILD)));
        assert!(!guard_needed(Some(27000)));
        assert!(guard_needed(None));
    }

    #[test]
    fn a_reset_ends_every_share_of_the_page() {
        let mut streaming = Streaming::default();
        let first = streaming.hold(true);
        streaming.hold(false);
        streaming.reset();
        assert_eq!(streaming.applied, Want::default());
        streaming.release(first);
        assert_eq!(streaming.applied, Want::default());
    }
}
