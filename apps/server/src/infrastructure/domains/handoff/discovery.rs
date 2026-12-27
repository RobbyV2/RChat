use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Serialize;
use std::{collections::VecDeque, sync::Mutex};
use utoipa::ToSchema;

use super::super::{Address, MAX, Site};
use super::pairs::Here;
use crate::state::AppState;

/// An active source that offers an explicitly approved sign-in to this domain.
#[derive(Clone, Serialize, ToSchema)]
pub struct HandoffSource {
    /// Canonical HTTPS origin at which the user can approve the sign-in.
    pub origin: String,
    /// Always "ask". The source must obtain consent for every sign-in.
    pub mode: String,
}

/// An instance signature on the current domain, listed domains and incoming ask pairs.
#[derive(Clone, Serialize, ToSchema)]
pub struct HandoffProof {
    /// Unix seconds when the instance signed this discovery view.
    pub at: i64,
    /// Thumbprint of the current RC-H1 instance key.
    pub kid: String,
    /// Suite-tagged signature, base64url without padding.
    pub sig: String,
}

#[derive(PartialEq)]
struct View {
    id: String,
    primary: String,
    current: String,
    domains: Vec<String>,
    sources: Vec<String>,
}

impl View {
    fn message(&self, at: i64) -> serde_json::Result<Vec<u8>> {
        // Compact UTF-8 JSON with canonical ASCII origins sorted as strings.
        serde_json::to_vec(&(
            "rchat-handoff-v1",
            &self.id,
            &self.primary,
            &self.current,
            &self.domains,
            &self.sources,
            at,
        ))
    }

    fn sign(self, state: &AppState, now: i64) -> Option<HandoffProof> {
        // Cache only signatures, never the authorization decision. Each read
        // checks the writer's current domain inventory and verification times.
        static CACHE: Mutex<VecDeque<(View, HandoffProof)>> = Mutex::new(VecDeque::new());
        let key = state.instance.keys.active();
        let mut cache = CACHE.lock().ok()?;
        if let Some((_, proof)) = cache.iter().find(|(view, proof)| {
            *view == self && proof.kid == key.kid && (0..30).contains(&now.saturating_sub(proof.at))
        }) {
            return Some(proof.clone());
        }
        let bytes = self.message(now).ok()?;
        let signature = key.federation_signing_key().sign(&bytes);
        let proof = HandoffProof {
            at: now,
            kid: key.kid.clone(),
            sig: URL_SAFE_NO_PAD.encode(signature.encode()),
        };
        if cache.len() >= MAX {
            cache.pop_front();
        }
        cache.push_back((self, proof.clone()));
        Some(proof)
    }
}

async fn current(state: &AppState, site: &Site, here: &Here) -> sqlx::Result<Option<View>> {
    if here.domain.origin != site.domain
        || here
            .catalog
            .primary
            .as_ref()
            .is_none_or(|d| d.origin != site.primary)
    {
        return Ok(None);
    }
    let mut conn = state.db.acquire().await?;
    let pairs = here.pairs(&mut conn, state.clock.unix()).await?;
    if pairs.is_empty() {
        return Ok(None);
    }
    // Compare to the current listed set, including an unlisted address only
    // when serving that exact address. Never sign a stale catalog snapshot.
    let mut domains = Vec::new();
    for (host, port) in sqlx::query_as::<_, (String, i64)>(
        "SELECT host,port FROM site_domains WHERE state='active' AND (listed<>0 OR id=$1)",
    )
    .bind(here.domain.id)
    .fetch_all(&mut *conn)
    .await?
    {
        let Ok(port) = u16::try_from(port) else {
            return Ok(None);
        };
        domains.push(Address { host, port }.origin());
    }
    domains.sort();
    let mut shown = site.domains.clone();
    shown.sort();
    if shown != domains {
        return Ok(None);
    }
    let mut sources: Vec<_> = pairs
        .into_iter()
        .filter(|p| p.to.id == here.domain.id)
        .map(|p| p.from.origin.clone())
        .collect();
    sources.sort();
    Ok(Some(View {
        id: state.instance.id.clone(),
        primary: site.primary.clone(),
        current: site.domain.clone(),
        domains,
        sources,
    }))
}

/// A failed lookup never authorizes or advertises a sign-in.
pub(crate) async fn discovery(state: &AppState, site: &mut Site) {
    site.handoff.clear();
    site.handoff_proof = None;
    let Some(here) = Here::request(state) else {
        return;
    };
    let Ok(Some(view)) = current(state, site, &here).await else {
        return;
    };
    let sources = view
        .sources
        .iter()
        .map(|origin| HandoffSource {
            origin: origin.clone(),
            mode: "ask".into(),
        })
        .collect();
    if let Some(proof) = view.sign(state, state.clock.unix()) {
        site.handoff = sources;
        site.handoff_proof = Some(proof);
    }
}
