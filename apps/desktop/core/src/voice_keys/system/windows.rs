// The worker belongs to one active call. Hook procedures look up only its configured physical
// bindings and modifiers, pass input through, and leave IPC to the message loop.
use super::{Availability, CallInputs, Event, Shortcut, Sink, Stop, forward, matcher};
use crate::voice_keys::{Hit, Input, Matcher, scan_code};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    ptr::{null, null_mut},
    time::{Duration, Instant, SystemTime},
};
use windows_sys::Win32::{
    Foundation::{LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, RemoteDesktop::*},
    UI::{
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, MAPVK_VSC_TO_VK_EX, MapVirtualKeyW, VK_MBUTTON, VK_XBUTTON1,
            VK_XBUTTON2,
        },
        WindowsAndMessaging::*,
    },
};

pub(super) fn availability(_: bool) -> Availability {
    Availability::Ready
}

struct Hook(HHOOK);
impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
    }
}
fn hook(which: WINDOWS_HOOK_ID, cb: HOOKPROC) -> Result<Hook, Availability> {
    let handle = unsafe { SetWindowsHookExW(which, cb, GetModuleHandleW(null()), 0) };
    if handle.is_null() {
        Err(Availability::Focused)
    } else {
        Ok(Hook(handle))
    }
}

struct State {
    inputs: CallInputs,
    matcher: Matcher,
    held: BTreeSet<u16>,
    hits: Vec<Hit>,
}
const MOUSE: u16 = 0xf000;
const BUTTONS: [(u8, u16); 3] = [(1, VK_MBUTTON), (3, VK_XBUTTON1), (4, VK_XBUTTON2)];

impl State {
    fn record(&mut self, code: u16, down: bool, input: Input<'static>) {
        if down {
            self.held.insert(code);
        } else {
            self.held.remove(&code);
        }
        self.hits.extend(self.matcher.feed(input));
    }

    // Windows can silently remove a timed-out hook. Check only this call's keys and buttons.
    // Baseline a key already held on install/resume, so a fresh physical press is required.
    fn reconcile(&mut self, baseline: bool) -> bool {
        let mut states: Vec<_> = self
            .inputs
            .keys
            .iter()
            .filter_map(|(code, name)| {
                let vk = unsafe { MapVirtualKeyW(u32::from(*code), MAPVK_VSC_TO_VK_EX) };
                (vk != 0).then_some((
                    *code,
                    vk as i32,
                    Input::Key {
                        code: name,
                        down: true,
                    },
                ))
            })
            .collect();
        states.extend(BUTTONS.iter().filter_map(|(button, vk)| {
            self.inputs
                .button(*button, true)
                .map(|input| (MOUSE + u16::from(*button), i32::from(*vk), input))
        }));
        let mut initial = Vec::new();
        for (code, vk, press) in states {
            let down = unsafe { GetAsyncKeyState(vk) } < 0;
            if baseline {
                if down {
                    self.held.insert(code);
                    initial.push(press);
                }
            } else if down != self.held.contains(&code) {
                return false;
            }
        }
        if baseline {
            self.matcher.prime(initial);
        }
        self.hits.clear();
        true
    }
}

thread_local! { static CALL: RefCell<Option<State>> = const { RefCell::new(None) }; }

unsafe extern "system" fn keyboard(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let e = unsafe { &*(l as *const KBDLLHOOKSTRUCT) };
        let down = matches!(w as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
        let code = e.scanCode as u16
            | if e.flags & LLKHF_EXTENDED != 0 {
                0xe000
            } else {
                0
            };
        CALL.with_borrow_mut(|call| {
            if let Some(call) = call
                && let Some(input) = call.inputs.key(code, down)
            {
                call.record(code, down, input);
            }
        });
    }
    unsafe { CallNextHookEx(null_mut(), n, w, l) }
}

unsafe extern "system" fn mouse(n: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if n == HC_ACTION as i32 {
        let button = match w as u32 {
            WM_MBUTTONDOWN | WM_MBUTTONUP => Some(1),
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                match (unsafe { (*(l as *const MSLLHOOKSTRUCT)).mouseData } >> 16) as u16 {
                    1 => Some(3),
                    2 => Some(4),
                    _ => None,
                }
            }
            _ => None,
        };
        if let Some(button) = button {
            let down = matches!(w as u32, WM_MBUTTONDOWN | WM_XBUTTONDOWN);
            CALL.with_borrow_mut(|call| {
                if let Some(call) = call
                    && let Some(input) = call.inputs.button(button, down)
                {
                    call.record(MOUSE + u16::from(button), down, input);
                }
            });
        }
    }
    unsafe { CallNextHookEx(null_mut(), n, w, l) }
}

fn interactive() -> bool {
    let mut raw = null_mut();
    let mut bytes = 0;
    let ok = unsafe {
        WTSQuerySessionInformationW(
            WTS_CURRENT_SERVER_HANDLE,
            WTS_CURRENT_SESSION,
            WTSSessionInfoEx,
            &mut raw,
            &mut bytes,
        )
    };
    if ok == 0 || raw.is_null() {
        return false;
    }
    let active = if bytes as usize >= size_of::<WTSINFOEXW>() {
        let info = unsafe { &*raw.cast::<WTSINFOEXW>() };
        info.Level == 1
            && unsafe {
                info.Data.WTSInfoExLevel1.SessionState == WTSActive
                    && info.Data.WTSInfoExLevel1.SessionFlags == WTS_SESSIONSTATE_UNLOCK as i32
            }
    } else {
        false
    };
    unsafe {
        WTSFreeMemory(raw.cast());
    }
    active
}

pub(super) fn run(
    shortcuts: Vec<Shortcut>,
    _: bool,
    _: bool,
    stop: &Stop,
    sink: &Sink,
) -> Result<(), Availability> {
    let install = || -> Result<Vec<Hook>, Availability> {
        let inputs = CallInputs::new(
            &shortcuts,
            [false, true].into_iter().flat_map(|extended| {
                (1..=127).filter_map(move |n| {
                    scan_code(n, extended).map(|name| (n | if extended { 0xe000 } else { 0 }, name))
                })
            }),
        );
        let mut hooks = Vec::new();
        if !inputs.keys.is_empty() {
            hooks.push(hook(WH_KEYBOARD_LL, Some(keyboard))?);
        }
        if inputs.buttons.iter().any(|on| *on) {
            hooks.push(hook(WH_MOUSE_LL, Some(mouse))?);
        }
        let mut state = State {
            inputs,
            matcher: matcher(&shortcuts),
            held: BTreeSet::new(),
            hits: Vec::new(),
        };
        state.reconcile(true);
        CALL.set(Some(state));
        Ok(hooks)
    };
    let interval = Duration::from_millis(150);
    let mut last = Instant::now();
    let mut previous = SystemTime::now();
    let mut hooks = Vec::new();
    let mut check = true;
    let mut message = MSG::default();
    while !stop.is_closed() {
        if check || last.elapsed() >= interval {
            let resumed = previous
                .elapsed()
                .map_or(true, |d| d > Duration::from_secs(2));
            previous = SystemTime::now();
            let unlocked = interactive();
            let healthy = !resumed
                && unlocked
                && CALL.with_borrow_mut(|s| s.as_mut().is_some_and(|s| s.reconcile(false)));
            if !healthy && !hooks.is_empty() {
                hooks.clear();
                CALL.set(None);
                sink(Event::Release);
            }
            if hooks.is_empty() && unlocked {
                hooks = install()?;
                sink(Event::Status {
                    state: Availability::Ready,
                });
            }
            last = Instant::now();
            check = false;
        }
        unsafe {
            MsgWaitForMultipleObjects(0, null(), 0, 100, QS_ALLINPUT);
        }
        while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            if message.message == WM_QUIT {
                return Ok(());
            }
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        CALL.with_borrow_mut(|state| {
            if let Some(state) = state {
                forward(sink, std::mem::take(&mut state.hits));
            }
        });
    }
    CALL.set(None);
    Ok(())
}
