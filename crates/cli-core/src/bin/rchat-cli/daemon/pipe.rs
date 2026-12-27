//! Local Windows named pipes. The rendezvous file cannot redirect a client to
//! a UNC host, a device, or an unrelated pipe. Check both process tokens before
//! exchanging any bytes, including nonces.
use super::{Exit, Result, local};
use rchat_cli_windows as native;
use std::{
    fs::{self, File},
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Component, Path, PathBuf, Prefix},
};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient, NamedPipeServer};

pub(super) const KIND: &str = "pipe";
pub(super) type Client = NamedPipeClient;
const PREFIX: &str = r"\\.\pipe\rchat-cli-";
const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const BACKUP_SEMANTICS: u32 = 0x0200_0000;

pub(super) fn local_path(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path).map_err(|_| Exit::Refused)?;
    if matches!(path.components().next(), Some(Component::Prefix(prefix))
        if matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
    {
        Ok(path)
    } else {
        Err(Exit::Refused)
    }
}

fn private_dir(path: &Path) -> Result<()> {
    let file = File::options()
        .read(true)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)
        .map_err(|_| Exit::Refused)?;
    native::check_private(&file, true).map_err(|_| Exit::Refused)
}

pub(super) fn folder(root: &Path) -> Result<PathBuf> {
    private_dir(root)?;
    let canonical = local_path(&root.canonicalize().map_err(|_| Exit::Refused)?)?;
    private_dir(&canonical)?;
    Ok(canonical)
}

pub(super) fn ensure(path: &Path) -> Result<()> {
    match fs::create_dir(path) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(_) => return Err(Exit::Refused),
    }
    private_dir(path)
}

pub(super) fn file(path: &Path, create: bool) -> io::Result<File> {
    File::options()
        .read(true)
        .write(create)
        .create(create)
        .custom_flags(OPEN_REPARSE_POINT)
        .open(path)
}

pub(super) fn check_file(file: &File) -> Result<()> {
    native::check_private(file, false).map_err(|_| Exit::Refused)
}

pub(super) fn prepare(_detached: bool) -> Result<()> {
    native::restrict_crash_reports().map_err(|_| Exit::Refused)
}

pub(super) struct Listener {
    next: NamedPipeServer,
    pub address: PathBuf,
}

impl Listener {
    pub(super) fn bind(_root: &Path, tag: &str, _previous: Option<&Path>) -> Result<Self> {
        let sid = native::current_sid().map_err(|_| Exit::Refused)?;
        let base = format!("{PREFIX}{}-{tag}", local::prefix(sid.as_bytes()));
        let mut address = PathBuf::from(&base);
        for attempt in 0..=5 {
            if attempt > 0 {
                let suffix = rchat_crypto::random::array::<4>().map_err(|_| Exit::Error)?;
                address = PathBuf::from(format!("{base}-{:08x}", u32::from_be_bytes(suffix)));
            }
            match native::create_pipe(&address, true) {
                Ok(next) => return Ok(Self { next, address }),
                // ERROR_ACCESS_DENIED and ERROR_PIPE_BUSY include first-instance
                // collisions. Never attach to a name we did not create.
                Err(e) if matches!(e.raw_os_error(), Some(5 | 231)) => (),
                Err(_) => return Err(Exit::Error),
            }
        }
        Err(Exit::Busy)
    }

    pub(super) fn intact(&self) -> bool {
        // The namespace entry lives for as long as we hold an instance.
        true
    }

    pub(super) async fn accept(&mut self) -> Result<Option<NamedPipeServer>> {
        let connected = self.next.connect().await;
        // Always retain an instance, even when a client disconnected before
        // ConnectNamedPipe. This prevents a gap in ownership between requests.
        let next = native::create_pipe(&self.address, false).map_err(|_| Exit::Error)?;
        let stream = std::mem::replace(&mut self.next, next);
        match connected {
            Ok(()) => Ok(native::check_client(&stream).is_ok().then_some(stream)),
            Err(e) if matches!(e.raw_os_error(), Some(109 | 232 | 233)) => Ok(None),
            Err(_) => Err(Exit::Error),
        }
    }
}

fn valid(address: &Path) -> bool {
    let Some(name) = address.to_str().and_then(|s| s.strip_prefix(PREFIX)) else {
        return false;
    };
    let hex = |s: &str, n| s.len() == n && s.bytes().all(|b| b.is_ascii_hexdigit());
    let mut parts = name.split('-');
    parts.next().is_some_and(|s| hex(s, 12))
        && parts.next().is_some_and(|s| hex(s, 12))
        && parts.next().is_none_or(|s| hex(s, 8))
        && parts.next().is_none()
}

pub(super) async fn connect(address: &Path, pid: u32) -> Result<Client> {
    if !valid(address) {
        return Err(Exit::Refused);
    }
    let stream = ClientOptions::new()
        .security_qos_flags(0) // SECURITY_ANONYMOUS, no impersonation.
        .open(address)
        .map_err(|e| match e.raw_os_error() {
            Some(2 | 231) => Exit::Busy, // absent or all instances occupied
            _ => Exit::Unreachable,
        })?;
    native::check_server(&stream, pid).map_err(|_| {
        eprintln!("Could not verify the owner of this pipe.");
        Exit::Unreachable
    })?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_pipe_names_are_accepted() {
        let base = format!("{PREFIX}012345abcdef-123456789abc");
        assert!(valid(Path::new(&base)));
        assert!(valid(Path::new(&format!("{base}-0123abcd"))));
        for name in [
            format!("{base}-"),
            format!("{base}\\other"),
            format!("{base}\0"),
            base.replace(r"\\.", r"\\remote"),
            base.replace("rchat-cli", "other"),
            format!("{base}-123456789"),
            format!("{base}-12345678-12345678"),
        ] {
            assert!(!valid(Path::new(&name)));
        }
    }

    #[tokio::test]
    async fn occupied_name_gets_random_suffix_and_wrong_pid_is_refused() {
        let tag = local::prefix(&rchat_crypto::random::array::<32>().unwrap());
        let root = Path::new(r"C:\");
        let first = Listener::bind(root, &tag, None).unwrap();
        let mut second = Listener::bind(root, &tag, None).unwrap();
        assert_ne!(first.address, second.address);
        assert!(valid(&second.address));
        let address = second.address.clone();
        let (client, _) = tokio::join!(connect(&address, 0), second.accept());
        assert!(matches!(client, Err(Exit::Unreachable)));
    }
}
