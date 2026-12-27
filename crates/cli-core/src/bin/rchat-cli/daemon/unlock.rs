//! A folder is already sealed when the daemon starts. Ask once per launch,
//! and only if the keychain cannot unlock an existing passphrase wrapping.
use super::{Exit, Result, platform};
use rchat_cli_core::output::Secret;
use std::{
    env,
    io::{self, Read},
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

const LIMIT: usize = 4096;

fn read(reader: impl Read) -> Result<Secret> {
    let mut bytes = Zeroizing::new(Vec::with_capacity(LIMIT + 1));
    reader
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| Exit::Refused)?;
    if bytes.len() > LIMIT {
        return Err(Exit::Refused);
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| Exit::Refused)?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(text);
    if text.is_empty() || text.contains(['\r', '\n', '\0']) {
        return Err(Exit::Refused);
    }
    Ok(Secret::new(text.to_owned()))
}

fn from_file(root: &Path, path: &Path) -> Result<Secret> {
    #[cfg(windows)]
    let path = &platform::local_path(path)?;
    let file = platform::file(path, false).map_err(|_| Exit::Refused)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(|_| Exit::Refused)?;
        if !m.is_file()
            || m.uid() != rustix::process::geteuid().as_raw()
            || !matches!(m.mode() & 0o777, 0o400 | 0o600)
            || m.nlink() != 1
        {
            return Err(Exit::Refused);
        }
    }
    #[cfg(windows)]
    platform::check_file(&file)?;
    let path = path.canonicalize().map_err(|_| Exit::Refused)?;
    #[cfg(unix)]
    let inside = path.starts_with(root);
    #[cfg(windows)]
    let inside = Path::new(&path.to_str().ok_or(Exit::Refused)?.to_lowercase())
        .starts_with(root.to_str().ok_or(Exit::Refused)?.to_lowercase());
    if inside {
        return Err(Exit::Refused);
    }
    read(file)
}

pub(super) fn prompt() -> Result<Secret> {
    let value = crate::secret("Local passphrase  ")?;
    if value.expose().len() > LIMIT {
        return Err(Exit::Usage);
    }
    Ok(Secret::new(value.expose().clone()))
}

pub(super) fn passphrase(root: &Path, detached: bool) -> Result<Secret> {
    if let Some(path) = env::var_os("RCHAT_CLI_PASSPHRASE_FILE") {
        return from_file(root, &PathBuf::from(path));
    }
    #[cfg(unix)]
    {
        let credential = env::var_os("CREDENTIALS_DIRECTORY")
            .map(|dir| PathBuf::from(dir).join("rchat-cli-passphrase"));
        for path in credential
            .into_iter()
            .chain([PathBuf::from("/run/secrets/rchat-cli-passphrase")])
        {
            if path.try_exists().map_err(|_| Exit::Refused)? {
                return from_file(root, &path);
            }
        }
    }
    if crate::interactive() {
        return prompt();
    }
    // Only the detached child has a private stdin pipe from daemon start.
    // A foreground service never consumes arbitrary redirected stdin.
    if detached {
        let mut input = io::stdin().lock();
        if !io::BufRead::fill_buf(&mut input)
            .map_err(|_| Exit::Refused)?
            .is_empty()
        {
            return read(input);
        }
    }
    Err(Exit::Disabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_one_bounded_line_without_trimming_spaces() {
        assert_eq!(read(&b"  spaced  \r\n"[..]).unwrap().expose(), "  spaced  ");
        for bad in ["", "\n", "a\nb", "a\0b", &"x".repeat(LIMIT + 1)] {
            assert!(matches!(read(bad.as_bytes()), Err(Exit::Refused)));
        }
    }

    #[cfg(unix)]
    #[test]
    fn refuse_inside_linked_and_exposed_passphrase_files() {
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("data");
        fs::create_dir(&root).unwrap();
        let file = temp.path().join("pass");
        fs::write(&file, "outside").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o400)).unwrap();
        assert_eq!(from_file(&root, &file).unwrap().expose(), "outside");
        let link = temp.path().join("alias");
        symlink(&file, &link).unwrap();
        assert!(matches!(from_file(&root, &link), Err(Exit::Refused)));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(from_file(&root, &file), Err(Exit::Refused)));
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        let inside = root.join("pass");
        fs::rename(file, &inside).unwrap();
        assert!(matches!(
            from_file(&root.canonicalize().unwrap(), &inside),
            Err(Exit::Refused)
        ));
    }
}
