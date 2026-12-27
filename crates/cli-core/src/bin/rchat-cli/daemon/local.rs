//! One owner per data directory. The address is a rendezvous hint, never
//! evidence that this process owns the socket or permission to signal a PID.
use super::{Exit, Result, platform};
use rchat_crypto::{
    hash::{self, Hash},
    random,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File, TryLockError},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
};
use tempfile::NamedTempFile;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use zeroize::Zeroizing;

const FILE_LIMIT: u64 = 8192;
const CONTROL_LIMIT: u64 = 64 * 1024;
type Key = Zeroizing<[u8; 32]>;

fn file(path: &Path, create: bool) -> Result<File> {
    let f = platform::file(path, create).map_err(|e| match e.kind() {
        io::ErrorKind::NotFound => Exit::Missing,
        _ => Exit::Refused,
    })?;
    platform::check_file(&f)?;
    Ok(f)
}

fn document<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let f = file(path, false)?;
    let mut bytes = Vec::new();
    f.take(FILE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Exit::Refused)?;
    if bytes.len() as u64 > FILE_LIMIT {
        return Err(Exit::Refused);
    }
    serde_json::from_slice(&bytes).map_err(|_| Exit::Refused)
}

fn replace(dir: &Path, name: &str, data: &[u8]) -> Result<()> {
    let mut tmp = NamedTempFile::new_in(dir).map_err(|_| Exit::Error)?;
    platform::check_file(tmp.as_file())?;
    tmp.write_all(data).map_err(|_| Exit::Error)?;
    tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
    tmp.persist(dir.join(name)).map_err(|_| Exit::Error)?;
    Ok(())
}

pub(super) fn lock(dir: &Path) -> Result<File> {
    let f = file(&dir.join("engine.lock"), true)?;
    f.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => Exit::Busy,
        TryLockError::Error(_) => Exit::Error,
    })?;
    Ok(f)
}

pub(super) fn log(dir: &Path, event: &'static str) -> Result<()> {
    let logs = dir.join("logs");
    platform::ensure(&logs)?;
    let base = logs.join("daemon.log");
    let mut f = file(&base, true)?;
    if f.metadata().map_err(|_| Exit::Error)?.len() >= 5 * 1024 * 1024 {
        drop(f);
        for n in (1..=3).rev() {
            let src = if n == 1 {
                base.clone()
            } else {
                logs.join(format!("daemon.log.{}", n - 1))
            };
            match fs::rename(src, logs.join(format!("daemon.log.{n}"))) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::NotFound && n > 1 => (),
                Err(_) => return Err(Exit::Error),
            }
        }
        f = file(&base, true)?;
    }
    io::Seek::seek(&mut f, io::SeekFrom::End(0)).map_err(|_| Exit::Error)?;
    writeln!(f, "{} {event}", jiff::Timestamp::now()).map_err(|_| Exit::Error)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Address {
    v: u8,
    kind: String,
    address: PathBuf,
    pid: u32,
    state: String,
    since: i64,
}

pub(super) struct Endpoint {
    pub listener: platform::Listener,
    pub key: Arc<Key>,
    root: PathBuf,
    tag: String,
    address: Address,
    // Drop last, including on startup failures.
    _lock: File,
}

pub(super) fn prefix(data: &[u8]) -> String {
    let tag = hash::sha256(data);
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        tag[0], tag[1], tag[2], tag[3], tag[4], tag[5]
    )
}

impl Endpoint {
    pub(super) fn open(root: PathBuf, lock: File) -> Result<Self> {
        #[derive(Deserialize)]
        struct Seal {
            folder: String,
        }
        let seal: Seal = document(&root.join("seal.json"))?;
        let tag = prefix(&[seal.folder.as_bytes(), root.as_os_str().as_encoded_bytes()].concat());
        let key = Arc::new(Zeroizing::new(random::array().map_err(|_| Exit::Error)?));
        let previous = document::<Address>(&root.join("engine.addr"))
            .ok()
            .filter(|addr| addr.v == 1 && addr.kind == platform::KIND);
        let listener =
            platform::Listener::bind(&root, &tag, previous.as_ref().map(|a| a.address.as_path()))?;
        let address = listener.address.clone();
        let owner = Self {
            listener,
            key,
            root,
            tag,
            _lock: lock,
            address: Address {
                v: 1,
                kind: platform::KIND.into(),
                address,
                pid: std::process::id(),
                state: "running".into(),
                since: jiff::Timestamp::now().as_second(),
            },
        };
        replace(&owner.root, "engine.key", owner.key.as_slice())?;
        owner.publish()?;
        Ok(owner)
    }

    // A temporary-files cleaner can remove a live socket without disturbing
    // the listening fd. Re-publish the new address under the same lock.
    pub(super) fn refresh(&mut self) -> Result<()> {
        let rebound = !self.listener.intact();
        if rebound {
            self.listener = platform::Listener::bind(&self.root, &self.tag, None)?;
            self.address.address = self.listener.address.clone();
        }
        if !self
            .root
            .join("engine.key")
            .try_exists()
            .map_err(|_| Exit::Error)?
        {
            replace(&self.root, "engine.key", self.key.as_slice())?;
        }
        if rebound
            || !self
                .root
                .join("engine.addr")
                .try_exists()
                .map_err(|_| Exit::Error)?
        {
            self.publish()?;
        }
        Ok(())
    }

    fn publish(&self) -> Result<()> {
        replace(
            &self.root,
            "engine.addr",
            &serde_json::to_vec(&self.address).map_err(|_| Exit::Error)?,
        )
    }

    pub(super) fn leaving(&mut self) -> Result<()> {
        self.address.state = "leaving".into();
        self.publish()
    }
}

impl Drop for Endpoint {
    fn drop(&mut self) {
        for path in [self.root.join("engine.addr"), self.root.join("engine.key")] {
            let _ = fs::remove_file(path);
        }
    }
}

pub(super) async fn connect(dir: &Path) -> Result<platform::Client> {
    let addr: Address = document(&dir.join("engine.addr"))?;
    if addr.v != 1 || addr.kind != platform::KIND || addr.pid == 0 || addr.since <= 0 {
        return Err(Exit::Refused);
    }
    if addr.state == "leaving" {
        return Err(Exit::Busy);
    }
    if addr.state != "running" {
        return Err(Exit::Refused);
    }
    let mut f = file(&dir.join("engine.key"), false)?;
    let mut key = Key::default();
    if f.metadata().map_err(|_| Exit::Refused)?.len() != 32 {
        return Err(Exit::Refused);
    }
    f.read_exact(key.as_mut()).map_err(|_| Exit::Refused)?;
    // Both transports verify the OS principal before the first nonce.
    let mut stream = platform::connect(&addr.address, addr.pid).await?;
    authenticate(&mut stream, &key, false).await?;
    Ok(stream)
}

pub(super) async fn authenticate(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    key: &[u8; 32],
    server: bool,
) -> Result<()> {
    let own = random::array::<32>().map_err(|_| Exit::Error)?;
    let mut other = [0; 32];
    stream
        .write_all(&own)
        .await
        .map_err(|_| Exit::Unreachable)?;
    stream
        .read_exact(&mut other)
        .await
        .map_err(|_| Exit::Unreachable)?;
    let (s, c) = if server {
        (&own, &other)
    } else {
        (&other, &own)
    };
    let proof = |role: &[u8]| [b"rchat-cli-engine-1".as_slice(), role, s, c].concat();
    let tag = hash::hmac(
        Hash::Sha256,
        key,
        &[&proof(if server { b"server" } else { b"client" })],
    );
    if server {
        stream
            .write_all(&tag)
            .await
            .map_err(|_| Exit::Unreachable)?;
    }
    let mut received = [0; 32];
    stream
        .read_exact(&mut received)
        .await
        .map_err(|_| Exit::Unreachable)?;
    if !hash::verify_hmac_sha256(
        key,
        &proof(if server { b"client" } else { b"server" }),
        &received,
    ) {
        return Err(Exit::Refused);
    }
    if !server {
        stream
            .write_all(&tag)
            .await
            .map_err(|_| Exit::Unreachable)?;
    }
    Ok(())
}

// Each connection carries a single request and response. Limit both the
// reader and writer, including when the peer never sends a newline.
pub(super) async fn send(
    stream: &mut (impl AsyncWrite + Unpin),
    value: &impl Serialize,
) -> Result<()> {
    let mut line = serde_json::to_vec(value).map_err(|_| Exit::Error)?;
    line.push(b'\n');
    if line.len() as u64 > CONTROL_LIMIT {
        return Err(Exit::Limit);
    }
    stream.write_all(&line).await.map_err(|_| Exit::Unreachable)
}

pub(super) async fn read<T: DeserializeOwned>(stream: &mut (impl AsyncRead + Unpin)) -> Result<T> {
    let mut bytes = Vec::new();
    BufReader::new(stream.take(CONTROL_LIMIT))
        .read_until(b'\n', &mut bytes)
        .await
        .map_err(|_| Exit::Unreachable)?;
    if bytes.last() != Some(&b'\n') {
        return Err(Exit::Unreachable);
    }
    serde_json::from_slice(&bytes).map_err(|_| Exit::Refused)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::{
        fs::Permissions,
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    #[tokio::test]
    async fn only_owner_publishes_and_removes_rendezvous() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        replace(root, "seal.json", br#"{"folder":"id"}"#).unwrap();
        replace(root, "engine.addr", b"stale").unwrap();
        let mut owner = Endpoint::open(root.to_owned(), lock(root).unwrap()).unwrap();
        #[cfg(unix)]
        let socket = owner.address.address.clone();
        assert!(matches!(lock(root), Err(Exit::Busy)));
        assert!(file(&root.join("engine.addr"), false).is_ok());
        assert_eq!(
            file(&root.join("engine.key"), false)
                .unwrap()
                .metadata()
                .unwrap()
                .len(),
            32
        );
        #[cfg(unix)]
        assert_eq!(socket.symlink_metadata().unwrap().mode() & 0o777, 0o600);
        let (client, server) = tokio::join!(connect(root), async {
            let mut stream = owner.listener.accept().await.unwrap().unwrap();
            authenticate(&mut stream, &owner.key, true).await
        });
        assert!(client.is_ok());
        assert!(server.is_ok());
        owner.leaving().unwrap();
        assert!(matches!(connect(root).await, Err(Exit::Busy)));
        drop(owner);
        #[cfg(unix)]
        assert!(!socket.exists());
        for path in [root.join("engine.addr"), root.join("engine.key")] {
            assert!(!path.exists());
        }
        assert!(lock(root).is_ok());
    }

    #[tokio::test]
    async fn owner_recovers_after_cleanup_without_releasing_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        replace(root, "seal.json", br#"{"folder":"id"}"#).unwrap();
        let mut owner = Endpoint::open(root.to_owned(), lock(root).unwrap()).unwrap();
        #[cfg(unix)]
        fs::remove_file(&owner.listener.address).unwrap();
        fs::remove_file(root.join("engine.addr")).unwrap();
        fs::remove_file(root.join("engine.key")).unwrap();
        owner.refresh().unwrap();
        assert!(owner.listener.intact());
        assert!(matches!(lock(root), Err(Exit::Busy)));
        let (client, server) = tokio::join!(connect(root), async {
            let mut stream = owner.listener.accept().await.unwrap().unwrap();
            authenticate(&mut stream, &owner.key, true).await
        });
        assert!(client.is_ok());
        assert!(server.is_ok());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_does_not_unlink_a_replacement_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        replace(root, "seal.json", br#"{"folder":"id"}"#).unwrap();
        let mut owner = Endpoint::open(root.to_owned(), lock(root).unwrap()).unwrap();
        let path = owner.listener.address.clone();
        fs::remove_file(&path).unwrap();
        fs::write(&path, b"preserve").unwrap();
        owner.refresh().unwrap();
        assert_ne!(owner.listener.address, path);
        drop(owner);
        assert_eq!(fs::read(&path).unwrap(), b"preserve");
        fs::remove_file(&path).unwrap();
    }

    #[tokio::test]
    async fn invalid_rendezvous_must_not_be_used() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut addr = serde_json::json!({
            "v":1, "kind":platform::KIND, "address":"relative",
            "pid":1, "state":"running", "since":1
        });
        replace(root, "engine.key", &[1; 32]).unwrap();
        for (field, bad) in [
            ("v", serde_json::json!(2)),
            ("kind", serde_json::json!("tcp")),
            ("pid", serde_json::json!(0)),
            ("state", serde_json::json!("stale")),
            ("since", serde_json::json!(-1)),
        ] {
            let original = std::mem::replace(&mut addr[field], bad);
            replace(root, "engine.addr", &serde_json::to_vec(&addr).unwrap()).unwrap();
            assert!(matches!(connect(root).await, Err(Exit::Refused)));
            addr[field] = original;
        }
        replace(root, "engine.addr", &serde_json::to_vec(&addr).unwrap()).unwrap();
        assert!(matches!(connect(root).await, Err(Exit::Refused)));
        replace(root, "engine.addr", &vec![b' '; FILE_LIMIT as usize + 1]).unwrap();
        assert!(matches!(connect(root).await, Err(Exit::Refused)));
    }

    #[cfg(unix)]
    #[test]
    fn private_files_reject_links_and_broad_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("engine.addr");
        replace(root, "engine.addr", b"{}").unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(matches!(file(&link, false), Err(Exit::Refused)));
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(file(&path, false), Err(Exit::Refused)));
        fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&path, root.join("second")).unwrap();
        assert!(matches!(file(&path, false), Err(Exit::Refused)));
    }

    #[tokio::test]
    async fn wrong_key_does_not_open_control_channel() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        let (c, s) = tokio::join!(
            async move { authenticate(&mut client, &[1; 32], false).await },
            async move { authenticate(&mut server, &[2; 32], true).await }
        );
        assert_eq!(c, Err(Exit::Refused));
        assert_eq!(s, Err(Exit::Unreachable));
    }

    #[tokio::test]
    async fn no_partial_or_oversized_control_frames() {
        let (mut client, mut server) = tokio::io::duplex(1024);
        assert_eq!(
            send(&mut client, &"x".repeat(CONTROL_LIMIT as usize)).await,
            Err(Exit::Limit)
        );
        client.write_all(b"{}").await.unwrap();
        drop(client);
        assert!(matches!(
            read::<serde_json::Value>(&mut server).await,
            Err(Exit::Unreachable)
        ));
        let (mut client, mut server) = tokio::io::duplex(1024);
        let ((), result) = tokio::join!(
            async {
                client
                    .write_all(&vec![b' '; CONTROL_LIMIT as usize])
                    .await
                    .unwrap()
            },
            read::<serde_json::Value>(&mut server)
        );
        assert_eq!(result, Err(Exit::Unreachable));
    }

    #[test]
    fn lifecycle_log_rotates_a_bounded_set() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        log(root, "begin").unwrap();
        let path = root.join("logs/daemon.log");
        for _ in 0..4 {
            file(&path, true).unwrap().set_len(5 * 1024 * 1024).unwrap();
            log(root, "next").unwrap();
        }
        assert_eq!(root.join("logs").read_dir().unwrap().count(), 4);
        assert!(fs::read_to_string(path).unwrap().ends_with(" next\n"));
    }
}
