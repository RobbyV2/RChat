//! Ordered identity-provider mapping. Absence of a groups claim is distinct
//! from receiving a complete but empty list.

use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Unassigned,
    Site,
    File,
    Console,
    Code,
    SsoRule,
    ScimRule,
    ScimAttribute,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Claim<'a> {
    Complete(&'a BTreeSet<String>),
    Missing,
    Overage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Pinned,
    KeepAndWarn,
    Assign { profile: i64, source: Source },
    Refuse,
    InvalidAttribute,
}

pub struct Rules {
    pub groups: Vec<(String, i64)>,
    pub unmatched: Option<i64>,
}

impl Rules {
    pub fn reconcile(
        &self,
        current: Option<Source>,
        claim: Claim<'_>,
        scim: bool,
        attribute: Option<Result<i64, ()>>,
    ) -> Decision {
        if matches!(current, Some(Source::Site | Source::File)) {
            return Decision::Pinned;
        }
        if let Some(profile) = attribute {
            return match profile {
                Ok(profile) if profile > 0 => Decision::Assign {
                    profile,
                    source: Source::ScimAttribute,
                },
                _ => Decision::InvalidAttribute,
            };
        }
        let matched = match claim {
            Claim::Complete(groups) => self
                .groups
                .iter()
                .find(|(group, _)| groups.contains(group))
                .map(|(_, id)| *id),
            _ if current.is_some() => return Decision::KeepAndWarn,
            _ => None,
        };
        match matched.or(self.unmatched) {
            Some(profile) if profile > 0 => Decision::Assign {
                profile,
                source: if scim {
                    Source::ScimRule
                } else {
                    Source::SsoRule
                },
            },
            _ => Decision::Refuse,
        }
    }
}
