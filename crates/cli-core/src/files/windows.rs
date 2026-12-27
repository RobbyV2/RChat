//! Windows downloads use a private destination and an exclusive staging file.
use super::{Name, Saved, copy_exact};
use rchat_cli_windows::{check_private, free_bytes};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
};

const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;
const REPARSE_POINT: u32 = 0x400;
const SHARE_READ_WRITE: u32 = 3;

// Keep each ancestor open without FILE_SHARE_DELETE until publication.
// Reject junctions and symlinks before opening the next path component.
fn hold_directory(path: &Path) -> io::Result<(PathBuf, Vec<File>)> {
    if !matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let parents: Vec<_> = path.ancestors().filter(|p| p.has_root()).collect();
    let mut held = Vec::with_capacity(parents.len());
    for parent in parents.into_iter().rev() {
        let file = File::options()
            .read(true)
            .share_mode(SHARE_READ_WRITE)
            .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
            .open(parent)?;
        let meta = file.metadata()?;
        if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        held.push(file);
    }
    check_private(held.last().ok_or(io::ErrorKind::InvalidInput)?, true)?;
    // Supply an extended-length path to the final no-replace move too.
    Ok((path.canonicalize()?, held))
}

fn mark(path: &Path) -> io::Result<()> {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(stream)?;
    file.write_all(b"[ZoneTransfer]\r\nZoneId=3\r\n")?;
    file.sync_all()
}

// Callers hold the directory until the staged file has its final name.
fn stage(
    directory: &Path,
    input: impl Read,
    bytes: u64,
) -> io::Result<(tempfile::NamedTempFile, bool)> {
    if bytes > free_bytes(directory)? {
        return Err(io::ErrorKind::StorageFull.into());
    }
    let mut staged = tempfile::Builder::new()
        .prefix(".rchat-")
        .suffix(".part")
        .tempfile_in(directory)?;
    check_private(staged.as_file(), false)?;
    copy_exact(input, &mut staged, bytes)?;
    let marked = mark(staged.path()).is_ok();
    staged.as_file().sync_all()?;
    Ok((staged, marked))
}

/// An export must use the exact path the user selected or fail on collision.
pub fn save_export(path: &Path, bytes: &[u8]) -> io::Result<bool> {
    let path = std::path::absolute(path)?;
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let (directory, _held) = hold_directory(path.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let (staged, marked) = stage(&directory, bytes, bytes.len() as u64)?;
    staged
        .persist_noclobber(directory.join(name))
        .map_err(|err| err.error)?;
    Ok(marked)
}

/// Publish a received attachment without overwriting an existing file.
/// If the volume lacks download marks, callers must warn and never offer Open.
pub fn receive_in(
    directory: &Path,
    name: &Name,
    input: impl Read,
    bytes: u64,
    budget: u64,
) -> io::Result<Saved> {
    if directory.as_os_str().is_empty() || bytes > budget {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let (directory, _held) = hold_directory(&std::path::absolute(directory)?)?;
    let (mut staged, marked) = stage(&directory, input, bytes)?;
    for candidate in name.candidates() {
        match staged.persist_noclobber(directory.join(candidate.as_str())) {
            Ok(_) => {
                return Ok(Saved {
                    name: candidate,
                    marked,
                });
            }
            Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => staged = e.file,
            Err(e) => return Err(e.error),
        }
    }
    Err(io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn a_long_export_path_keeps_the_mark_and_never_picks_another_name() {
        let dir = tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap();
        let folder = dir
            .path()
            .join("archives".repeat(16))
            .join("history".repeat(20));
        fs::create_dir_all(&folder).unwrap();
        let file = folder.join("text.zip");
        assert!(save_export(&file, b"one").unwrap());
        assert!(save_export(&file, b"two").is_err());
        assert_eq!(fs::read(&file).unwrap(), b"one");
        assert!(
            fs::read_to_string(folder.join("text.zip:Zone.Identifier"))
                .unwrap()
                .contains("ZoneId=3")
        );
        assert_eq!(folder.read_dir().unwrap().count(), 1);
    }

    #[test]
    fn received_file_is_complete_marked_and_never_replaces_a_collision() {
        // Shared runner scratch directories can grant access to other users.
        let dir = tempfile::tempdir_in(std::env::home_dir().unwrap()).unwrap();
        let root = dir.path();
        let name = Name::received(r"..\letter.txt");
        fs::write(root.join("letter.txt"), b"keep").unwrap();
        for (input, bytes, budget) in [("short", 8, 10), ("excess", 4, 10), ("large", 5, 3)] {
            assert!(receive_in(root, &name, input.as_bytes(), bytes, budget).is_err());
        }
        assert_eq!(root.read_dir().unwrap().count(), 1);
        let saved = receive_in(root, &name, &b"ok"[..], 2, 2).unwrap();
        assert_eq!(saved.name(), "letter (1).txt");
        assert_eq!(fs::read(root.join("letter.txt")).unwrap(), b"keep");
        assert_eq!(fs::read(root.join(saved.name())).unwrap(), b"ok");
        assert!(saved.marked());
        let zone = fs::read_to_string(root.join("letter (1).txt:Zone.Identifier")).unwrap();
        assert!(zone.contains("ZoneId=3"));
        assert_eq!(root.read_dir().unwrap().count(), 2);
    }
}
