use std::fs::File;
use std::io;
use std::path::Path;

use rchat_netguard::client::Origin;

#[cfg(unix)]
pub use unix::{client, read_session, save};

#[cfg(unix)]
mod unix {
    use std::io::{Read, Seek, Write};
    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use rustix::fs::{CWD, Mode, OFlags, mkdirat, openat};
    use rustix::io::Errno;
    use rustix::process::geteuid;
    use sha2::{Digest, Sha256};

    use super::*;

    fn flags() -> OFlags {
        OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY
    }

    fn private(file: &File) -> io::Result<()> {
        let meta = file.metadata()?;
        if !meta.is_file()
            || meta.uid() != geteuid().as_raw()
            || meta.nlink() != 1
            || meta.mode() & 0o077 != 0
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    }

    pub fn read_session(path: &Path) -> io::Result<File> {
        let file = File::from(openat(CWD, path, flags() | OFlags::RDONLY, Mode::empty())?);
        private(&file)?;
        Ok(file)
    }

    pub fn save(path: &Path, secret: &str) -> io::Result<()> {
        let mut out = File::from(openat(
            CWD,
            path,
            flags() | OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Mode::RUSR | Mode::WUSR,
        )?);
        private(&out)?;
        writeln!(out, "{secret}")?;
        out.sync_all()
    }

    fn directory(env: &dyn Fn(&str) -> Option<String>) -> io::Result<File> {
        let (parent, name) = match env("XDG_DATA_HOME").filter(|s| !s.is_empty()) {
            Some(data) => (PathBuf::from(data), "rchat-pow"),
            None => (
                PathBuf::from(env("HOME").ok_or(io::ErrorKind::NotFound)?),
                ".rchat-pow",
            ),
        };
        if !parent.is_absolute() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let options = flags() | OFlags::RDONLY | OFlags::DIRECTORY;
        let parent = File::from(openat(CWD, parent.as_path(), options, Mode::empty())?);
        let meta = parent.metadata()?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        match mkdirat(&parent, name, Mode::RWXU) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        let folder = File::from(openat(&parent, name, options, Mode::empty())?);
        let meta = folder.metadata()?;
        if meta.uid() != geteuid().as_raw() || meta.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(folder)
    }

    pub fn client(origin: &Origin, env: &dyn Fn(&str) -> Option<String>) -> io::Result<String> {
        let folder = directory(env)?;
        let name = URL_SAFE_NO_PAD.encode(Sha256::digest(origin.as_str().as_bytes()));
        let mut file = File::from(openat(
            &folder,
            name.as_str(),
            flags() | OFlags::RDWR | OFlags::CREATE,
            Mode::RUSR | Mode::WUSR,
        )?);
        private(&file)?;
        file.lock()?;
        let mut bytes = Vec::new();
        Read::by_ref(&mut file).take(23).read_to_end(&mut bytes)?;
        if let Ok(id) = std::str::from_utf8(&bytes)
            && crate::client_id_ok(id)
        {
            return Ok(id.to_owned());
        }
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|_| io::Error::other("No entropy"))?;
        let id = URL_SAFE_NO_PAD.encode(random);
        file.rewind()?;
        file.set_len(0)?;
        file.write_all(id.as_bytes())?;
        file.sync_all()?;
        Ok(id)
    }
}

#[cfg(not(unix))]
pub fn read_session(_: &Path) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
pub fn save(_: &Path, _: &str) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(not(unix))]
pub fn client(_: &Origin, _: &dyn Fn(&str) -> Option<String>) -> io::Result<String> {
    Err(io::ErrorKind::Unsupported.into())
}
