use super::CHOOSE;
use rchat_desktop_core::launch::AUTOSTART;
use tauri::AppHandle;
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVAL: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
const NAME: &str = "RChat";
const FAILED: &str = "Couldn’t read or change Windows Startup apps.";
const OTHER: &str = "Another installation manages this startup entry.";

pub(super) struct Login {
    pub registered: bool,
    command: String,
}

fn value(root: &Key) -> Result<Option<String>, &'static str> {
    match root.open(RUN).and_then(|key| key.get_string(NAME)) {
        Ok(value) => Ok(Some(value)),
        Err(e) if matches!(e.code().0 as u32, 0x80070002 | 0x80070003) => Ok(None),
        Err(_) => Err(FAILED),
    }
}

pub(super) fn login(_: &AppHandle) -> Result<Login, &'static str> {
    if value(LOCAL_MACHINE)?.is_some() {
        return Err("Start on login is managed for all users of this computer.");
    }
    let path = std::env::current_exe().map_err(|_| CHOOSE)?;
    // A Scoop upgrade replaces the version directory. Use the stable junction only
    // after verifying that it resolves to this executable.
    let path = if super::installation::scoop(&path) {
        let current = path
            .parent()
            .and_then(|p| p.parent())
            .ok_or(CHOOSE)?
            .join("current")
            .join("rchat.exe");
        if current.canonicalize().map_err(|_| CHOOSE)? != path.canonicalize().map_err(|_| CHOOSE)? {
            return Err("Open this app through the current Scoop installation.");
        }
        current
    } else {
        path
    };
    let exe = path.to_str().ok_or(CHOOSE)?;
    let found = value(CURRENT_USER)?;
    if found.is_some()
        && CURRENT_USER
            .open(APPROVAL)
            .and_then(|key| key.get_value(NAME))
            .is_ok_and(|bytes| matches!(bytes.first(), Some(3 | 7)))
    {
        return Err("Start on login is disabled in Windows Startup apps.");
    }
    login_command(exe, found)
}

fn login_command(exe: &str, found: Option<String>) -> Result<Login, &'static str> {
    if exe.contains('"') || exe.chars().any(char::is_control) {
        return Err(CHOOSE);
    }
    let command = format!("\"{exe}\" {AUTOSTART}");
    if command.encode_utf16().count() > 260 {
        return Err("The installation path is too long for Windows Startup apps.");
    }
    if found
        .as_ref()
        .is_some_and(|old| old != &command && *old != format!("{exe} --hidden"))
    {
        return Err(OTHER);
    }
    Ok(Login {
        registered: found.is_some(),
        command: found.unwrap_or(command),
    })
}

impl Login {
    pub fn set(&self, on: bool) -> Result<(), &'static str> {
        let current = value(CURRENT_USER)?;
        if current.as_ref().is_some_and(|cmd| cmd != &self.command) {
            return Err(OTHER);
        }
        if on {
            CURRENT_USER
                .create(RUN)
                .and_then(|key| key.set_string(NAME, &self.command))
                .map_err(|_| FAILED)?;
        } else if current.is_some() {
            CURRENT_USER
                .options()
                .write()
                .open(RUN)
                .and_then(|key| key.remove_value(NAME))
                .map_err(|_| FAILED)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_installed_executable_can_own_startup() {
        let exe = r"C:\Program Files\Chat\rchat.exe";
        let fresh = login_command(exe, None).unwrap();
        assert_eq!(fresh.command, format!("\"{exe}\" --autostart"));
        assert!(!fresh.registered);
        let old = format!("{exe} --hidden");
        assert!(login_command(exe, Some(old)).unwrap().registered);
        assert!(login_command(exe, Some(format!("{exe} --other"))).is_err());
        assert!(login_command("bad\"name.exe", None).is_err());
        assert!(login_command(&"a".repeat(260), None).is_err());
    }
}
