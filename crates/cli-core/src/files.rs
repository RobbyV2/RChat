//! A received name is a suggestion for one component inside a directory the client chose.

use crate::clean::odd;

const MAX_NAME: usize = 200;

pub struct Name(String);

impl Name {
    pub fn received(raw: &str) -> Self {
        let leaf = raw.rsplit(['/', '\\']).next().unwrap_or_default();
        // Bound work even when a remote peer sends only characters we would drop.
        if leaf.len() > 8192 {
            return Self("file".into());
        }
        let clean: String = leaf
            .chars()
            .filter(|&c| !odd(c) && !":*?\"<>|".contains(c))
            .collect();
        let name = clean
            .trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '.'))
            .trim_end_matches(|c: char| c.is_whitespace() || c == '.');
        if name.is_empty() {
            return Self("file".into());
        }
        Self(component(name, 0))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Pass each name to an exclusive create or no-replace link. A listing is racy and
    /// cannot predict filesystem case folding or normalization.
    pub fn candidates(&self) -> impl Iterator<Item = Self> + '_ {
        (0..=9999).map(|n| Self(component(&self.0, n)))
    }
}

fn reserved(leaf: &str) -> bool {
    let name = leaf.to_ascii_lowercase();
    if matches!(name.as_str(), "desktop.ini" | "autorun.inf") {
        return true;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    matches!(stem, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || stem
            .strip_prefix("com")
            .or_else(|| stem.strip_prefix("lpt"))
            .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
}

fn component(name: &str, index: usize) -> String {
    let suffix = if index == 0 {
        String::new()
    } else {
        format!(" ({index})")
    };
    let (stem, ext) = match name.rfind('.') {
        Some(at) if name.len() - at <= 20 => name.split_at(at),
        _ => (name, ""),
    };
    let max = MAX_NAME - suffix.len() - ext.len();
    let mut end = max.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    let stem = if ext.is_empty() {
        stem[..end].trim_end_matches(|c: char| c.is_whitespace() || c == '.')
    } else {
        &stem[..end]
    };
    let mut result = format!("{stem}{suffix}{ext}");
    // Trimming and truncation can make new reserved names.
    if reserved(&result) {
        result.insert(0, '_');
        if result.len() > MAX_NAME {
            let cut = stem.char_indices().next_back().map_or(0, |(at, _)| at);
            result = format!("_{}{suffix}{ext}", &stem[..cut]);
        }
    }
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Image,
    Pdf,
    Text,
    Video,
    Audio,
}

pub struct Saved {
    name: Name,
    marked: bool,
}

impl Saved {
    pub fn name(&self) -> &str {
        self.name.as_str()
    }

    pub fn marked(&self) -> bool {
        self.marked
    }

    /// Only the listed content may be offered for opening, always after an explicit
    /// confirmation. Text needs the complete file, so an unknown binary cannot pass on
    /// the strength of a short ASCII prefix.
    pub fn offer(&self, bytes: &[u8], complete: bool) -> Option<View> {
        if !self.marked {
            return None;
        }
        let ext = self.name().rsplit_once('.')?.1.to_ascii_lowercase();
        let starts = |magic: &[u8]| bytes.starts_with(magic);
        match ext.as_str() {
            "png" if starts(b"\x89PNG\r\n\x1a\n") => Some(View::Image),
            "jpg" | "jpeg" if starts(b"\xff\xd8\xff") => Some(View::Image),
            "gif" if starts(b"GIF87a") || starts(b"GIF89a") => Some(View::Image),
            "webp" if starts(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => Some(View::Image),
            "pdf" if starts(b"%PDF-") => Some(View::Pdf),
            "flac" if starts(b"fLaC") => Some(View::Audio),
            "ogg" if starts(b"OggS") => Some(View::Audio),
            "wav" if starts(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") => Some(View::Audio),
            "mp3" if starts(b"ID3") || starts(b"\xff\xfb") => Some(View::Audio),
            "mp4" | "mov"
                if bytes.get(4..8) == Some(b"ftyp") && bytes.get(0..3) == Some(&[0, 0, 0]) =>
            {
                Some(View::Video)
            }
            "webm" | "mkv" if starts(b"\x1a\x45\xdf\xa3") => Some(View::Video),
            "txt" | "md" | "log"
                if complete
                    && !starts(b"#!")
                    && !starts(b"MZ")
                    && !starts(b"%PDF")
                    && std::str::from_utf8(bytes).is_ok_and(|s| {
                        s.chars()
                            .all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
                    }) =>
            {
                Some(View::Text)
            }
            _ => None,
        }
    }
}

#[cfg(unix)]
pub use unix::receive;

#[cfg(unix)]
mod unix {
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::unix::fs::MetadataExt;

    use rustix::fs::{AtFlags, Mode, OFlags, linkat, openat, unlinkat};
    use rustix::io::Errno;
    use rustix::process::geteuid;
    use xattr::FileExt;

    use super::{Name, Saved};

    struct Part<'a> {
        folder: &'a File,
        name: String,
    }

    impl Drop for Part<'_> {
        fn drop(&mut self) {
            let _ = unlinkat(self.folder, self.name.as_str(), AtFlags::empty());
        }
    }

    #[cfg(target_os = "macos")]
    fn mark(file: &File, unix: u64, id: u128) -> bool {
        let data = format!("0081;{unix:x};rchat-cli;{id:032x}");
        file.set_xattr("com.apple.quarantine", data.as_bytes())
            .is_ok()
    }

    #[cfg(not(target_os = "macos"))]
    fn mark(file: &File, _unix: u64, _id: u128) -> bool {
        file.set_xattr("user.xdg.origin.url", b"rchat-cli").is_ok()
    }

    /// Copy one bounded object. Both source and destination of the final link are
    /// relative to the open directory, even if that directory has since been renamed.
    pub fn receive(
        folder: &File,
        name: &Name,
        input: impl Read,
        bytes: u64,
        budget: u64,
        unix: u64,
    ) -> io::Result<Saved> {
        let meta = folder.metadata()?;
        if !meta.is_dir() || meta.uid() != geteuid().as_raw() || meta.mode() & 0o022 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if bytes > budget || bytes == u64::MAX {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let random = rchat_crypto::random::array().map_err(|_| io::Error::other("No entropy"))?;
        let id = u128::from_be_bytes(random);
        let staging = format!(".rchat-{id:032x}.part");
        let fd = openat(
            folder,
            staging.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?;
        // Only a successful exclusive create earns the right to remove this name.
        let part = Part {
            folder,
            name: staging,
        };
        let mut file = File::from(fd);
        if io::copy(&mut input.take(bytes + 1), &mut file)? != bytes {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let marked = mark(&file, unix, id);
        file.sync_all()?;
        for candidate in name.candidates() {
            match linkat(
                folder,
                part.name.as_str(),
                folder,
                candidate.as_str(),
                AtFlags::empty(),
            ) {
                Ok(()) => {
                    return Ok(Saved {
                        name: candidate,
                        marked,
                    });
                }
                Err(Errno::EXIST) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_magic_and_download_mark_all_matter() {
        let mut file = Saved {
            name: Name::received("report.pdf"),
            marked: true,
        };
        assert_eq!(file.offer(b"%PDF-1", false), Some(View::Pdf));
        assert_eq!(file.offer(b"MZ", true), None);
        file.marked = false;
        assert_eq!(file.offer(b"%PDF-1", true), None);
        file.marked = true;
        file.name = Name::received("data.csv");
        assert_eq!(file.offer(b"=formula", true), None);
        file.name = Name::received("view.txt");
        assert_eq!(file.offer(b"short text", false), None);
        assert_eq!(file.offer(b"#!/bin/sh\n", true), None);
        assert_eq!(file.offer(b"short text", true), Some(View::Text));
    }
}
