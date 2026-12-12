use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Description, Error, Manifest, Package, PublicFile, Summary, engine_id, hex, path};

/// The copy registry admits a joining server only after all readers have
/// observed an announcement. It remains safe for a crashed copy to count.
pub const ANNOUNCEMENT_MAX_AGE: Duration = Duration::from_secs(5);
pub const READY_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Announcement {
    pub id: String,
    pub version: String,
    pub hash: String,
    pub serves: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Engine {
    #[serde(flatten)]
    pub description: Description,
    pub on: bool,
    pub package: Summary,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    MissingPackage,
    MissingPlugin,
    DifferentManifest,
    DifferentCopies,
}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Self::MissingPackage => "Its client package is missing. Build the image again.",
            Self::MissingPlugin => "This editor is missing its server plugin.",
            Self::DifferentManifest => "The editor and its plugin describe different packages.",
            Self::DifferentCopies => "The copies serve different editor versions.",
        }
    }
}

/// Only engines may be returned in the public instance response.
#[derive(Debug)]
pub struct Listing {
    pub engines: Vec<Engine>,
    pub admin: BTreeMap<String, Problem>,
}

pub struct Catalog {
    current: BTreeMap<String, Package>,
    previous: BTreeMap<String, Package>,
    order: Vec<String>,
    admin: BTreeMap<String, Problem>,
}

fn by_id(packages: Vec<Package>) -> Result<BTreeMap<String, Package>, Error> {
    let mut map = BTreeMap::new();
    for package in packages {
        if map
            .insert(package.manifest.id().to_owned(), package)
            .is_some()
        {
            return Err(Error::Duplicate);
        }
    }
    Ok(map)
}

impl Catalog {
    /// An instance serving packages without a compiled-in server half.
    pub fn new(current: Vec<Package>, previous: Vec<Package>) -> Result<Self, Error> {
        if current.len() > 128 || previous.len() > 128 {
            return Err(Error::Limit);
        }
        let order = current.iter().map(|p| p.manifest.id().to_owned()).collect();
        Ok(Self {
            order,
            current: by_id(current)?,
            previous: by_id(previous)?,
            admin: BTreeMap::new(),
        })
    }

    /// In a plugin build the compiled set supplies preference order and
    /// authority. A previous package is never an independent registration.
    pub fn with_plugins<'a>(
        current: Vec<Package>,
        previous: Vec<Package>,
        plugins: impl IntoIterator<Item = &'a Manifest>,
    ) -> Result<Self, Error> {
        let mut catalog = Self::new(current, previous)?;
        catalog.order.clear();
        let mut seen = BTreeSet::new();
        for plugin in plugins {
            let id = plugin.id();
            if !seen.insert(id) {
                return Err(Error::Duplicate);
            }
            if seen.len() > 128 {
                return Err(Error::Limit);
            }
            let problem = match catalog.current.get(id) {
                None => Problem::MissingPackage,
                Some(package) if package.manifest != *plugin => Problem::DifferentManifest,
                Some(_) => {
                    catalog.order.push(id.into());
                    continue;
                }
            };
            catalog.admin.insert(id.into(), problem);
        }
        for id in catalog.current.keys() {
            if !seen.contains(id.as_str()) {
                catalog.admin.insert(id.clone(), Problem::MissingPlugin);
            }
        }
        Ok(catalog)
    }

    /// GET /api/v1/apps/engines/{id}/{hash}/{path}. A miss is a bare 404.
    /// The caller applies the media rate class. No account or place is read.
    pub fn file(&self, id: &str, hash: &str, name: &str) -> Option<&PublicFile> {
        if !engine_id(id) || !hex(hash, 64) || !path(name, 6) {
            return None;
        }
        self.versions(id)
            .find(|p| p.summary.hash == hash)?
            .files
            .get(name)
    }

    fn versions(&self, id: &str) -> impl Iterator<Item = &Package> {
        self.current
            .get(id)
            .into_iter()
            .chain(self.previous.get(id))
    }

    pub fn announce(&self) -> Vec<Announcement> {
        self.order
            .iter()
            .map(|id| {
                let now = &self.current[id];
                let mut serves: Vec<_> =
                    self.versions(id).map(|p| p.summary.hash.clone()).collect();
                serves.dedup();
                Announcement {
                    id: id.clone(),
                    version: now.manifest.description.version.clone(),
                    hash: now.summary.hash.clone(),
                    serves,
                }
            })
            .collect()
    }

    /// Each inner slice represents one *other* live copy. A hash must be a
    /// current release somewhere and present on all copies. Derive every
    /// returned field from our verified bytes, never from an announcement.
    pub fn list(
        &self,
        others: &[Vec<Announcement>],
        mut switched_on: impl FnMut(&str) -> bool,
    ) -> Listing {
        let mut engines = Vec::with_capacity(self.order.len());
        let mut admin = self.admin.clone();
        for id in &self.order {
            let mine = &self.current[id];
            let reports: Vec<_> = others
                .iter()
                .map(|copy| {
                    let mut rows = copy.iter().filter(|row| row.id == *id);
                    let row = rows.next()?;
                    (rows.next().is_none()
                        && row.serves.len() <= 2
                        && row.serves.contains(&row.hash))
                    .then_some(row)
                })
                .collect();
            if reports
                .iter()
                .any(|row| row.is_none_or(|r| r.hash != mine.summary.hash))
            {
                admin.insert(id.clone(), Problem::DifferentCopies);
            }
            let chosen = self
                .versions(id)
                .filter(|p| {
                    let hash = &p.summary.hash;
                    let current = mine.summary.hash == *hash
                        || reports.iter().flatten().any(|r| {
                            r.hash == *hash && r.version == p.manifest.description.version
                        });
                    current
                        && reports
                            .iter()
                            .all(|r| r.is_some_and(|r| r.serves.contains(hash)))
                })
                .max_by(|a, b| {
                    a.manifest
                        .version
                        .cmp(&b.manifest.version)
                        .then(a.summary.hash.cmp(&b.summary.hash))
                })
                .unwrap_or(mine);
            engines.push(Engine {
                description: chosen.manifest.description.clone(),
                on: switched_on(id),
                package: chosen.summary.clone(),
            });
        }
        Listing { engines, admin }
    }
}
