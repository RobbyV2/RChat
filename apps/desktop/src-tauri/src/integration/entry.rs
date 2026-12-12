// File-backed launchers are deliberately small and deterministic. Refuse a modified entry,
// a link, or a file belonging to another installation, even when removing an integration.
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

pub(super) const OCCUPIED: &str = "Another installation or a custom entry uses this location.";
const FAILED: &str = "Couldn’t change the desktop entry. Check folder permissions.";
const LIMIT: u64 = 2 * 1024 * 1024;

pub(super) struct Entry {
    pub path: PathBuf,
    pub content: Vec<u8>,
}

impl Entry {
    pub fn read(&self) -> Result<Option<Vec<u8>>, &'static str> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(_) => return Err(OCCUPIED),
        };
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= LIMIT)
        {
            return Err(OCCUPIED);
        }
        let mut data = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut data)
            .map_err(|_| FAILED)?;
        Ok(Some(data))
    }

    pub fn present(&self) -> Result<bool, &'static str> {
        match self.read()? {
            Some(data) if data == self.content => Ok(true),
            Some(_) => Err(OCCUPIED),
            None => Ok(false),
        }
    }

    pub fn create(&self) -> Result<(), &'static str> {
        let parent = self
            .path
            .parent()
            .filter(|p| p.is_absolute())
            .ok_or(FAILED)?;
        fs::create_dir_all(parent).map_err(|_| FAILED)?;
        if !parent.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err(OCCUPIED);
        }
        let mut part = tempfile::NamedTempFile::new_in(parent).map_err(|_| FAILED)?;
        part.write_all(&self.content).map_err(|_| FAILED)?;
        part.as_file().sync_all().map_err(|_| FAILED)?;
        part.persist_noclobber(&self.path).map_err(|_| FAILED)?;
        Ok(())
    }

    pub fn remove(&self) -> Result<(), &'static str> {
        if self.present()? {
            fs::remove_file(&self.path).map_err(|_| FAILED)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn existing_files_edits_and_links_survive() {
        let dir = tempfile::tempdir().unwrap();
        let entry = Entry {
            path: dir.path().join("user.desktop"),
            content: b"launcher".to_vec(),
        };
        entry.create().unwrap();
        assert!(entry.present().unwrap());
        entry.remove().unwrap();
        assert!(!entry.present().unwrap());
        fs::write(&entry.path, b"custom").unwrap();
        assert!(entry.create().is_err());
        assert!(entry.remove().is_err());
        assert_eq!(fs::read(&entry.path).unwrap(), b"custom");
        let link = dir.path().join("link.desktop");
        std::os::unix::fs::symlink(&entry.path, &link).unwrap();
        let linked = Entry {
            path: link,
            content: b"custom".to_vec(),
        };
        assert!(linked.remove().is_err());
        assert!(linked.path.is_symlink());
    }
}
