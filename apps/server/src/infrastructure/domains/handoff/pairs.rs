//! A catalog entry identifies the request. Authorization always comes from
//! the current writer rows, including verification of *both* endpoints.
use std::sync::Arc;

use axum::http::HeaderMap;
use sqlx::{AnyConnection, Row};

use super::super::{CURRENT, Catalog, Domain, RequestDomain, check_signin, verify};
use super::HandoffPair;
use crate::api::ApiError;
use crate::state::AppState;

pub(super) struct Here {
    pub(super) catalog: Arc<Catalog>,
    pub(super) domain: Arc<Domain>,
}

impl Here {
    pub(super) fn request(state: &AppState) -> Option<Self> {
        let here = CURRENT
            .try_with(|r| {
                r.exact.then(|| Self {
                    catalog: r.catalog.clone(),
                    domain: r.domain.clone(),
                })
            })
            .ok()??;
        let primary = here.catalog.primary.as_ref()?;
        let configured = state.instance.public_url.as_ref()?;
        if configured.scheme() != "https"
            || configured.origin().ascii_serialization() != primary.origin
            || here.domain.origin != here.domain.addr.origin()
            || here.catalog.by_id.len() < 2
            || state.instance.api_url.is_some()
            || state.instance.ws_url.is_some()
            || state.instance.peerjs_url.is_some()
        {
            return None;
        }
        Some(here)
    }

    // Browsers may omit Origin on same-origin reads. Both POSTs require it.
    pub(super) fn browser(&self, headers: &HeaderMap, post: bool) -> bool {
        super::super::same_client_origin(headers, &self.domain.origin, post)
    }

    pub(super) async fn pairs(
        &self,
        conn: &mut AnyConnection,
        now: i64,
    ) -> sqlx::Result<Vec<Pair>> {
        let Some(primary) = &self.catalog.primary else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            "SELECT f.id AS from_id,t.id AS to_id,h.generation,
                    f.verified_at AS fv,f.addresses_at AS fa,t.verified_at AS tv,t.addresses_at AS ta,
                    h.from_host,h.from_port,h.to_host,h.to_port
             FROM domain_handoff h
             JOIN site_domains f ON f.host=h.from_host AND f.port=h.from_port
             JOIN site_domains t ON t.host=h.to_host AND t.port=h.to_port
             WHERE (f.id=$1 OR t.id=$1) AND h.mode='ask' AND f.id<>t.id
               AND f.state='active' AND t.state='active'
               AND f.check_error IS NULL AND f.address_error IS NULL AND f.cap_profile_id IS NULL
               AND t.check_error IS NULL AND t.address_error IS NULL AND t.cap_profile_id IS NULL
               AND ((h.from_key='primary' AND f.is_primary=1) OR (f.is_primary=0 AND f.source='file' AND f.config_key=h.from_key))
               AND ((h.to_key='primary' AND t.is_primary=1) OR (t.is_primary=0 AND t.source='file' AND t.config_key=h.to_key))
               AND EXISTS(SELECT 1 FROM site_domains WHERE id=$2 AND is_primary=1 AND host=$3 AND port=$4 AND state='active')
             ORDER BY h.from_host,h.from_port,h.to_host,h.to_port"
        ).bind(self.domain.id).bind(primary.id).bind(&primary.addr.host).bind(i64::from(primary.addr.port))
         .fetch_all(conn).await?;
        let mut result = Vec::new();
        for row in rows {
            let endpoint = |id: i64, host: String, port: i64| {
                let domain = self.catalog.by_id.get(&id)?;
                (domain.addr.host == host
                    && i64::from(domain.addr.port) == port
                    && domain.origin == domain.addr.origin())
                .then(|| domain.clone())
            };
            let Some(from) = endpoint(
                row.try_get("from_id")?,
                row.try_get("from_host")?,
                row.try_get("from_port")?,
            ) else {
                continue;
            };
            let Some(to) = endpoint(
                row.try_get("to_id")?,
                row.try_get("to_host")?,
                row.try_get("to_port")?,
            ) else {
                continue;
            };
            let pair = Pair {
                from,
                to,
                checks: [
                    (row.try_get("fv")?, row.try_get("fa")?),
                    (row.try_get("tv")?, row.try_get("ta")?),
                ],
                generation: row.try_get("generation")?,
            };
            if pair.fresh(now) {
                result.push(pair);
            }
        }
        Ok(result)
    }

    pub(super) async fn outgoing(
        &self,
        conn: &mut AnyConnection,
        to: &str,
        now: i64,
    ) -> sqlx::Result<Option<Pair>> {
        // Nothing supplied by a caller is parsed as a URL, reflected or fetched.
        Ok(self
            .pairs(conn, now)
            .await?
            .into_iter()
            .find(|p| p.from.id == self.domain.id && p.to.origin == to))
    }

    pub(super) async fn sign_in(
        &self,
        conn: &mut AnyConnection,
        pair: &Pair,
        username: &str,
        password: bool,
    ) -> Result<(), ApiError> {
        // Evaluate the same authoritative signin_rule used by ordinary sign-in,
        // under each address. The scope ends before any session is written.
        for domain in [&pair.from, &pair.to] {
            let request = RequestDomain {
                catalog: self.catalog.clone(),
                domain: domain.clone(),
                exact: true,
                view_session: None,
            };
            CURRENT
                .scope(request, check_signin(conn, username, password))
                .await?;
        }
        Ok(())
    }
}

pub(super) struct Pair {
    pub(super) from: Arc<Domain>,
    pub(super) to: Arc<Domain>,
    pub(super) generation: String,
    checks: [(Option<i64>, Option<i64>); 2],
}

impl Pair {
    pub(super) fn fresh(&self, now: i64) -> bool {
        self.checks
            .iter()
            .all(|&(verified, addresses)| verify::fresh(verified, addresses, now))
    }

    pub(super) fn public(&self) -> HandoffPair {
        let host = self.to.addr.authority();
        HandoffPair {
            mode: "ask".into(),
            // The site operator's label belongs only in the admin inventory.
            name: self
                .to
                .settings
                .get("instance_name")
                .filter(|value| !value.is_empty())
                .cloned()
                .unwrap_or_else(|| host.clone()),
            host,
        }
    }
}
