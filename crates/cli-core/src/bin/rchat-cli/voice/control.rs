//! The foreground process owns both devices and an exclusive per-folder
//! lock. Other terminals can request a small set of controls. A fresh nonce
//! prevents a delayed command affecting the next call.
use super::{Action, Exit, Options, Result, Target, name};
use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags},
    execute, terminal,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::Path,
    time::{Duration, Instant, SystemTime},
};
use tempfile::NamedTempFile;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Operation {
    Mute,
    Deafen,
    Ptt,
    Leave,
    Hangup,
}

impl Operation {
    pub fn from_action(action: &Action) -> Option<Self> {
        Some(match action {
            Action::MuteMic => Self::Mute,
            Action::Deafen => Self::Deafen,
            Action::Ptt => Self::Ptt,
            Action::Leave { .. } => Self::Leave,
            Action::Hangup { .. } => Self::Hangup,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Intent {
    Stay,
    Leave,
    Answer,
    Hand,
    StepDown,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Controls {
    pub muted: bool,
    pub deafened: bool,
    pub ptt: bool,
    pub listen_only: bool,
    talking: bool,
    blocked: bool,
}

impl Controls {
    pub fn new(options: &Options) -> Self {
        Self {
            muted: options.muted || options.listen_only,
            ptt: options.ptt && !options.listen_only,
            listen_only: options.listen_only,
            ..Self::default()
        }
    }

    pub fn mic(&self) -> bool {
        !self.listen_only
            && !self.blocked
            && !self.muted
            && !self.deafened
            && (!self.ptt || self.talking)
    }

    pub fn block(&mut self, blocked: bool) {
        self.blocked = blocked;
        if blocked {
            self.muted = true;
            self.talking = false;
        }
    }

    pub fn apply(&mut self, op: Operation) -> bool {
        match op {
            Operation::Leave | Operation::Hangup => return true,
            Operation::Mute | Operation::Ptt if self.listen_only => return false,
            Operation::Mute if !self.blocked && !self.deafened => self.muted = !self.muted,
            Operation::Deafen => self.deafened = !self.deafened,
            Operation::Ptt => {
                self.ptt = !self.ptt;
                // Leaving push to talk never opens the mic.
                self.muted = !self.ptt || self.blocked;
            }
            _ => (),
        }
        self.talking = false;
        false
    }

    fn key(&mut self, key: KeyEvent, release: bool) -> Intent {
        // A modifier may have changed since Space was pressed.
        if key.kind == KeyEventKind::Release && key.code == KeyCode::Char(' ') && release {
            self.talking = false;
            return Intent::Stay;
        }
        if key.kind != KeyEventKind::Press {
            return Intent::Stay;
        }
        if matches!(key.code, KeyCode::Char('c' | 'C'))
            && key.modifiers.contains(KeyModifiers::CONTROL)
        {
            return Intent::Leave;
        }
        if !KeyModifiers::SHIFT.contains(key.modifiers) {
            return Intent::Stay;
        }
        if self.ptt && key.code == KeyCode::Char(' ') {
            if !self.blocked && !self.deafened && !self.muted {
                self.talking = release || !self.talking;
            }
            return Intent::Stay;
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q' | 'Q') => return Intent::Leave,
            KeyCode::Char('y' | 'Y') => return Intent::Answer,
            KeyCode::Char('h' | 'H') => return Intent::Hand,
            KeyCode::Char('s' | 'S') => return Intent::StepDown,
            KeyCode::Char('m' | 'M') => self.apply(Operation::Mute),
            KeyCode::Char('d' | 'D') => self.apply(Operation::Deafen),
            KeyCode::Char('p' | 'P') => self.apply(Operation::Ptt),
            _ => false,
        };
        Intent::Stay
    }
}

pub(super) fn foreground() -> bool {
    if !crate::interactive() {
        return false;
    }
    #[cfg(unix)]
    {
        let group = rustix::process::getpgrp();
        if rustix::termios::tcgetpgrp(io::stdin()) != Ok(group)
            || rustix::termios::tcgetpgrp(io::stderr()) != Ok(group)
        {
            return false;
        }
    }
    true
}

pub(super) struct Terminal {
    release: bool,
    last: Instant,
    idle: Duration,
    warned: bool,
}

impl Terminal {
    pub fn open(minutes: u16) -> Result<Self> {
        if !foreground() {
            return Err(Exit::Refused);
        }
        terminal::enable_raw_mode().map_err(|_| Exit::Error)?;
        let mut term = Self {
            release: false,
            last: Instant::now(),
            idle: Duration::from_secs(u64::from(minutes) * 60),
            warned: false,
        };
        if terminal::supports_keyboard_enhancement().unwrap_or(false) {
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES;
            term.release =
                execute!(io::stderr(), event::PushKeyboardEnhancementFlags(flags)).is_ok();
        }
        execute!(
            io::stderr(),
            event::EnableFocusChange,
            event::EnableBracketedPaste
        )
        .map_err(|_| Exit::Error)?;
        Ok(term)
    }

    pub fn show(
        &self,
        place: &str,
        account: &str,
        active: bool,
        state: Controls,
        stage: &str,
    ) -> Result<()> {
        let mode = if active { "In" } else { "Connecting to" };
        let mic = if state.listen_only {
            "disabled (listen only)"
        } else if state.blocked {
            "disabled by room"
        } else if active && state.mic() {
            "on"
        } else if state.mic() {
            "off until connected"
        } else {
            "off"
        };
        let listen = if state.deafened { "off" } else { "on" };
        let space = if !state.ptt || state.deafened || state.blocked {
            ""
        } else if state.muted {
            " Press M to enable push to talk."
        } else if self.release {
            " Hold Space to talk."
        } else {
            " Tap Space to toggle talking."
        };
        let controls = if state.listen_only {
            "D deafen"
        } else {
            "M mute, D deafen, P push to talk"
        };
        writeln!(io::stderr(), "{mode} {place} as {}. Mic {mic}. Sound {listen}.{space}{stage} {controls}, Q or Ctrl+C to leave.\r", name(account))
            .map_err(|_| Exit::Error)
    }

    pub fn poll(&mut self, state: &mut Controls) -> Result<Intent> {
        if !foreground() {
            return Ok(Intent::Leave);
        }
        let mut intent = Intent::Stay;
        for _ in 0..32 {
            if !event::poll(Duration::ZERO).map_err(|_| Exit::Error)? {
                break;
            }
            match event::read().map_err(|_| Exit::Error)? {
                Event::Key(key) => {
                    self.last = Instant::now();
                    self.warned = false;
                    match state.key(key, self.release) {
                        Intent::Leave => return Ok(Intent::Leave),
                        Intent::Stay => (),
                        stage => intent = stage,
                    }
                }
                Event::FocusLost => state.talking = false,
                _ => (),
            }
        }
        if self.idle.is_zero() {
            return Ok(intent);
        }
        let left = self.idle.saturating_sub(self.last.elapsed());
        if left.is_zero() {
            eprintln!("Leaving after inactivity.\r");
            return Ok(Intent::Leave);
        }
        if left <= Duration::from_secs(60) && !self.warned {
            eprintln!("Still there? Press any key to stay in the call.\r");
            self.warned = true;
        }
        Ok(intent)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = execute!(
            io::stderr(),
            event::DisableBracketedPaste,
            event::DisableFocusChange
        );
        if self.release {
            let _ = execute!(io::stderr(), event::PopKeyboardEnhancementFlags);
        }
        let _ = terminal::disable_raw_mode();
    }
}

const LOCK: &str = "voice.lock";
const STATE: &str = "voice.json";
const REQUEST: &str = "voice.request";

fn file(path: &Path, create: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(create).create(create);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let f = options.open(path)?;
    let m = f.metadata()?;
    if !m.is_file() || m.len() > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.uid() != rustix::process::geteuid().as_raw() || m.mode() & 0o077 != 0 || m.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(f)
}

fn read<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_reader(file(path, false).ok()?.take(4097)).ok()
}

fn write(root: &Path, path: &str, data: impl Serialize) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(root).map_err(|_| Exit::Error)?;
    serde_json::to_writer(&mut tmp, &data).map_err(|_| Exit::Error)?;
    if path == REQUEST {
        tmp.persist_noclobber(root.join(path))
            .map_err(|_| Exit::Busy)?;
    } else {
        tmp.persist(root.join(path)).map_err(|_| Exit::Error)?;
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct Snapshot {
    session: u64,
    receipt: Option<u64>,
    account: String,
    client: u32,
    channel_id: Option<i64>,
    dm_id: Option<i64>,
    #[serde(default)]
    p2p: bool,
    active: bool,
    mic: bool,
    #[serde(default)]
    listen_only: bool,
    deafened: bool,
    ptt: bool,
}

#[derive(Serialize, Deserialize)]
struct Request {
    sent: SystemTime,
    session: u64,
    receipt: u64,
    op: Operation,
}

pub(super) struct Owner<'a> {
    _lock: File,
    root: &'a Path,
    state: Snapshot,
}

fn nonce() -> Result<u64> {
    Ok(u64::from_le_bytes(
        rchat_crypto::random::array().map_err(|_| Exit::Error)?,
    ))
}

impl<'a> Owner<'a> {
    pub fn claim(root: &'a Path, account: String, target: &Target) -> Result<Self> {
        Self::claim_for(root, account, Some(target))
    }

    pub fn claim_peer(root: &'a Path, account: String) -> Result<Self> {
        Self::claim_for(root, account, None)
    }

    fn claim_for(root: &'a Path, account: String, target: Option<&Target>) -> Result<Self> {
        let lock = file(&root.join(LOCK), true).map_err(|_| Exit::Refused)?;
        lock.try_lock().map_err(|_| {
            eprintln!("A voice call already owns this data folder. Check voice status.");
            Exit::Busy
        })?;
        let _ = fs::remove_file(root.join(STATE));
        let _ = fs::remove_file(root.join(REQUEST));
        let (channel_id, dm_id) = target.map(Target::ids).unwrap_or_default();
        Ok(Self {
            _lock: lock,
            root,
            state: Snapshot {
                account,
                channel_id,
                dm_id,
                p2p: target.is_none(),
                session: nonce()?,
                receipt: None,
                client: std::process::id(),
                active: false,
                mic: false,
                listen_only: false,
                deafened: false,
                ptt: false,
            },
        })
    }

    pub fn publish(&mut self, active: bool, controls: Controls) -> Result<()> {
        self.state.active = active;
        self.state.mic = active && controls.mic();
        self.state.listen_only = controls.listen_only;
        self.state.deafened = controls.deafened;
        self.state.ptt = controls.ptt;
        write(self.root, STATE, &self.state)
    }

    pub fn pending(&mut self) -> Option<Operation> {
        let path = self.root.join(REQUEST);
        let request: Request = read(&path)?;
        let _ = fs::remove_file(path);
        // Never apply a delayed toggle after its requesting terminal has
        // timed out, including after suspending and resuming the machine.
        if request.session != self.state.session
            || Some(request.receipt) == self.state.receipt
            || !request
                .sent
                .elapsed()
                .is_ok_and(|age| age < Duration::from_millis(1500))
        {
            return None;
        }
        self.state.receipt = Some(request.receipt);
        Some(request.op)
    }
}

impl Drop for Owner<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.root.join(STATE));
        let _ = fs::remove_file(self.root.join(REQUEST));
    }
}

fn current(root: &Path) -> Option<Snapshot> {
    let lock = file(&root.join(LOCK), false).ok()?;
    matches!(lock.try_lock(), Err(TryLockError::WouldBlock)).then(|| read(&root.join(STATE)))?
}

pub(super) fn status(root: &Path, selected: Option<&str>) -> Option<Value> {
    let s = current(root).filter(|s| selected.is_none_or(|id| id == s.account))?;
    Some(
        json!({"client":s.client,"account":name(&s.account),"channel_id":s.channel_id,"dm_id":s.dm_id,
        "active":s.active,"p2p":s.p2p,"mic":s.mic,"listen_only":s.listen_only,"deafened":s.deafened,"ptt":s.ptt}),
    )
}

pub(super) async fn request(
    root: &Path,
    selected: Option<String>,
    op: Operation,
    yes: bool,
) -> Result<()> {
    let call = current(root).ok_or_else(|| {
        eprintln!("No foreground call in this data folder.");
        Exit::Missing
    })?;
    if selected.is_some_and(|account| account != call.account)
        || (op == Operation::Leave && call.channel_id.is_none())
        || (op == Operation::Hangup && call.dm_id.is_none() && !call.p2p)
    {
        eprintln!("This control does not match the foreground call.");
        return Err(Exit::Refused);
    }
    if call.listen_only && matches!(op, Operation::Mute | Operation::Ptt) {
        eprintln!("This call is listen only. Leave and join again to use the microphone.");
        return Err(Exit::Refused);
    }
    let ending = matches!(op, Operation::Leave | Operation::Hangup);
    if ending && !yes {
        let target = match op {
            Operation::Leave => format!("channel {}", call.channel_id.ok_or(Exit::Refused)?),
            Operation::Hangup if call.p2p => "the P2P call".to_owned(),
            Operation::Hangup => format!("DM {}", call.dm_id.ok_or(Exit::Refused)?),
            _ => unreachable!(),
        };
        let answer = crate::input(&format!("Leave {target} as {}? [y/N]", name(&call.account)))?;
        if !answer.eq_ignore_ascii_case("y") && !answer.eq_ignore_ascii_case("yes") {
            return Err(Exit::Cancelled);
        }
    }
    let receipt = nonce()?;
    write(
        root,
        REQUEST,
        Request {
            sent: SystemTime::now(),
            receipt,
            session: call.session,
            op,
        },
    )?;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        match current(root) {
            Some(snapshot) if snapshot.session == call.session => {
                if snapshot.receipt == Some(receipt) {
                    eprintln!(
                        "As {}. Mic {}. Sound {}.",
                        name(&call.account),
                        if snapshot.mic { "on" } else { "off" },
                        if snapshot.deafened { "off" } else { "on" }
                    );
                    return Ok(());
                }
            }
            _ if ending => return Ok(()),
            _ => break,
        }
    }
    eprintln!("No confirmation. Check voice status before trying again.");
    Err(Exit::UnknownOutcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn space(kind: KeyEventKind) -> KeyEvent {
        KeyEvent::new_with_kind(KeyCode::Char(' '), KeyModifiers::NONE, kind)
    }

    #[test]
    fn listen_only_ignores_talk_keys_after_room_and_sound_changes() {
        let mut controls = Controls::new(&Options {
            listen_only: true,
            ..Default::default()
        });
        for blocked in [true, false] {
            controls.block(blocked);
            for c in ['m', 'p', ' ', 'd', 'd', 'm', 'p', ' '] {
                let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
                assert_eq!(controls.key(key, false), Intent::Stay);
                assert!(!controls.mic() && !controls.ptt);
            }
        }
    }

    #[test]
    fn answer_and_stage_shortcuts_ignore_repeats_releases_and_control_keys() {
        let mut controls = Controls::default();
        for (c, expected) in [
            ('Y', Intent::Answer),
            ('H', Intent::Hand),
            ('s', Intent::StepDown),
        ] {
            let key = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            assert_eq!(controls.key(key, true), expected);
            for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
                assert_eq!(controls.key(KeyEvent { kind, ..key }, true), Intent::Stay);
            }
            assert_eq!(
                controls.key(KeyEvent::new(key.code, KeyModifiers::CONTROL), false),
                Intent::Stay
            );
        }
    }

    #[test]
    fn old_or_wrong_session_commands_cannot_toggle_capture() {
        let dir = tempfile::tempdir().unwrap();
        let dm = Target::Dm {
            id: 9,
            peer: "bob".into(),
        };
        let mut owner = Owner::claim(dir.path(), "alice@site.example".into(), &dm).unwrap();
        for (session, sent) in [
            (owner.state.session, SystemTime::UNIX_EPOCH),
            (owner.state.session.wrapping_add(1), SystemTime::now()),
        ] {
            write(
                dir.path(),
                REQUEST,
                Request {
                    session,
                    sent,
                    receipt: 1,
                    op: Operation::Mute,
                },
            )
            .unwrap();
            assert!(owner.pending().is_none());
        }
    }

    #[test]
    fn push_to_talk_uses_release_or_a_press_toggle() {
        for release in [true, false] {
            let mut controls = Controls::new(&Options {
                ptt: true,
                ..Default::default()
            });
            assert!(!controls.mic());
            controls.key(space(KeyEventKind::Press), release);
            assert!(controls.mic());
            controls.key(space(KeyEventKind::Repeat), release);
            assert!(controls.mic());
            controls.key(
                space(if release {
                    KeyEventKind::Release
                } else {
                    KeyEventKind::Press
                }),
                release,
            );
            assert!(!controls.mic());
            controls.apply(Operation::Ptt);
            assert!(!controls.mic());
        }
    }

    #[test]
    fn holding_a_modifier_at_space_release_still_closes_the_mic() {
        let mut controls = Controls::new(&Options {
            ptt: true,
            ..Default::default()
        });
        controls.key(space(KeyEventKind::Press), true);
        assert!(controls.mic());
        controls.key(
            KeyEvent {
                modifiers: KeyModifiers::ALT,
                ..space(KeyEventKind::Release)
            },
            true,
        );
        assert!(!controls.mic());
        controls.key(
            KeyEvent {
                modifiers: KeyModifiers::ALT,
                ..space(KeyEventKind::Press)
            },
            true,
        );
        assert!(!controls.mic());
    }

    #[test]
    fn deafen_preserves_mute_and_room_permission_never_automatically_unmutes() {
        let mut controls = Controls::default();
        assert!(controls.mic());
        controls.apply(Operation::Mute);
        controls.apply(Operation::Deafen);
        controls.apply(Operation::Mute);
        controls.apply(Operation::Deafen);
        assert!(!controls.mic());
        controls.apply(Operation::Mute);
        assert!(controls.mic());
        controls.block(true);
        controls.apply(Operation::Mute);
        assert!(!controls.mic());
        controls.block(false);
        assert!(!controls.mic());
        assert_eq!(
            controls.key(
                KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL),
                false
            ),
            Intent::Leave
        );
    }
}
