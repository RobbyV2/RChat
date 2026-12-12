//! Only the compiled-in engines may contribute to the public editor list.
//! The catalog and switches always belong to the same running plugin set.

use std::sync::Arc;

use rchat_app_engines::{Announcement, Catalog, Error, Listing, Package, PublicFile};

use crate::Live;

pub struct Editors {
    live: Arc<Live>,
    catalog: Catalog,
}

impl Editors {
    pub fn new(
        live: Arc<Live>,
        current: Vec<Package>,
        previous: Vec<Package>,
    ) -> Result<Self, Error> {
        let catalog = Catalog::with_plugins(current, previous, &live.engines)?;
        Ok(Self { live, catalog })
    }

    pub fn announce(&self) -> Vec<Announcement> {
        self.catalog.announce()
    }

    pub fn list(&self, others: &[Vec<Announcement>]) -> Listing {
        self.catalog.list(others, |id| self.live.public_on(id))
    }

    pub fn file(&self, id: &str, hash: &str, path: &str) -> Option<&PublicFile> {
        self.catalog.file(id, hash, path)
    }
}
