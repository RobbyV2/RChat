//! Resolve only sealed packages from the selected account. A package's
//! approval includes its own grants and every dependency's reviewed revision.
use super::{
    Exit, Grants, Installed, Result,
    package::{digest, version},
    problem,
    store::COUNT,
};
use rchat_plugin_manifest::Manifest;
use semver::{Comparator, Op, Version, VersionReq};
use std::collections::BTreeSet;

// plugins/grants.ts uses packages/version.ts. A bare version is exact,
// partial versions and wildcards are invalid, and commas mean conjunction.
pub(super) fn requirement(range: &str) -> Result<VersionReq> {
    let invalid = || problem(Exit::Refused, "Invalid plugin dependency version range.");
    let mut comparators = Vec::new();
    for part in range.split(',') {
        let part = part.trim();
        let (operator, base) = part.split_at(
            part.find(|c: char| c.is_ascii_digit())
                .ok_or_else(invalid)?,
        );
        let op = match operator.trim_end() {
            "" | "=" => Op::Exact,
            "^" => Op::Caret,
            "~" => Op::Tilde,
            ">" => Op::Greater,
            ">=" => Op::GreaterEq,
            "<" => Op::Less,
            "<=" => Op::LessEq,
            _ => return Err(invalid()),
        };
        let v = version(base)?;
        comparators.push(Comparator {
            op,
            major: v.major,
            minor: Some(v.minor),
            patch: Some(v.patch),
            pre: v.pre,
        });
    }
    Ok(VersionReq { comparators })
}

pub(super) struct Dependency {
    pub id: String,
    pub version: Version,
    pub hash: String,
    pub signer: Option<String>,
    pub grants: Grants,
    pub pin: String,
}

pub(super) struct Plan {
    pub order: Vec<Dependency>,
    pub pin: String,
}

impl Plan {
    pub fn check(&self, item: &Installed, sending: bool) -> Result<()> {
        let package = &item.package;
        runnable(&package.manifest, &item.grants)?;
        if self.pin != pin(&package.manifest, &package.hash, &item.grants, &self.order)?
            || (sending && item.enabled.as_ref() != Some(&self.pin))
        {
            return Err(problem(
                Exit::Disabled,
                "Review and enable this plugin and its current dependencies first.",
            ));
        }
        Ok(())
    }
}

fn pin(manifest: &Manifest, hash: &str, grants: &Grants, order: &[Dependency]) -> Result<String> {
    let direct = manifest
        .depends
        .keys()
        .map(|id| {
            order
                .iter()
                .find(|node| &node.id == id)
                .map(|node| &node.pin)
                .ok_or(Exit::Conflict)
        })
        .collect::<Result<Vec<_>>>()?;
    approval(hash, grants, &direct)
}

pub(super) fn approval(hash: &str, grants: &Grants, direct: &[&String]) -> Result<String> {
    let bytes = serde_json::to_vec(&(hash, grants, direct)).map_err(|_| Exit::Error)?;
    Ok(digest(&bytes))
}

fn runnable(manifest: &Manifest, grants: &Grants) -> Result<()> {
    let id = &manifest.id;
    if !manifest
        .permissions
        .required
        .iter()
        .all(|p| grants.contains(p))
    {
        return Err(problem(
            Exit::Refused,
            &format!("Review the missing required grants for {id} before enabling it."),
        ));
    }
    Ok(())
}

struct Resolver<F> {
    load: F,
    activating: bool,
    path: BTreeSet<String>,
    order: Vec<Dependency>,
}

impl<F: FnMut(&str) -> Result<Installed>> Resolver<F> {
    fn visit(&mut self, manifest: &Manifest) -> Result<()> {
        self.path.insert(manifest.id.clone());
        for (id, range) in &manifest.depends {
            if self.path.contains(id) {
                return Err(problem(
                    Exit::Conflict,
                    "The plugin dependencies form a loop.",
                ));
            }
            let requires = requirement(range)?;
            let incompatible = || {
                problem(
                    Exit::Conflict,
                    &format!(
                        "Install a compatible version of {id} ({}) for this account first.",
                        super::name(range)
                    ),
                )
            };
            if let Some(existing) = self.order.iter().find(|dep| &dep.id == id) {
                if !requires.matches(&existing.version) {
                    return Err(incompatible());
                }
                continue;
            }
            if self.path.len() + self.order.len() >= COUNT {
                return Err(problem(Exit::Limit, "Too many plugin dependencies."));
            }
            // Drop archive and module bytes before descending into another package.
            let (manifest, hash, signer, grants, enabled) = {
                let item = (self.load)(id).map_err(|e| {
                    if e == Exit::Missing {
                        incompatible()
                    } else {
                        e
                    }
                })?;
                item.package.supported()?;
                let p = item.package;
                (p.manifest, p.hash, p.signer, item.grants, item.enabled)
            };
            let version = version(&manifest.version)?;
            if &manifest.id != id || !requires.matches(&version) {
                return Err(incompatible());
            }
            self.visit(&manifest)?;
            let pin = pin(&manifest, &hash, &grants, &self.order)?;
            if self.activating {
                runnable(&manifest, &grants)?;
                if enabled.as_ref() != Some(&pin) {
                    return Err(problem(
                        Exit::Disabled,
                        &format!("Review and enable dependency {id} first."),
                    ));
                }
            }
            self.order.push(Dependency {
                id: manifest.id,
                version,
                hash,
                signer,
                grants,
                pin,
            });
        }
        self.path.remove(&manifest.id);
        Ok(())
    }
}

pub(super) fn resolve(
    item: &Installed,
    activating: bool,
    load: impl FnMut(&str) -> Result<Installed>,
) -> Result<Plan> {
    let package = &item.package;
    package.supported()?;
    if activating {
        runnable(&package.manifest, &item.grants)?;
    }
    let mut resolver = Resolver {
        load,
        activating,
        path: BTreeSet::new(),
        order: Vec::new(),
    };
    resolver.visit(&package.manifest)?;
    let pin = pin(
        &package.manifest,
        &package.hash,
        &item.grants,
        &resolver.order,
    )?;
    Ok(Plan {
        order: resolver.order,
        pin,
    })
}
