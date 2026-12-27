//! An editor receives only an empty, private draft. Never populate it with
//! remote text, and never interpret the edited contents as a command or path.
use super::{Exit, INPUT_LIMIT, Result, read_text, safe_content};
use std::{
    env,
    fs::{self, File},
    path::Path,
    process::Command,
    time::Duration,
};
use zeroize::Zeroizing;

fn draft(root: &Path) -> Result<tempfile::TempPath> {
    // Validate the data directory and its parents, releasing the book lock
    // before launching anything. Use an absolute path even with --data-dir.
    drop(crate::LocalBook::open(root)?);
    let tmp = root.canonicalize().map_err(|_| Exit::Refused)?.join("tmp");
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(builder, 0o700);
    if let Err(e) = builder.create(&tmp)
        && e.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(Exit::Error);
    }
    let meta = tmp.symlink_metadata().map_err(|_| Exit::Refused)?;
    if !meta.is_dir() {
        return Err(Exit::Refused);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw() || meta.mode() & 0o777 != 0o700 {
            return Err(Exit::Refused);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = File::options()
            .read(true)
            .custom_flags(0x0020_0000 | 0x0200_0000) // OPEN_REPARSE_POINT | BACKUP_SEMANTICS
            .open(&tmp)
            .map_err(|_| Exit::Refused)?;
        rchat_cli_windows::check_private(&dir, true).map_err(|_| Exit::Refused)?;
    }
    let draft = tempfile::Builder::new()
        .suffix(".txt")
        .tempfile_in(tmp)
        .map_err(|_| Exit::Error)?;
    private(draft.as_file())?;
    Ok(draft.into_temp_path())
}

fn private(file: &File) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(|_| Exit::Refused)?;
        if m.uid() != rustix::process::geteuid().as_raw()
            || m.mode() & 0o777 != 0o600
            || m.nlink() != 1
        {
            return Err(Exit::Refused);
        }
    }
    #[cfg(windows)]
    rchat_cli_windows::check_private(file, false).map_err(|_| Exit::Refused)?;
    Ok(())
}

fn read(path: &Path) -> Result<Zeroizing<String>> {
    let (file, _) = rchat_cli_core::files::open_regular(path, INPUT_LIMIT)?;
    private(&file)?;
    let text = read_text(file)?;
    if text.trim().is_empty() {
        return Err(Exit::Cancelled);
    }
    if !safe_content(&text) {
        eprintln!("The draft looks like it contains a credential. Nothing was sent.");
        return Err(Exit::Usage);
    }
    Ok(text)
}

pub(super) async fn compose(root: &Path) -> Result<Zeroizing<String>> {
    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|v| !v.is_empty())
        .ok_or_else(|| {
            eprintln!("Set VISUAL or EDITOR to a single editor executable.");
            Exit::Usage
        })?;
    let mut command = Command::new(editor);
    // stdout may be a pipe collecting receipts, while stderr is the terminal.
    command.env_clear().stdout(std::io::stderr());
    for key in [
        "PATH",
        "HOME",
        "USER",
        "TERM",
        "COLORTERM",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "XDG_CONFIG_HOME",
        "XDG_RUNTIME_DIR",
        "DISPLAY",
        "WAYLAND_DISPLAY",
        "XAUTHORITY",
        "DBUS_SESSION_BUS_ADDRESS",
        "USERPROFILE",
        "SYSTEMROOT",
        "APPDATA",
        "LOCALAPPDATA",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    let stop = crate::stop_signal()?;
    tokio::pin!(stop);
    let path = draft(root).inspect_err(|_| {
        eprintln!("Could not create a private draft in the data folder's tmp directory.");
    })?;
    eprintln!("Your editor may keep copies of this draft. Leave it empty to cancel.");
    let mut child = command.arg(&path).spawn().map_err(|_| {
        eprintln!("Could not start the editor. Set VISUAL or EDITOR to a single executable.");
        Exit::Error
    })?;
    let result = loop {
        tokio::select! {
            biased;
            _ = &mut stop => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(Exit::Cancelled);
            }
            _ = tokio::time::sleep(Duration::from_millis(100)) => {
                if let Some(status) = child.try_wait().map_err(|_| Exit::Error)? {
                    break if status.success() { read(&path) } else { Err(Exit::Cancelled) };
                }
            }
        }
    };
    path.close().map_err(|_| {
        eprintln!("Could not remove the draft. Check the data folder's tmp directory.");
        Exit::Error
    })?;
    result
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};

    fn root() -> tempfile::TempDir {
        tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap()
    }

    #[test]
    fn private_draft_accepts_multiline_text_and_literal_dash_then_disappears() {
        let root = root();
        let path = draft(root.path()).unwrap();
        let parent = path.parent().unwrap().to_owned();
        assert_eq!(parent.metadata().unwrap().mode() & 0o777, 0o700);
        assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
        for (raw, expected) in [("a\nb\r\n", "a\nb"), ("-\n", "-")] {
            fs::write(&path, raw).unwrap();
            assert_eq!(read(&path).unwrap().as_str(), expected);
        }
        drop(path);
        assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
    }

    #[test]
    fn blank_secret_oversize_and_substituted_drafts_never_send() {
        let root = root();
        let path = draft(root.path()).unwrap();
        assert_eq!(read(&path).err(), Some(Exit::Cancelled));
        fs::write(&path, format!("token {}", "a".repeat(64))).unwrap();
        assert_eq!(read(&path).err(), Some(Exit::Usage));
        fs::write(&path, vec![b'a'; INPUT_LIMIT as usize + 1]).unwrap();
        assert_eq!(read(&path).err(), Some(Exit::Limit));
        fs::write(&path, "private").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(read(&path).err(), Some(Exit::Refused));
        fs::remove_file(&path).unwrap();
        symlink(root.path().join("book.lock"), &path).unwrap();
        assert!(read(&path).is_err());
        drop(path);
        assert!(root.path().join("book.lock").exists());
        let tmp = root.path().join("tmp");
        fs::remove_dir(&tmp).unwrap();
        symlink(root.path(), &tmp).unwrap();
        assert_eq!(draft(root.path()).err(), Some(Exit::Refused));
    }
}
