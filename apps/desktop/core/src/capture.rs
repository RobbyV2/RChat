//! Software that captures the screen for a stream (OBS Studio, XSplit), told from the names of
//! the processes that run.

/// The process names of capture software, as `name_of` gives them.
const NAMES: [&str; 10] = [
    "obs",
    "obs.exe",
    "obs32.exe",
    "obs64.exe",
    "obs-studio",
    "obs-studio.exe",
    "xsplit",
    "xsplit.exe",
    "xsplit.core.exe",
    "xsplit.broadcaster.exe",
];

/// The name of a process as it is compared: the last part of a path, without quotes, lowercase.
fn name_of(process: &str) -> String {
    let bare = process.trim().trim_matches('"');
    bare.rsplit(['/', '\\'])
        .next()
        .unwrap_or(bare)
        .to_lowercase()
}

/// Whether the process `process` (a name or a path) is capture software.
pub fn is_capture(process: &str) -> bool {
    NAMES.contains(&name_of(process).as_str())
}

/// The names of the processes that run on this computer now.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn process_names() -> Vec<String> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut system = System::new();
    system.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    system
        .processes()
        .values()
        .map(|process| process.name().to_string_lossy().into_owned())
        .collect()
}

/// Whether capture software runs on this computer now.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn capture_running() -> bool {
    process_names().iter().any(|name| is_capture(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capture_software_is_told_by_its_name_on_every_system() {
        for name in [
            "obs",
            "OBS64.EXE",
            "obs-studio",
            r"C:\Program Files\obs-studio\bin\64bit\obs64.exe",
            "/usr/bin/obs",
            "\"XSplit.Core.exe\"",
            "xsplit.broadcaster.exe",
        ] {
            assert!(is_capture(name), "{name}");
        }
        for name in [
            "obsidian",
            "bash",
            "obs-browser-page",
            "",
            "/usr/bin/",
            "notxsplit",
        ] {
            assert!(!is_capture(name), "{name}");
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn the_process_list_names_this_test() {
        let exe = std::env::current_exe().expect("the test binary has a path");
        let mine = name_of(&exe.to_string_lossy());
        // Linux may keep only the first 15 bytes of a name.
        let found = process_names().iter().any(|name| {
            let name = name_of(name);
            !name.is_empty() && mine.starts_with(&name)
        });
        assert!(found, "{mine} is not listed");
    }
}
