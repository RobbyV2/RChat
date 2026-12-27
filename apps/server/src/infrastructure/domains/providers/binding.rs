use serde::{Deserialize, Serialize};

use super::super::CURRENT;

/// Persisted inside the sealed OIDC flow, ticket, code and any local second
/// factor challenge. Legacy rows without an address belong only to the primary.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) domain: Option<i64>,
    #[serde(
        default,
        rename = "domain_origin",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) origin: Option<String>,
    #[serde(
        default,
        rename = "domain_primary",
        skip_serializing_if = "Option::is_none"
    )]
    pub(super) site: Option<String>,
}

impl Binding {
    pub(crate) fn current() -> Option<Self> {
        CURRENT
            .try_with(|r| {
                // A multi-domain primary fallback cannot authorize a sign-in.
                if !r.exact && (r.catalog.by_id.len() > 1 || !r.catalog.gone.is_empty()) {
                    return None;
                }
                Some(Self {
                    domain: Some(r.domain.id),
                    origin: Some(r.domain.origin.clone()),
                    site: Some(r.catalog.primary.as_ref()?.origin.clone()),
                })
            })
            .unwrap_or_else(|_| Some(Self::default()))
    }

    pub(super) fn alias(&self) -> bool {
        self.site != self.origin
    }

    pub(crate) fn matches(&self) -> bool {
        let Some(here) = Self::current() else {
            return false;
        };
        self == &here || self == &Self::default() && !here.alias()
    }
}

/// Use a separate lookup key per alias too. An attempt on a different host
/// must not delete the legitimate caller's pending row.
pub(crate) fn pending_key(value: &str) -> String {
    match Binding::current() {
        Some(b) if !b.alias() => crate::db::secret_key(value),
        Some(b) => crate::db::secret_key(&format!(
            "rchat-oidc-domain1\0{}\0{}\0{}\0{value}",
            b.domain.unwrap_or_default(),
            b.site.unwrap_or_default(),
            b.origin.unwrap_or_default()
        )),
        None => crate::db::secret_key(&format!("rchat-oidc-invalid\0{value}")),
    }
}
