//! The network settings in the shell's private data directory.
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::webview_peer;

use rchat_route::{Held, MAX_FILE, Stored, parse_settings, settings_bytes};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const FILE: &str = "proxy.json";

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() || meta.len() > MAX_FILE as u64 => {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        Ok(_) => {}
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// The exact input is kept private for detecting a change made by another shell.
pub struct ProxyFile {
    dir: PathBuf,
    input: Option<Vec<u8>>,
    stored: Stored,
}

impl ProxyFile {
    pub fn load(dir: &Path) -> Self {
        // A present file we could not read must hold traffic. Only absence selects direct.
        let input = read(&dir.join(FILE)).unwrap_or_else(|_| Some(Vec::new()));
        Self {
            dir: dir.to_owned(),
            stored: parse_settings(input.as_deref()),
            input,
        }
    }

    pub fn stored(&self) -> &Stored {
        &self.stored
    }

    pub fn page(&self) -> Result<Vec<u8>, Held> {
        settings_bytes(self.input.as_deref(), None)
    }

    pub fn set_paused(&mut self, paused: bool) -> io::Result<()> {
        let data = settings_bytes(self.input.as_deref(), Some(paused)).map_err(|_| invalid())?;
        self.write(data)
    }

    pub fn save(&mut self, data: &[u8]) -> io::Result<()> {
        self.write(settings_bytes(Some(data), None).map_err(|_| invalid())?)
    }

    fn write(&mut self, data: Vec<u8>) -> io::Result<()> {
        if self.stored.error().is_some() {
            return Err(invalid());
        }
        fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(FILE);
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(self.dir.join("proxy.json.lock"))?;
        lock.try_lock()?;
        if read(&path)? != self.input {
            return Err(io::Error::other(
                "Network settings changed. Reload them before saving.",
            ));
        }
        let temp = self.dir.join("proxy.json.tmp");
        if let Err(e) = fs::remove_file(&temp)
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        let save = || {
            let mut file = crate::settings::private_file(&temp)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp, &path)
        };
        if let Err(e) = save() {
            let _ = fs::remove_file(temp);
            return Err(e);
        }
        self.stored = parse_settings(Some(&data));
        self.input = Some(data);
        Ok(())
    }
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Cannot save unreadable or newer network settings.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_route::{Platform, Policy, Webview};
    use std::num::NonZeroU16;

    const CHAIN: &[u8] = br#"{"v":1,"mode":"chain","chain":[{"kind":"socks5","id":"abcdefgh","host":"proxy.example","port":1080,"password":"test-only"}],"rules":[{"host":"chat.example","use":"direct"}]}"#;

    fn check(name: &str, run: impl FnOnce(&Path)) {
        let dir = std::env::temp_dir().join(format!("rchat-network-{name}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        run(&dir);
        fs::remove_dir_all(dir).unwrap();
    }

    fn webview(settings: &ProxyFile) -> Webview {
        Policy::new(settings.stored().clone(), Platform::Runtime)
            .webview(NonZeroU16::new(8080).unwrap())
    }

    #[test]
    fn absence_is_direct_and_pause_survives_restart_without_losing_the_chain() {
        check("pause", |dir| {
            let mut file = ProxyFile::load(dir);
            assert_eq!(webview(&file), Webview::Unchanged);
            assert!(!dir.join(FILE).exists());
            file.save(CHAIN).unwrap();
            let before = file.page().unwrap();
            assert!(!std::str::from_utf8(&before).unwrap().contains("test-only"));
            assert_eq!(fs::read(dir.join(FILE)).unwrap(), before);
            assert!(matches!(webview(&file), Webview::Forward(_)));
            file.set_paused(true).unwrap();
            let mut next = ProxyFile::load(dir);
            assert_eq!(webview(&next), Webview::Hold(Held::Paused));
            next.set_paused(false).unwrap();
            assert_eq!(next.page().unwrap(), before);
            assert!(matches!(
                webview(&ProxyFile::load(dir)),
                Webview::Forward(_)
            ));
        });
    }

    #[test]
    fn a_newer_or_unreadable_file_is_held_and_never_replaced() {
        check("preserve", |dir| {
            let path = dir.join(FILE);
            for (bytes, reason) in [
                (br#"{"v":2, "future": "untouched"}"#.to_vec(), Held::Newer),
                (vec![0xff], Held::Unreadable),
                (vec![b' '; MAX_FILE + 1], Held::Unreadable),
            ] {
                fs::write(&path, &bytes).unwrap();
                let mut file = ProxyFile::load(dir);
                assert_eq!(webview(&file), Webview::Hold(reason));
                assert!(file.save(CHAIN).is_err());
                assert!(file.set_paused(false).is_err());
                assert_eq!(fs::read(&path).unwrap(), bytes);
            }
            fs::remove_file(&path).unwrap();
            fs::create_dir(&path).unwrap();
            assert_eq!(
                webview(&ProxyFile::load(dir)),
                Webview::Hold(Held::Unreadable)
            );
        });
    }

    #[test]
    fn another_copy_cannot_overwrite_a_newer_version_or_a_pause() {
        check("stale", |dir| {
            let mut stale = ProxyFile::load(dir);
            let mut writer = ProxyFile::load(dir);
            writer.set_paused(true).unwrap();
            assert!(stale.save(CHAIN).is_err());
            assert!(ProxyFile::load(dir).stored().paused());
            let newer = br#"{"v":9}"#;
            fs::write(dir.join(FILE), newer).unwrap();
            assert!(writer.set_paused(false).is_err());
            assert_eq!(fs::read(dir.join(FILE)).unwrap(), newer);
        });
    }
}
