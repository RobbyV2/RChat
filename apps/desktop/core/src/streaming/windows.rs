// One thread holds what the shares ask of Windows: the display kept awake, the raised priorities
// (put back when the last share ends) and the guard windows, which belong to the thread that made
// them and live on its message loop.
use super::{Want, guard_needed};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
    sync::mpsc::{self, Receiver, Sender, TryRecvError},
    thread::JoinHandle,
    time::{Duration, Instant},
};
use windows_sys::{
    Wdk::{
        Graphics::Direct3D::{
            D3DKMT_SCHEDULINGPRIORITYCLASS, D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
            D3DKMTGetProcessSchedulingPriorityClass, D3DKMTSetProcessSchedulingPriorityClass,
        },
        System::SystemServices::RtlGetVersion,
    },
    Win32::{
        Foundation::{CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, RECT},
        Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR},
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            LibraryLoader::GetModuleHandleW,
            Power::{
                ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
            },
            SystemInformation::OSVERSIONINFOW,
            Threading::{
                ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass,
                IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess,
                PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, SetPriorityClass,
            },
        },
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, LWA_ALPHA, MSG,
            MsgWaitForMultipleObjects, PM_REMOVE, PeekMessageW, QS_ALLINPUT, RegisterClassW,
            SW_SHOWNOACTIVATE, SetLayeredWindowAttributes, SetWindowDisplayAffinity, ShowWindow,
            TranslateMessage, WDA_EXCLUDEFROMCAPTURE, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
    w,
};

// How often new processes of the webview get the raised priority.
const REFRESH: Duration = Duration::from_secs(20);
// The guard window's side, in pixels.
const GUARD: i32 = 2;

#[derive(Default)]
pub(super) struct Worker {
    running: Option<(Sender<Want>, JoinHandle<()>)>,
}

impl Worker {
    pub(super) fn set(&mut self, want: Want) {
        if !want.priority {
            self.stop();
            return;
        }
        let want = Want {
            guard: want.guard && guard_needed(build()),
            ..want
        };
        if let Some((tell, _)) = &self.running
            && tell.send(want).is_ok()
        {
            return;
        }
        self.stop();
        let (tell, heard) = mpsc::channel();
        if let Ok(thread) = std::thread::Builder::new()
            .name("rchat-streaming".into())
            .spawn(move || run(want, &heard))
        {
            self.running = Some((tell, thread));
        }
    }

    fn stop(&mut self) {
        if let Some((tell, thread)) = self.running.take() {
            drop(tell);
            let _ = thread.join();
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn build() -> Option<u32> {
    let mut info: OSVERSIONINFOW = unsafe { zeroed() };
    info.dwOSVersionInfoSize = size_of::<OSVERSIONINFOW>() as u32;
    (unsafe { RtlGetVersion(&mut info) } >= 0).then_some(info.dwBuildNumber)
}

fn run(mut want: Want, heard: &Receiver<Want>) {
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED);
    }
    let mut raised = Raised::default();
    let mut guards = Guards::default();
    let mut refreshed: Option<Instant> = None;
    let mut message: MSG = unsafe { zeroed() };
    'run: loop {
        loop {
            match heard.try_recv() {
                Ok(next) => want = next,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break 'run,
            }
        }
        guards.set(want.guard);
        if refreshed.is_none_or(|at| at.elapsed() >= REFRESH) {
            raised.refresh();
            refreshed = Some(Instant::now());
        }
        unsafe {
            MsgWaitForMultipleObjects(0, null(), 0, 100, QS_ALLINPUT);
        }
        while unsafe { PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) } != 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    guards.set(false);
    raised.restore();
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS);
    }
}

// This process and every process it started, the webview's among them.
fn family() -> BTreeSet<u32> {
    let mut parents = BTreeMap::<u32, Vec<u32>>::new();
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot != INVALID_HANDLE_VALUE && !snapshot.is_null() {
        let mut entry: PROCESSENTRY32W = unsafe { zeroed() };
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut more = unsafe { Process32FirstW(snapshot, &mut entry) } != 0;
        while more {
            parents
                .entry(entry.th32ParentProcessID)
                .or_default()
                .push(entry.th32ProcessID);
            more = unsafe { Process32NextW(snapshot, &mut entry) } != 0;
        }
        unsafe {
            CloseHandle(snapshot);
        }
    }
    let mut found = BTreeSet::from([std::process::id()]);
    let mut next = vec![std::process::id()];
    while let Some(parent) = next.pop() {
        for child in parents.get(&parent).into_iter().flatten() {
            if *child != 0 && found.insert(*child) {
                next.push(*child);
            }
        }
    }
    found
}

fn with_process(pid: u32, act: impl FnOnce(HANDLE)) {
    let process = unsafe {
        OpenProcess(
            PROCESS_SET_INFORMATION | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if process.is_null() {
        return;
    }
    act(process);
    unsafe {
        CloseHandle(process);
    }
}

// Where a CPU priority class stands, lowest first.
fn rank(class: u32) -> u8 {
    match class {
        IDLE_PRIORITY_CLASS => 0,
        BELOW_NORMAL_PRIORITY_CLASS => 1,
        NORMAL_PRIORITY_CLASS => 2,
        ABOVE_NORMAL_PRIORITY_CLASS => 3,
        _ => 4,
    }
}

// The priorities this thread raised, with what each was before.
#[derive(Default)]
struct Raised {
    cpu: BTreeMap<u32, u32>,
    gpu: BTreeMap<u32, D3DKMT_SCHEDULINGPRIORITYCLASS>,
}

impl Raised {
    fn refresh(&mut self) {
        for pid in family() {
            if self.cpu.contains_key(&pid) && self.gpu.contains_key(&pid) {
                continue;
            }
            with_process(pid, |process| {
                if let Entry::Vacant(slot) = self.cpu.entry(pid) {
                    let was = unsafe { GetPriorityClass(process) };
                    if was != 0
                        && rank(was) < rank(ABOVE_NORMAL_PRIORITY_CLASS)
                        && unsafe { SetPriorityClass(process, ABOVE_NORMAL_PRIORITY_CLASS) } != 0
                    {
                        slot.insert(was);
                    }
                }
                if let Entry::Vacant(slot) = self.gpu.entry(pid) {
                    let mut was = 0;
                    if unsafe { D3DKMTGetProcessSchedulingPriorityClass(process, &mut was) } >= 0
                        && was < D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH
                        && unsafe {
                            D3DKMTSetProcessSchedulingPriorityClass(
                                process,
                                D3DKMT_SCHEDULINGPRIORITYCLASS_HIGH,
                            )
                        } >= 0
                    {
                        slot.insert(was);
                    }
                }
            });
        }
    }

    // Puts back what was raised, for the processes that are still the app's.
    fn restore(&mut self) {
        let family = family();
        let cpu = std::mem::take(&mut self.cpu);
        let gpu = std::mem::take(&mut self.gpu);
        for pid in cpu
            .keys()
            .chain(gpu.keys())
            .copied()
            .collect::<BTreeSet<_>>()
        {
            if !family.contains(&pid) {
                continue;
            }
            with_process(pid, |process| unsafe {
                if let Some(was) = cpu.get(&pid) {
                    SetPriorityClass(process, *was);
                }
                if let Some(was) = gpu.get(&pid) {
                    D3DKMTSetProcessSchedulingPriorityClass(process, *was);
                }
            });
        }
    }
}

// A guard window at the bottom right corner of every screen while `on`.
#[derive(Default)]
struct Guards {
    on: bool,
    registered: bool,
    windows: Vec<HWND>,
}

unsafe extern "system" fn screen(_: HMONITOR, _: HDC, rect: *mut RECT, found: LPARAM) -> i32 {
    unsafe {
        (*(found as *mut Vec<RECT>)).push(*rect);
    }
    1
}

impl Guards {
    fn set(&mut self, on: bool) {
        if on == self.on {
            return;
        }
        self.on = on;
        if !on {
            for window in self.windows.drain(..) {
                unsafe {
                    DestroyWindow(window);
                }
            }
            return;
        }
        let class = w!("RChatCaptureGuard");
        let instance = unsafe { GetModuleHandleW(null()) };
        if !self.registered {
            let mut kind: WNDCLASSW = unsafe { zeroed() };
            kind.lpfnWndProc = Some(DefWindowProcW);
            kind.hInstance = instance;
            kind.lpszClassName = class;
            self.registered = unsafe { RegisterClassW(&kind) } != 0;
        }
        let mut screens = Vec::<RECT>::new();
        unsafe {
            EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(screen),
                &mut screens as *mut Vec<RECT> as LPARAM,
            );
        }
        for rect in screens {
            let window = unsafe {
                CreateWindowExW(
                    WS_EX_LAYERED
                        | WS_EX_TRANSPARENT
                        | WS_EX_TOOLWINDOW
                        | WS_EX_NOACTIVATE
                        | WS_EX_TOPMOST,
                    class,
                    null(),
                    WS_POPUP,
                    rect.right - GUARD,
                    rect.bottom - GUARD,
                    GUARD,
                    GUARD,
                    null_mut(),
                    null_mut(),
                    instance,
                    null(),
                )
            };
            if window.is_null() {
                continue;
            }
            unsafe {
                SetLayeredWindowAttributes(window, 0, 1, LWA_ALPHA);
                SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
                ShowWindow(window, SW_SHOWNOACTIVATE);
            }
            self.windows.push(window);
        }
    }
}
