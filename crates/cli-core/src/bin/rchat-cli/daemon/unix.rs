//! Unix credentials and the socket owned by the engine lock holder.
use super::{Exit, Result};
use rustix::{fs::OFlags, process::geteuid};
use std::{
    fs::{self, File, Permissions},
    io,
    os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};
use tokio::net::{UnixListener, UnixStream};

pub(super) const KIND: &str = "unix";
pub(super) type Client = UnixStream;

fn private_dir(dir: &Path) -> bool {
    dir.symlink_metadata()
        .is_ok_and(|m| m.is_dir() && m.uid() == geteuid().as_raw() && m.mode() & 0o777 == 0o700)
}

pub(super) fn folder(root: &Path) -> Result<PathBuf> {
    if !private_dir(root) {
        return Err(Exit::Refused);
    }
    let path = root.canonicalize().map_err(|_| Exit::Refused)?;
    for dir in path.ancestors().skip(1) {
        let m = dir.symlink_metadata().map_err(|_| Exit::Refused)?;
        if (m.uid() != 0 && m.uid() != geteuid().as_raw())
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return Err(Exit::Refused);
        }
    }
    Ok(path)
}

pub(super) fn ensure(dir: &Path) -> Result<()> {
    if !private_dir(dir) {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(dir)
            .map_err(|_| Exit::Refused)?;
    }
    private_dir(dir).then_some(()).ok_or(Exit::Refused)
}

pub(super) fn file(path: &Path, create: bool) -> io::Result<File> {
    File::options()
        .read(true)
        .write(create)
        .create(create)
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)
}

pub(super) fn check_file(f: &File) -> Result<()> {
    let m = f.metadata().map_err(|_| Exit::Refused)?;
    if !m.is_file() || m.uid() != geteuid().as_raw() || m.mode() & 0o777 != 0o600 || m.nlink() != 1
    {
        return Err(Exit::Refused);
    }
    Ok(())
}

pub(super) fn prepare(detached: bool) -> Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    if detached {
        rustix::process::setsid().map_err(|_| Exit::Error)?;
    }
    setrlimit(
        Resource::Core,
        Rlimit {
            current: Some(0),
            maximum: Some(0),
        },
    )
    .map_err(|_| Exit::Refused)?;
    #[cfg(target_os = "linux")]
    rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
        .map_err(|_| Exit::Refused)?;
    Ok(())
}

pub(super) struct Listener {
    socket: UnixListener,
    pub address: PathBuf,
    identity: (u64, u64),
    temporary: bool,
}

fn socket_id(path: &Path) -> Option<(u64, u64)> {
    let m = path.symlink_metadata().ok()?;
    (m.file_type().is_socket()
        && m.uid() == geteuid().as_raw()
        && m.mode() & 0o777 == 0o600
        && m.nlink() == 1)
        .then_some((m.dev(), m.ino()))
}

impl Listener {
    pub(super) fn bind(root: &Path, tag: &str, previous: Option<&Path>) -> Result<Self> {
        let name = format!("{tag}.sock");
        #[cfg(target_os = "linux")]
        {
            let runtime = PathBuf::from(format!("/run/user/{}", geteuid().as_raw()));
            if private_dir(&runtime)
                && let Ok(socket) = Self::at(&runtime.join("rchat-cli"), &name, previous)
            {
                return Ok(socket);
            }
        }
        if let Ok(socket) = Self::at(&root.join("run"), &name, previous) {
            return Ok(socket);
        }
        let dir = tempfile::Builder::new()
            .prefix(&format!("rchat-cli-{}-", geteuid().as_raw()))
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .map_err(|_| Exit::Error)?;
        let mut socket = Self::at(dir.path(), &name, None)?;
        // Never recursively remove a directory which may have been replaced.
        let _ = dir.keep();
        socket.temporary = true;
        Ok(socket)
    }

    fn at(dir: &Path, name: &str, previous: Option<&Path>) -> Result<Self> {
        ensure(dir)?;
        let address = dir.join(name);
        if address.to_str().is_none() {
            return Err(Exit::Usage);
        }
        // Only reclaim the exact, private socket published by our last owner.
        // A file, link, or occupied candidate from another folder is skipped.
        if previous == Some(&address) && socket_id(&address).is_some() {
            fs::remove_file(&address).map_err(|_| Exit::Busy)?;
        }
        let socket = UnixListener::bind(&address).map_err(|_| Exit::Busy)?;
        if fs::set_permissions(&address, Permissions::from_mode(0o600)).is_err() {
            let _ = fs::remove_file(&address);
            return Err(Exit::Error);
        }
        let identity = socket_id(&address).ok_or(Exit::Refused)?;
        Ok(Self {
            socket,
            address,
            identity,
            temporary: false,
        })
    }

    pub(super) fn intact(&self) -> bool {
        self.address.parent().is_some_and(private_dir)
            && socket_id(&self.address) == Some(self.identity)
    }

    pub(super) async fn accept(&mut self) -> Result<Option<UnixStream>> {
        let (stream, _) = self.socket.accept().await.map_err(|_| Exit::Error)?;
        Ok(same_user(&stream).then_some(stream))
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        if self.intact() {
            let _ = fs::remove_file(&self.address);
        }
        if self.temporary
            && let Some(dir) = self.address.parent()
        {
            let _ = fs::remove_dir(dir);
        }
    }
}

fn same_user(stream: &UnixStream) -> bool {
    stream
        .peer_cred()
        .is_ok_and(|cred| cred.uid() == geteuid().as_raw())
}

pub(super) async fn connect(address: &Path, _pid: u32) -> Result<Client> {
    let name = address
        .file_name()
        .and_then(|s| s.to_str())
        .and_then(|s| s.strip_suffix(".sock"));
    if !address.is_absolute()
        || !name.is_some_and(|s| s.len() == 12 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(Exit::Refused);
    }
    if !address.try_exists().map_err(|_| Exit::Unreachable)? {
        return Err(Exit::Busy);
    }
    if !address.parent().is_some_and(private_dir) || socket_id(address).is_none() {
        return Err(Exit::Unreachable);
    }
    let stream = UnixStream::connect(address)
        .await
        .map_err(|e| match e.kind() {
            io::ErrorKind::ConnectionRefused
            | io::ErrorKind::NotFound
            | io::ErrorKind::WouldBlock => Exit::Busy,
            _ => Exit::Unreachable,
        })?;
    if !same_user(&stream) {
        eprintln!("Another user's program holds this socket.");
        return Err(Exit::Unreachable);
    }
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stale_socket_is_reclaimed_only_at_the_published_candidate() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        ensure(&run).unwrap();
        let name = "012345abcdef.sock";
        let path = run.join(name);
        drop(UnixListener::bind(&path).unwrap());
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        assert!(matches!(Listener::at(&run, name, None), Err(Exit::Busy)));
        let owner = Listener::at(&run, name, Some(&path)).unwrap();
        assert!(owner.intact());
        drop(owner);
        assert!(!path.exists());
    }

    #[tokio::test]
    async fn a_published_path_cannot_redirect_the_nonce_to_an_unrelated_service() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path().join("run");
        ensure(&run).unwrap();
        let path = run.join("unrelated.sock");
        let _listener = UnixListener::bind(&path).unwrap();
        assert!(matches!(
            connect(&path, std::process::id()).await,
            Err(Exit::Refused)
        ));
    }
}
