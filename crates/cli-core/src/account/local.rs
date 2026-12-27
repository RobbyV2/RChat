//! The book holds instance and user identifiers only. The client owns the credentials
//! in each account's separate data directory. Never take a filesystem path from JSON.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rchat_crypto::hash::sha256;
use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use super::{Book, Choice, Exit, Origin, Preferences, username};

const BOOK: &str = "book.json";
const MAX_BOOK: usize = 4 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    v: u8,
    instances: Vec<Site>,
    current: Option<String>,
    defaults: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Site {
    origin: String,
    id: String,
    // The first sign-in uses the original single-account layout. Do not reuse
    // that slot for a different user after sign-out.
    primary: String,
    accounts: Vec<User>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct User {
    username: String,
}

impl Index {
    fn validate(&self, bytes: &[u8]) -> Result<Book, Exit> {
        let book = Book::parse(bytes)?;
        for site in &self.instances {
            let origin = parse_origin(&site.origin)?;
            if origin.as_str() != site.origin
                || !URL_SAFE_NO_PAD
                    .decode(&site.primary)
                    .is_ok_and(|v| v.len() == 32)
                || site
                    .accounts
                    .iter()
                    .any(|user| username(&user.username).as_ref() != Some(&user.username))
            {
                return Err(Exit::Error);
            }
        }
        if self
            .current
            .as_ref()
            .is_some_and(|id| !book.accounts().iter().any(|a| a.id() == id))
            || self.defaults.iter().any(|(origin, id)| {
                !book
                    .accounts()
                    .iter()
                    .any(|a| a.origin().as_str() == origin && a.id() == id)
            })
        {
            return Err(Exit::Error);
        }
        Ok(book)
    }
}

fn parse_origin(site: &str) -> Result<Origin, Exit> {
    Origin::parse(site).ok_or(Exit::Usage)
}

fn slot(id: &str) -> String {
    URL_SAFE_NO_PAD.encode(sha256(id.as_bytes()))
}

pub(super) fn directory(path: &Path) -> Result<(), Exit> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path).map_err(|_| Exit::Error)?;
    let meta = path.symlink_metadata().map_err(|_| Exit::Error)?;
    if !meta.is_dir() {
        return Err(Exit::Refused);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let uid = rustix::process::geteuid().as_raw();
        if meta.uid() != uid || meta.mode() & 0o022 != 0 {
            return Err(Exit::Refused);
        }
        // A private directory under a writable parent can be substituted.
        // The sticky bit protects user-owned children of shared directories.
        for parent in path
            .canonicalize()
            .map_err(|_| Exit::Error)?
            .ancestors()
            .skip(1)
        {
            let meta = parent.symlink_metadata().map_err(|_| Exit::Error)?;
            if (meta.uid() != 0 && meta.uid() != uid)
                || (meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0)
            {
                return Err(Exit::Refused);
            }
        }
    }
    Ok(())
}

fn private_file(path: &Path, lock: bool) -> io::Result<File> {
    let mut options = File::options();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != rustix::process::geteuid().as_raw()
            || metadata.mode() & 0o077 != 0
            || metadata.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    Ok(file)
}

pub(super) fn read_private(path: &Path, limit: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let file = private_file(path, false)?;
    let size = file.metadata()?.len();
    if size > limit as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(size as usize + 1));
    file.take((limit + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub struct LocalBook {
    pub(super) root: PathBuf,
    _lock: File,
    index: Index,
    book: Book,
}

#[derive(Clone, PartialEq, Eq)]
pub struct LocalAccount {
    pub origin: String,
    pub id: Option<String>,
    pub username: Option<String>,
    pub instance_id: Option<String>,
    pub data_dir: PathBuf,
}

impl LocalBook {
    pub fn open(dir: &Path) -> Result<Self, Exit> {
        directory(dir)?;
        let lock = private_file(&dir.join("book.lock"), true).map_err(|_| Exit::Refused)?;
        lock.try_lock().map_err(|_| Exit::Busy)?;
        let (index, book) = match read_private(&dir.join(BOOK), MAX_BOOK) {
            Ok(bytes) => {
                let index: Index = serde_json::from_slice(&bytes).map_err(|_| Exit::Error)?;
                let book = index.validate(&bytes)?;
                (index, book)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (
                Index {
                    v: 1,
                    instances: vec![],
                    current: None,
                    defaults: BTreeMap::new(),
                },
                Book(vec![]),
            ),
            Err(_) => return Err(Exit::Error),
        };
        Ok(Self {
            root: dir.to_owned(),
            _lock: lock,
            index,
            book,
        })
    }

    pub fn list(&self) -> Vec<(String, bool)> {
        self.book
            .accounts()
            .iter()
            .map(|a| {
                (
                    a.id().to_owned(),
                    self.index.current.as_deref() == Some(a.id()),
                )
            })
            .collect()
    }

    fn save(&mut self, index: Index) -> Result<(), Exit> {
        let bytes = serde_json::to_vec(&index).map_err(|_| Exit::Error)?;
        let book = index.validate(&bytes)?;
        let mut tmp = NamedTempFile::new_in(&self.root).map_err(|_| Exit::Error)?;
        tmp.write_all(&bytes).map_err(|_| Exit::Error)?;
        tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
        tmp.persist(self.root.join(BOOK)).map_err(|_| Exit::Error)?;
        self.book = book;
        self.index = index;
        #[cfg(unix)]
        File::open(&self.root)
            .and_then(|dir| dir.sync_all())
            .map_err(|_| Exit::Error)?;
        Ok(())
    }

    pub fn select(&mut self, id: &str) -> Result<(), Exit> {
        let account = self
            .book
            .accounts()
            .iter()
            .find(|a| a.id() == id)
            .ok_or(Exit::Missing)?;
        let mut next = self.index.clone();
        next.defaults
            .insert(account.origin().as_str().to_owned(), id.to_owned());
        next.current = Some(id.to_owned());
        self.save(next)
    }

    /// Determine the client folder before sign-in. Only the first account on a
    /// site may use that origin's pre-existing session and encryption device.
    pub fn login(&self, site: &str, user: &str) -> Result<LocalAccount, Exit> {
        let origin = parse_origin(site)?;
        let name = username(user).ok_or(Exit::Usage)?;
        let id = format!("{name}@{}", origin.authority());
        let known = self
            .index
            .instances
            .iter()
            .find(|s| s.origin == origin.as_str());
        let folder = slot(&id);
        let data_dir = if known.is_some_and(|s| s.primary != folder) {
            let parent = self.root.join("accounts");
            directory(&parent)?;
            let path = parent.join(folder);
            directory(&path)?;
            path
        } else {
            self.root.clone()
        };
        Ok(LocalAccount {
            origin: origin.as_str().to_owned(),
            instance_id: known.map(|s| s.id.clone()),
            username: Some(name),
            id: Some(id),
            data_dir,
        })
    }

    pub fn remember(&mut self, local: &LocalAccount, instance_id: &str) -> Result<(), Exit> {
        let user = local.username.as_deref().ok_or(Exit::Usage)?;
        if &self.login(&local.origin, user)? != local
            || local
                .instance_id
                .as_ref()
                .is_some_and(|id| id != instance_id)
        {
            return Err(Exit::Conflict);
        }
        let mut next = self.index.clone();
        let record = User {
            username: user.to_owned(),
        };
        if let Some(site) = next.instances.iter_mut().find(|s| s.origin == local.origin) {
            site.accounts.retain(|a| a.username != user);
            site.accounts.push(record);
        } else {
            next.instances.push(Site {
                id: instance_id.to_owned(),
                origin: local.origin.clone(),
                primary: slot(local.id.as_ref().ok_or(Exit::Usage)?),
                accounts: vec![record],
            });
        }
        self.save(next)
    }

    pub fn resolve(
        &self,
        site: Option<&str>,
        account: Option<&str>,
        write: bool,
    ) -> Result<LocalAccount, Exit> {
        self.resolve_with(site, account, write, |_| Err(Exit::Usage))
    }

    /// Ask only when the usual rules leave multiple eligible accounts. The
    /// choice applies to this invocation and never changes the saved default.
    pub fn resolve_with(
        &self,
        site: Option<&str>,
        account: Option<&str>,
        write: bool,
        choose: impl FnOnce(&[&str]) -> Result<usize, Exit>,
    ) -> Result<LocalAccount, Exit> {
        let origin = site.map(parse_origin).transpose()?;
        // An explicitly selected instance may already have a saved single-user
        // session in this folder. Never search other origins for a match.
        if let Some(origin) = &origin
            && account.is_none()
            && !self
                .index
                .instances
                .iter()
                .any(|s| s.origin == origin.as_str())
        {
            return Ok(LocalAccount {
                origin: origin.as_str().to_owned(),
                instance_id: None,
                username: None,
                id: None,
                data_dir: self.root.clone(),
            });
        }
        let prefs = Preferences {
            current: self.index.current.clone(),
            defaults: self.index.defaults.clone(),
            recent: self
                .book
                .accounts()
                .iter()
                .map(|a| (a.origin().as_str().to_owned(), a.id().to_owned()))
                .collect(),
        };
        let selected = match self.book.choose(Choice {
            account,
            origin: origin.as_ref(),
            link: None,
            write,
            guest: false,
            prefs: &prefs,
        }) {
            Ok(selection) => selection.account,
            Err(Exit::Usage) if account.is_none() => {
                let candidates: Vec<_> = self
                    .book
                    .accounts()
                    .iter()
                    .filter(|a| !a.guest() && origin.as_ref().is_none_or(|site| a.origin() == site))
                    .collect();
                if candidates.len() < 2 {
                    return Err(Exit::Usage);
                }
                let ids: Vec<_> = candidates.iter().map(|a| a.id()).collect();
                *candidates.get(choose(&ids)?).ok_or(Exit::Usage)?
            }
            Err(exit) => return Err(exit),
        };
        let (name, _) = selected.id().split_once('@').ok_or(Exit::Error)?;
        self.login(selected.origin().as_str(), name)
    }

    /// The caller revokes the selected credential before removing its index entry.
    pub fn remove(&mut self, id: &str) -> Result<(), Exit> {
        let (username, _) = id.split_once('@').ok_or(Exit::Usage)?;
        let account = self
            .book
            .accounts()
            .iter()
            .find(|a| a.id() == id)
            .ok_or(Exit::Missing)?;
        let mut next = self.index.clone();
        if next.current.as_deref() == Some(id) {
            next.current = None;
        }
        next.defaults.retain(|_, value| value != id);
        let site = next
            .instances
            .iter_mut()
            .find(|s| s.origin == account.origin().as_str())
            .ok_or(Exit::Error)?;
        site.accounts.retain(|a| a.username != username);
        let cleared = self.clear_history(id, true);
        self.save(next)?;
        cleared.map_err(|_| {
            eprintln!("Signed out, but local command history could not be cleared.");
            Exit::Partial
        })
    }
}
