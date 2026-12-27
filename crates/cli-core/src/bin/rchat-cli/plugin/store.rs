//! One atomic, sealed file per install. The account-book lock covers selection,
//! review and replacement. Even primary accounts can share a directory.
use super::{
    Exit, LocalAccount, Result,
    archive::PACKED,
    dependencies,
    package::{Package, digest, version},
    permissions::{self, Grants},
    problem,
};
use rchat_client::StorageVault;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::{self, Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

const STORE: &str = "rchat.plugins.v1";
const MAX_RECORD: usize = PACKED + 128 * 1024;
// The account vault permits up to 16 MiB per value.
const CHUNK: usize = 10 * 1024 * 1024;
pub(super) const COUNT: usize = 24;

fn regular(path: &Path, private: bool, limit: usize) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use rustix::fs::OFlags;
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x00200000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    if !path.symlink_metadata()?.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
        {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    if meta.len() > limit as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(meta.len() as usize + 1));
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit || bytes.len() as u64 != meta.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(bytes)
}

pub(super) fn file(path: &Path) -> Result<Package> {
    let bytes = regular(path, false, PACKED).map_err(|err| {
        let code = match err.kind() {
            io::ErrorKind::NotFound => Exit::Missing,
            io::ErrorKind::InvalidData => Exit::Limit,
            _ => Exit::Refused,
        };
        problem(
            code,
            "Choose a regular local plugin package of at most 20 MiB.",
        )
    })?;
    Package::inspect(bytes)
}

fn prefix(local: &LocalAccount) -> Result<String> {
    let id = local.id.as_deref().ok_or(Exit::SignIn)?;
    let site = local.instance_id.as_deref().ok_or(Exit::SignIn)?;
    let scope = serde_json::to_vec(&(id, site, &local.origin)).map_err(|_| Exit::Error)?;
    Ok(format!("plugin-{}-", digest(&scope)))
}

fn filenames(local: &LocalAccount) -> Result<Vec<String>> {
    let start = prefix(local)?;
    let mut files = Vec::new();
    for item in fs::read_dir(&local.data_dir).map_err(|_| Exit::Error)? {
        let Ok(name) = item.map_err(|_| Exit::Error)?.file_name().into_string() else {
            continue;
        };
        if let Some(hash) = name.strip_prefix(&start)
            && hash.len() == 64
            && hash
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            files.push(name);
            if files.len() > COUNT {
                return Err(Exit::Limit);
            }
        }
    }
    Ok(files)
}

fn sync(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| Exit::Error)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

pub(super) fn forget(local: &LocalAccount) -> Result<()> {
    if local.id.is_none() {
        return Ok(());
    }
    let mut names = filenames(local)?;
    let indexes = format!("{}indexes", prefix(local)?);
    if local
        .data_dir
        .join(&indexes)
        .try_exists()
        .map_err(|_| Exit::Error)?
    {
        names.push(indexes);
    }
    if names.is_empty() {
        return Ok(());
    }
    for name in names {
        fs::remove_file(local.data_dir.join(name)).map_err(|_| Exit::Error)?;
    }
    sync(&local.data_dir)
}

pub(super) struct Installed {
    pub package: Package,
    pub grants: Grants,
    pub enabled: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Review {
    hash: String,
    grants: Grants,
    // Previously installed packages have never been approved for execution.
    #[serde(default)]
    enabled: Option<String>,
}

pub(super) struct Store<'a> {
    pub local: &'a LocalAccount,
    pub vault: &'a dyn StorageVault,
}

impl Store<'_> {
    // One small, sealed serial history per account, including repositories
    // visited by "list". The book lock covers both comparison and replacement.
    pub fn remember_index(&self, url: &str, key: &str, serial: u64, hash: String) -> Result<()> {
        const LIMIT: usize = 64 * 1024;
        let name = format!("{}indexes", prefix(self.local)?);
        let path = self.local.data_dir.join(&name);
        let mut seen: BTreeMap<String, (u64, String)> = match regular(&path, true, LIMIT) {
            Ok(sealed) => {
                let bytes = self
                    .vault
                    .open(STORE, &name, &sealed)
                    .map_err(|_| Exit::Refused)?;
                serde_json::from_slice(&bytes).map_err(|_| Exit::Refused)?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(_) => return Err(Exit::Refused),
        };
        let repo = digest(format!("{url}\n{key}").as_bytes());
        if let Some((last, previous)) = seen.get(&repo) {
            if serial < *last || (serial == *last && previous != &hash) {
                return Err(problem(
                    Exit::Refused,
                    "The repository index went backwards or reused a serial with different contents.",
                ));
            }
            if serial == *last {
                return Ok(());
            }
        }
        seen.insert(repo, (serial, hash));
        let bytes = Zeroizing::new(serde_json::to_vec(&seen).map_err(|_| Exit::Error)?);
        let sealed = self
            .vault
            .seal(STORE, &name, &bytes)
            .map_err(|_| Exit::Error)?;
        if sealed.len() > LIMIT {
            return Err(problem(Exit::Limit, "Repository history is full."));
        }
        let mut tmp = NamedTempFile::new_in(&self.local.data_dir).map_err(|_| Exit::Error)?;
        tmp.write_all(&sealed)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| Exit::Error)?;
        tmp.persist(path).map_err(|_| Exit::Error)?;
        sync(&self.local.data_dir)
    }

    fn filename(&self, id: &str) -> Result<String> {
        Ok(format!("{}{}", prefix(self.local)?, digest(id.as_bytes())))
    }

    fn read(&self, name: &str) -> Result<Installed> {
        self.read_record(name).inspect_err(|code| {
            if *code == Exit::Refused {
                eprintln!(
                    "Could not verify a sealed plugin record. Check this account's local data."
                );
            }
        })
    }

    fn read_record(&self, name: &str) -> Result<Installed> {
        let bytes = regular(&self.local.data_dir.join(name), true, MAX_RECORD).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Exit::Missing
            } else {
                Exit::Refused
            }
        })?;
        let mut rest = bytes.as_slice();
        let part = |rest: &mut &[u8], key: &str| -> Result<_> {
            let mut size = [0; 4];
            rest.read_exact(&mut size).map_err(|_| Exit::Refused)?;
            let (sealed, next) = (*rest)
                .split_at_checked(u32::from_le_bytes(size) as usize)
                .ok_or(Exit::Refused)?;
            *rest = next;
            self.vault
                .open(STORE, key, sealed)
                .map_err(|_| Exit::Refused)
        };
        let review: Review =
            serde_json::from_slice(&part(&mut rest, name)?).map_err(|_| Exit::Refused)?;
        let mut package = Zeroizing::new(Vec::new());
        // Each part belongs to this exact package, account and position.
        let mut index = 0;
        while !rest.is_empty() {
            if index >= PACKED.div_ceil(CHUNK) {
                return Err(Exit::Refused);
            }
            let chunk = part(&mut rest, &format!("{name}/{}/{index}", review.hash))?;
            if chunk.is_empty() || chunk.len() > CHUNK {
                return Err(Exit::Refused);
            }
            package.extend_from_slice(&chunk);
            index += 1;
        }
        let package = Package::inspect(package)?;
        if package.hash != review.hash || self.filename(&package.manifest.id)? != name {
            return Err(Exit::Refused);
        }
        permissions::check(&package.manifest.permissions, &review.grants)?;
        Ok(Installed {
            package,
            grants: review.grants,
            enabled: review.enabled,
        })
    }

    pub fn get(&self, id: &str) -> Result<Installed> {
        self.read(&self.filename(id)?)
    }

    pub fn resolve(&self, item: &Installed, activating: bool) -> Result<dependencies::Plan> {
        dependencies::resolve(item, activating, |id| self.get(id))
    }

    // Check reverse edges too. A replacement can break a package that was
    // previously valid even when its own dependencies are satisfied.
    pub fn check_dependents(&self, id: &str, replacement: Option<&str>) -> Result<()> {
        let next = replacement.map(version).transpose()?;
        for name in filenames(self.local)? {
            let manifest = self.read(&name)?.package.manifest;
            if let Some(range) = manifest.depends.get(id) {
                let required = dependencies::requirement(range)?;
                if next.as_ref().is_none_or(|v| !required.matches(v)) {
                    return Err(problem(
                        Exit::Conflict,
                        &format!(
                            "{} requires {id} ({}). Update or remove it first.",
                            manifest.id,
                            super::name(range)
                        ),
                    ));
                }
            }
        }
        Ok(())
    }

    pub fn list(&self) -> Result<Vec<String>> {
        // Recheck approvals without repeatedly opening large ZIPs. A grant
        // change anywhere in the graph can block every plugin above it.
        struct Row {
            label: String,
            enabled: Option<String>,
            dependencies: Vec<String>,
            hash: String,
            grants: Grants,
        }
        let mut rows = BTreeMap::new();
        for name in filenames(self.local)? {
            let installed = self.read(&name)?;
            let p = installed.package;
            let label = format!(
                "{}  {}  {}  {} grants",
                p.manifest.id,
                p.manifest.version,
                p.signer.as_deref().unwrap_or("unsigned"),
                installed.grants.len(),
            );
            rows.insert(
                p.manifest.id,
                Row {
                    label,
                    enabled: installed.enabled,
                    dependencies: p.manifest.depends.into_keys().collect(),
                    hash: p.hash,
                    grants: installed.grants,
                },
            );
        }
        let mut ready = BTreeMap::new();
        loop {
            let before = ready.len();
            for (id, row) in &rows {
                let Some(pin) = &row.enabled else { continue };
                if ready.contains_key(id) {
                    continue;
                }
                let Some(direct) = row
                    .dependencies
                    .iter()
                    .map(|dep| ready.get(dep))
                    .collect::<Option<Vec<_>>>()
                else {
                    continue;
                };
                if &dependencies::approval(&row.hash, &row.grants, &direct)? == pin {
                    ready.insert(id.clone(), pin.clone());
                }
            }
            if ready.len() == before {
                break;
            }
        }
        Ok(rows
            .into_iter()
            .map(|(id, row)| {
                let state = if ready.contains_key(&id) {
                    "enabled"
                } else if row.enabled.is_some() {
                    "blocked by dependency changes"
                } else {
                    "disabled"
                };
                format!("{}  {state}", row.label)
            })
            .collect())
    }

    pub fn save(&self, installed: &Installed, new: bool) -> Result<()> {
        let package = &installed.package;
        package.supported()?;
        permissions::check(&package.manifest.permissions, &installed.grants)?;
        if new && filenames(self.local)?.len() >= COUNT {
            return Err(problem(
                Exit::Limit,
                "Remove a plugin before installing another. The limit is 24.",
            ));
        }
        let name = self.filename(&package.manifest.id)?;
        let dir = &self.local.data_dir;
        let mut tmp = NamedTempFile::new_in(dir).map_err(|_| Exit::Error)?;
        let mut write = |key: &str, data: &[u8]| -> Result<()> {
            let sealed = self.vault.seal(STORE, key, data).map_err(|_| Exit::Error)?;
            tmp.write_all(&(sealed.len() as u32).to_le_bytes())
                .and_then(|_| tmp.write_all(&sealed))
                .map_err(|_| Exit::Error)
        };
        let review = Review {
            hash: package.hash.clone(),
            grants: installed.grants.clone(),
            enabled: installed.enabled.clone(),
        };
        write(
            &name,
            &Zeroizing::new(serde_json::to_vec(&review).map_err(|_| Exit::Error)?),
        )?;
        for (index, chunk) in package.bytes.chunks(CHUNK).enumerate() {
            write(&format!("{name}/{}/{index}", package.hash), chunk)?;
        }
        tmp.as_file().sync_all().map_err(|_| Exit::Error)?;
        if new {
            tmp.persist_noclobber(dir.join(name))
                .map_err(|_| Exit::Conflict)?;
        } else {
            tmp.persist(dir.join(name)).map_err(|_| Exit::Error)?;
        }
        sync(dir)
    }

    pub fn remove(&self, id: &str) -> Result<()> {
        let dir = &self.local.data_dir;
        fs::remove_file(dir.join(self.filename(id)?)).map_err(|_| Exit::Error)?;
        sync(dir)
    }
}
