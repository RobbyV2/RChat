use super::{Availability, Event, LoginSession, Shortcut, Sink, Stop, inputs, wait};
use crate::voice_keys::{
    Input,
    system::{CallInputs, forward, matcher},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::CString,
    fs::{self, File, OpenOptions},
    io,
    os::{
        fd::AsRawFd,
        unix::{ffi::OsStrExt, fs::OpenOptionsExt},
    },
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

const MOUSE: [(u16, u8); 5] = [(0x112, 1), (0x113, 3), (0x116, 3), (0x114, 4), (0x115, 4)];
const EV_KEY: u32 = 1;
// Linux evdev bitmaps are arrays of the calling architecture's unsigned long.
const WORD_BITS: usize = usize::BITS as usize;
const KEY_WORDS: usize = 768 / WORD_BITS;
type KeyMask = [usize; KEY_WORDS];

#[repr(C)]
struct EventMask {
    kind: u32,
    len: u32,
    bits: u64,
}
nix::ioctl_write_ptr!(set_mask, b'E', 0x93, EventMask);
nix::ioctl_read!(key_capabilities, b'E', 0x21, KeyMask);
nix::ioctl_read!(key_state, b'E', 0x18, KeyMask);

struct Device {
    file: File,
    // Only the allowlisted keys can set a bit in this descriptor's kernel queue.
    held: BTreeSet<u16>,
}

fn paths() -> impl Iterator<Item = PathBuf> {
    fs::read_dir("/dev/input")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|e| {
            e.file_name().to_str().is_some_and(|name| {
                name.strip_prefix("event")
                    .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_digit()))
            })
        })
        .map(|e| e.path())
}

pub(super) fn available() -> bool {
    paths().any(|p| {
        CString::new(p.as_os_str().as_bytes()).is_ok_and(|name| unsafe {
            libc::faccessat(libc::AT_FDCWD, name.as_ptr(), libc::R_OK, libc::AT_EACCESS) == 0
        })
    })
}

fn mask(file: &File, kind: u32, bits: &[usize]) -> io::Result<()> {
    let mask = EventMask {
        kind,
        len: size_of_val(bits) as u32,
        bits: bits.as_ptr() as usize as u64,
    };
    // EVIOCSMASK copies bits synchronously. It only filters this open file description.
    unsafe { set_mask(file.as_raw_fd(), &mask) }?;
    Ok(())
}

fn contains(bits: &KeyMask, code: u16) -> bool {
    bits.get(usize::from(code) / WORD_BITS)
        .is_some_and(|word| word & (1 << (usize::from(code) % WORD_BITS)) != 0)
}

fn input(inputs: &CallInputs, code: u16, down: bool) -> Option<Input<'static>> {
    inputs.key(code, down).or_else(|| {
        MOUSE
            .iter()
            .find(|(n, _)| *n == code)
            .and_then(|(_, b)| inputs.button(*b, down))
    })
}

fn selected(inputs: &CallInputs) -> KeyMask {
    let mut bits = [0; KEY_WORDS];
    for code in inputs.keys.keys().copied().chain(
        MOUSE
            .iter()
            .filter_map(|(code, b)| inputs.buttons[*b as usize].then_some(*code)),
    ) {
        bits[usize::from(code) / WORD_BITS] |= 1 << (usize::from(code) % WORD_BITS);
    }
    bits
}

fn open(path: &Path, bits: &KeyMask) -> io::Result<Device> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC | libc::O_NOFOLLOW)
        .open(path)?;
    mask(&file, 0, &[1 << EV_KEY])?;
    mask(&file, EV_KEY, bits)?;
    let mut caps = [0; KEY_WORDS];
    unsafe { key_capabilities(file.as_raw_fd(), &mut caps) }?;
    if !bits.iter().zip(caps).any(|(a, b)| a & b != 0) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // EVIOCGKEY also flushes pending key events from before the masks took effect.
    let mut state = [0; KEY_WORDS];
    unsafe { key_state(file.as_raw_fd(), &mut state) }?;
    let held = (0..768)
        .filter(|code| contains(bits, *code) && contains(&state, *code))
        .collect();
    Ok(Device { file, held })
}

// One nonblocking read from a descriptor the kernel has already filtered.
fn receive(device: &Device, bits: &KeyMask) -> io::Result<Vec<(u16, bool)>> {
    let mut events = [unsafe { std::mem::zeroed::<libc::input_event>() }; 32];
    let count = unsafe {
        libc::read(
            device.file.as_raw_fd(),
            events.as_mut_ptr().cast(),
            size_of_val(&events),
        )
    };
    if count <= 0 {
        return Err(if count == 0 {
            io::ErrorKind::UnexpectedEof.into()
        } else {
            io::Error::last_os_error()
        });
    }
    let mut changes = Vec::new();
    for e in &events[..count as usize / size_of::<libc::input_event>()] {
        if e.type_ == 0 && e.code == 3 {
            return Err(io::Error::other("Input device lost its key state"));
        }
        if u32::from(e.type_) == EV_KEY && matches!(e.value, 0 | 1) && contains(bits, e.code) {
            changes.push((e.code, e.value == 1));
        }
    }
    Ok(changes)
}

pub(super) fn run(shortcuts: &[Shortcut], stop: &Stop, sink: &Sink) -> Result<(), Availability> {
    let login = LoginSession::new().ok_or(Availability::Focused)?;
    let inputs = inputs(shortcuts);
    let bits = selected(&inputs);
    let mut devices: BTreeMap<PathBuf, Device> = BTreeMap::new();
    let mut holds = BTreeMap::<u16, usize>::new();
    let mut keys = matcher(shortcuts);
    let mut next_scan = Instant::now();
    let mut ready = None;
    let mut previous = SystemTime::now();
    while !stop.is_closed() {
        let resumed = previous
            .elapsed()
            .map_or(true, |d| d > Duration::from_secs(2));
        previous = SystemTime::now();
        if resumed || !login.active() {
            devices.clear();
            holds.clear();
            keys.release_all();
            if ready == Some(true) {
                sink(Event::Release);
                ready = None;
            }
            next_scan = Instant::now();
            wait(stop, Duration::from_millis(150));
            continue;
        }
        if Instant::now() >= next_scan {
            let mut had_held = false;
            for path in paths() {
                if !devices.contains_key(&path)
                    && let Ok(d) = open(&path, &bits)
                {
                    for code in &d.held {
                        *holds.entry(*code).or_default() += 1;
                    }
                    had_held |= !d.held.is_empty();
                    devices.insert(path, d);
                }
            }
            if had_held {
                sink(Event::Release);
                keys.prime(
                    holds
                        .iter()
                        .filter(|(_, n)| **n > 0)
                        .filter_map(|(code, _)| input(&inputs, *code, true)),
                );
            }
            next_scan = Instant::now() + Duration::from_secs(2);
            let connected = !devices.is_empty();
            if ready != Some(connected) {
                sink(Event::Status {
                    state: if connected {
                        Availability::Ready
                    } else {
                        Availability::Focused
                    },
                });
            }
            ready = Some(connected);
        }
        let mut fds: Vec<_> = devices
            .values()
            .map(|d| libc::pollfd {
                fd: d.file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if fds.is_empty() {
            wait(stop, Duration::from_millis(150));
            continue;
        }
        let n = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 150) };
        if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return Err(Availability::Focused);
        }
        if n <= 0 || stop.is_closed() || !login.active() {
            continue;
        }
        let mut lost = false;
        for ((_, device), fd) in devices.iter_mut().zip(fds).filter(|(_, f)| f.revents != 0) {
            if fd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
                lost = true;
                break;
            }
            let changes = match receive(device, &bits) {
                Ok(events) => events,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => {
                    lost = true;
                    break;
                }
            };
            for (code, down) in changes {
                let count = holds.entry(code).or_default();
                if down {
                    if !device.held.insert(code) {
                        continue;
                    }
                    *count += 1;
                    if *count > 1 {
                        continue;
                    }
                } else {
                    if !device.held.remove(&code) {
                        continue;
                    }
                    *count -= 1;
                    if *count > 0 {
                        continue;
                    }
                }
                if let Some(input) = input(&inputs, code, down) {
                    forward(sink, keys.feed(input));
                }
            }
        }
        if lost {
            devices.clear();
            holds.clear();
            keys.release_all();
            sink(Event::Release);
            next_scan = Instant::now();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice_keys::{Bind, system::Action};

    #[test]
    fn the_kernel_mask_uses_native_words_and_only_the_selected_keys_and_buttons() {
        let picks = [Shortcut {
            action: Action::Talk,
            bind: Bind::Mouse { button: 3 },
        }];
        let bits = selected(&inputs(&picks));
        assert_eq!(size_of_val(&bits), 96);
        assert_eq!(bits.iter().map(|w| w.count_ones()).sum::<u32>(), 2);
        assert!(contains(&bits, 0x113));
        assert!(contains(&bits, 0x116));
        assert!(!contains(&bits, 30));
        assert!(!contains(&bits, u16::MAX));
    }
}
