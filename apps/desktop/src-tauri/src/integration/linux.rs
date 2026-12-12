use super::entry::{Entry, OCCUPIED};
use super::{CHOOSE, Login};
use rchat_desktop_core::launch::AUTOSTART;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::utils::{config::BundleType, platform::bundle_type};
use tauri::{AppHandle, Manager};

const ID: &str = "io.github.robbyv2.rchat";
const LAUNCHER: &str = include_str!("../../linux/io.github.robbyv2.rchat.desktop");
const MIME: &[u8] = include_bytes!("../../linux/io.github.robbyv2.rchat.xml");
const ICONS: &[(u16, &[u8])] = &[
    (32, include_bytes!("../../icons/32x32.png")),
    (64, include_bytes!("../../icons/64x64.png")),
    (128, include_bytes!("../../icons/128x128.png")),
    (256, include_bytes!("../../icons/128x128@2x.png")),
];
const UNAVAILABLE: &str = "Move the AppImage to a permanent folder and open it there.";

// APPIMAGE names the user’s file. current_exe points inside a transient mount.
// An environment variable on its own never opts a package or a dev build into this path.
pub(crate) fn appimage(app: &AppHandle) -> Option<PathBuf> {
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    if bundle_type() != Some(BundleType::AppImage) {
        return None;
    }
    let env = app.env();
    let path = PathBuf::from(env.appimage?);
    let mounted = PathBuf::from(env.appdir?);
    if !path.is_absolute()
        || !mounted.is_absolute()
        || !std::env::current_exe().ok()?.starts_with(&mounted)
    {
        return None;
    }
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    let mut header = [0; 11];
    std::fs::File::open(&path)
        .ok()?
        .read_exact(&mut header)
        .ok()?;
    (&header[..4] == b"\x7fELF" && &header[8..] == b"AI\x02").then_some(path)
}

// The desktop-entry reader unescapes the value before it splits Exec arguments. Quote for
// both passes, including a literal percent that would otherwise introduce a field code.
fn exec_path(path: &Path) -> Result<String, &'static str> {
    let raw = path
        .to_str()
        .filter(|p| path.is_absolute() && !p.chars().any(char::is_control))
        .ok_or(CHOOSE)?;
    let mut quoted = String::from("\"");
    for c in raw.chars() {
        match c {
            '\\' | '"' | '$' | '`' => quoted.push('\\'),
            '%' => quoted.push('%'),
            _ => {}
        }
        quoted.push(c);
    }
    quoted.push('"');
    Ok(quoted.replace('\\', "\\\\"))
}

pub(super) fn login(app: &AppHandle) -> Result<Login, &'static str> {
    let path = if bundle_type() == Some(BundleType::AppImage) {
        appimage(app).ok_or(UNAVAILABLE)?
    } else {
        std::env::current_exe().map_err(|_| CHOOSE)?
    };
    let exec = exec_path(&path)?;
    let target = app
        .path()
        .config_dir()
        .map_err(|_| CHOOSE)?
        .join("autostart/rchat.desktop");
    let entry = Entry {
        path: target,
        content: format!(
            "[Desktop Entry]\nType=Application\nName=RChat\nIcon={ID}\nExec={exec} {AUTOSTART}\nStartupNotify=false\nTerminal=false\n"
        ).into_bytes(),
    };
    // Only recognize an old login entry pointing at this exact installation.
    let legacy = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName=rchat\nComment=rchat startup script\nExec={} --hidden\nStartupNotify=false\nTerminal=false",
        path.display(),
    );
    Login::file(entry, |old| old == legacy.as_bytes())
}

// Keep a receipt in the launcher so a later version can remove the exact assets it
// inherited, even if it now ships different icons. Never follow paths from a receipt.
fn receipt(assets: &[Entry]) -> String {
    let mut hash = Sha256::new();
    for entry in assets {
        hash.update((entry.content.len() as u64).to_be_bytes());
        hash.update(&entry.content);
    }
    format!("X-RChat-Assets={:x}\n", hash.finalize())
}

fn files(home: &Path, image: &Path) -> Result<Vec<Entry>, &'static str> {
    let exec = exec_path(image)?;
    let mut entries = ICONS
        .iter()
        .map(|(size, data)| Entry {
            path: home.join(format!("icons/hicolor/{size}x{size}/apps/{ID}.png")),
            content: data.to_vec(),
        })
        .collect::<Vec<_>>();
    entries.push(Entry {
        path: home.join(format!("mime/packages/{ID}.xml")),
        content: MIME.to_vec(),
    });
    // Install the launcher last so it can never reference a missing icon or MIME type.
    let launcher = LAUNCHER.replace("TryExec=rchat\n", "").replace(
        "Exec=rchat %u",
        &format!("Exec={exec} %u\nX-RChat-AppImage=true"),
    );
    entries.push(Entry {
        path: home.join(format!("applications/{ID}.desktop")),
        content: (launcher + &receipt(&entries)).into_bytes(),
    });
    Ok(entries)
}

fn installed(entries: &[Entry]) -> Result<Option<Vec<Entry>>, &'static str> {
    let mut found = Vec::new();
    for entry in entries {
        if let Some(content) = entry.read()? {
            found.push(Entry {
                path: entry.path.clone(),
                content,
            });
        }
    }
    if found.is_empty() {
        return Ok(None);
    }
    if found.len() != entries.len() {
        return Err(OCCUPIED);
    }
    let (current, assets) = entries.split_last().ok_or(OCCUPIED)?;
    let (actual, existing) = found.split_last().ok_or(OCCUPIED)?;
    let body = current
        .content
        .strip_suffix(receipt(assets).as_bytes())
        .ok_or(OCCUPIED)?;
    if actual.content.strip_suffix(receipt(existing).as_bytes()) != Some(body) {
        return Err(OCCUPIED);
    }
    Ok(Some(found))
}

fn add(entries: &[Entry]) -> Result<(), &'static str> {
    for (i, entry) in entries.iter().enumerate() {
        if let Err(e) = entry.create() {
            for created in entries[..i].iter().rev() {
                let _ = created.remove();
            }
            return Err(e);
        }
    }
    Ok(())
}

fn remove(entries: &[Entry]) -> Result<(), &'static str> {
    if let Some(entries) = installed(entries)? {
        for (i, entry) in entries.iter().enumerate().rev() {
            if let Err(e) = entry.remove() {
                let _ = add(&entries[i + 1..]);
                return Err(e);
            }
        }
    }
    Ok(())
}

fn refresh(home: &Path) {
    // Never call xdg-mime default. The user keeps any preferred handlers.
    for (tool, args, dir) in [
        ("/usr/bin/update-desktop-database", &[][..], "applications"),
        ("/usr/bin/update-mime-database", &[][..], "mime"),
        (
            "/usr/bin/gtk-update-icon-cache",
            &["-f", "-t"][..],
            "icons/hicolor",
        ),
    ] {
        let _ = Command::new(tool)
            .args(args)
            .arg(home.join(dir))
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("LD_PRELOAD")
            .status();
    }
}

fn packaged(app: &AppHandle) -> bool {
    let mount = app.env().appdir.map(PathBuf::from);
    let search = std::env::var_os("XDG_DATA_DIRS")
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::env::split_paths(&search).any(|dir| {
        dir.is_absolute()
            && !mount.as_ref().is_some_and(|root| dir.starts_with(root))
            && dir.join(format!("applications/{ID}.desktop")).is_file()
    })
}

pub(super) fn integration(
    app: &AppHandle,
    change: Option<bool>,
) -> Result<Option<bool>, &'static str> {
    if bundle_type() != Some(BundleType::AppImage) {
        return Ok(None);
    }
    let image = appimage(app).ok_or(UNAVAILABLE)?;
    let home = app.path().data_dir().map_err(|_| UNAVAILABLE)?;
    let entries = files(&home, &image)?;
    let current = installed(&entries)?.is_some();
    if !current && packaged(app) {
        return Err("A system package already supplies the application menu entry.");
    }
    if let Some(on) = change.filter(|&on| on != current) {
        if on {
            add(&entries)?;
        } else {
            remove(&entries)?;
        }
        refresh(&home);
        return Ok(Some(on));
    }
    Ok(Some(current))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_exec_or_field_code_injection() {
        assert!(exec_path(Path::new("/opt/x\nExec=other")).is_err());
        assert!(exec_path(Path::new("relative.AppImage")).is_err());
        let exec = exec_path(Path::new(r#"/a b/100%u"$`\.AppImage"#)).unwrap();
        assert_eq!(exec, r#""/a b/100%%u\\"\\$\\`\\\\.AppImage""#);
    }

    #[test]
    fn launcher_uses_the_image_and_keeps_the_installation_intact_after_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let entries = files(dir.path(), Path::new("/opt/Chat one.AppImage")).unwrap();
        assert!(installed(&entries).unwrap().is_none());
        add(&entries).unwrap();
        assert!(installed(&entries).unwrap().is_some());
        let launcher = &entries.last().unwrap().path;
        let text = std::fs::read_to_string(launcher).unwrap();
        assert!(text.contains("Exec=\"/opt/Chat one.AppImage\" %u\n"));
        assert!(text.contains(&format!("Icon={ID}\n")));
        std::fs::write(launcher, "custom").unwrap();
        assert!(remove(&entries).is_err());
        assert!(entries[0].present().unwrap());
        assert_eq!(std::fs::read_to_string(launcher).unwrap(), "custom");
    }

    #[test]
    fn upgrades_can_remove_previous_assets_but_leave_edited_icons_alone() {
        let dir = tempfile::tempdir().unwrap();
        let image = Path::new("/opt/Chat.AppImage");
        let old = files(dir.path(), image).unwrap();
        add(&old).unwrap();
        let mut new = files(dir.path(), image).unwrap();
        let (launcher, assets) = new.split_last_mut().unwrap();
        let len = launcher.content.len() - receipt(assets).len();
        assets[0].content = b"new icon".to_vec();
        launcher.content.truncate(len);
        launcher.content.extend(receipt(assets).as_bytes());
        remove(&new).unwrap();
        assert!(installed(&old).unwrap().is_none());
        add(&old).unwrap();
        std::fs::write(&old[0].path, "edited").unwrap();
        assert!(remove(&new).is_err());
        assert!(old.last().unwrap().present().unwrap());
    }

    #[test]
    fn partial_add_rolls_back_only_new_files() {
        let dir = tempfile::tempdir().unwrap();
        let entries = files(dir.path(), Path::new("/opt/Chat.AppImage")).unwrap();
        entries[2].create().unwrap();
        assert!(add(&entries).is_err());
        assert!(!entries[0].present().unwrap());
        assert!(entries[2].present().unwrap());
    }
}
