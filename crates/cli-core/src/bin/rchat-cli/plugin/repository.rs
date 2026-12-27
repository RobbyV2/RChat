//! Repository access is explicit. A listing authenticates the index, not the
//! advertised code. Installation independently pins and verifies the author.
#[path = "repository/index.rs"]
mod index;
#[cfg(test)]
#[path = "repository/tests.rs"]
mod tests;
#[path = "repository/transport.rs"]
mod transport;

use super::{Exit, Package, Result, Store, package, problem, store};
use index::Catalog;
use std::path::PathBuf;
use transport::Repository;

#[derive(clap::Args)]
pub(super) struct Options {
    /// Signed HTTPS index.json URL. Only packages under its directory are accepted.
    #[arg(long, requires = "repo_key", value_name = "INDEX_URL")]
    repo: Option<String>,
    /// Trusted Ed25519 repository public key in unpadded base64url.
    #[arg(long, requires = "repo", value_name = "KEY")]
    repo_key: Option<String>,
}

#[derive(clap::Args)]
pub(super) struct Input {
    /// A local package, or an exact plugin ID when using --repo.
    file_or_id: PathBuf,
    #[command(flatten)]
    options: Options,
    /// Trusted author public key in unpadded base64url. Required for a first repository install.
    #[arg(long, value_name = "KEY")]
    signer: Option<String>,
}

impl Options {
    async fn catalog(&self, store: &Store<'_>) -> Result<(Repository, Catalog)> {
        let url = self.repo.as_deref().ok_or(Exit::Usage)?;
        let pin = self
            .repo_key
            .as_deref()
            .filter(|k| index::fingerprint(k).is_some())
            .ok_or_else(|| {
                problem(
                    Exit::Usage,
                    "Supply the trusted repository public key with --repo-key.",
                )
            })?;
        let repo = Repository::open(url).await?;
        eprintln!("Repository  {url}\nRepository key  {pin}");
        let sig_url = repo.index.join("index.json.sig").map_err(|_| Exit::Usage)?;
        let bytes = repo.get(&repo.index, 5 * 1024 * 1024).await?;
        let signature = repo.get(&sig_url, 64 * 1024).await?;
        let catalog = index::verify(&repo.index, &bytes, &signature, pin, jiff::Timestamp::now())?;
        store.remember_index(url, pin, catalog.serial, package::digest(&bytes))?;
        Ok((repo, catalog))
    }

    pub async fn list(&self, store: &Store<'_>) -> Result<Vec<String>> {
        if self.repo.is_none() {
            return store.list();
        }
        let (_, catalog) = self.catalog(store).await?;
        eprintln!(
            "Signed index  {}. Verify the author key independently before installing. Packages have not been downloaded.",
            catalog.serial
        );
        Ok(catalog
            .choices
            .into_iter()
            .map(|(id, release)| format!("{id}  {}  {}", release.version, release.signer))
            .collect())
    }
}

impl Input {
    pub async fn load(&self, store: &Store<'_>, update: bool) -> Result<Package> {
        if self.options.repo.is_none() {
            let package = store::file(&self.file_or_id)?;
            if self.signer.is_some() {
                package.verify(self.signer.as_deref())?;
            }
            return Ok(package);
        }
        let id = self
            .file_or_id
            .to_str()
            .filter(|id| index::valid_id(id))
            .ok_or_else(|| problem(Exit::Usage, "Use an exact plugin ID with --repo."))?;
        let signer = if update {
            let old = store.get(id).inspect_err(|_| {
                eprintln!("Could not open the installed plugin for this account.")
            })?;
            old.package.verify(self.signer.as_deref())?;
            old.package.signer.ok_or(Exit::Refused)?
        } else {
            self.signer.clone().filter(|key| index::fingerprint(key).is_some()).ok_or_else(|| problem(
                Exit::Usage, "Repository installs require --signer with the trusted author's public key."
            ))?
        };
        let (repo, catalog) = self.options.catalog(store).await?;
        let release = catalog.choices.get(id).ok_or_else(|| {
            problem(
                Exit::Missing,
                "No eligible stable release of this plugin in the signed repository.",
            )
        })?;
        if release.signer != signer {
            return Err(problem(
                Exit::Refused,
                "The repository lists a different author key.",
            ));
        }
        let bytes = repo.get(&release.url, release.size).await?;
        release.inspect(id, bytes)
    }
}
