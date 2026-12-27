//! Identities asserted by a configured authentication proxy on the hosted sign-in page.
use std::{collections::HashMap, net::IpAddr, sync::Arc, time::Duration};

use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use rchat_identity::signin::SsoMode;
use rchat_settings::{Env, Preset, Value, items as st};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use url::Url;

use super::{
    Sso,
    accounts::{Identity, OidcKey, oidc_key},
    flow::AppCode,
    jwt,
    provider::SigningKeys,
};
use crate::{secret::Secret, server::client_ip::Cidr};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PresetHeaders {
    subject: Option<String>,
    user: Option<String>,
    fallback: Option<String>,
    name: Option<String>,
    groups: Option<String>,
    separator: Option<String>,
    assertion: Option<String>,
}

struct Headers {
    subject: HeaderName,
    user: HeaderName,
    fallback: Option<HeaderName>,
    name: Option<HeaderName>,
    groups: Option<HeaderName>,
    separator: String,
    secret_header: HeaderName,
    secret: Secret<[u8; 32]>,
}

struct Assertion {
    header: HeaderName,
    url: Url,
    issuer: String,
    audience: String,
    keys: SigningKeys,
}

enum Source {
    Headers(Headers),
    Assertion(Assertion),
}

pub struct Forward {
    pub name: String,
    pub issuer: String,
    pub preset: &'static str,
    pub first: Option<OidcKey>,
    pub auto_create: bool,
    pub two_factor: SsoMode,
    pub logout: Option<Url>,
    peers: Vec<Cidr>,
    source: Source,
}

fn value(env: &Env<'_>, item: &Value) -> Option<String> {
    env.raw(&item.setting)
        .or_else(|| match item.setting.default {
            Preset::Text(text) => Some(text.into()),
            _ => None,
        })
}

fn endpoint(url: String) -> Result<Url> {
    let url = Url::parse(&url)?;
    let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || url.scheme() == "http" && local)
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "expected an HTTPS URL or HTTP on loopback, without credentials or fragment"
    );
    Ok(url)
}

fn header(text: &str) -> Result<HeaderName> {
    ensure!(!text.contains('_'), "use hyphens in proxy header names");
    let name = HeaderName::from_bytes(text.as_bytes())?;
    ensure!(
        !matches!(
            name.as_str(),
            "cookie"
                | "authorization"
                | "proxy-authorization"
                | "host"
                | "connection"
                | "content-length"
                | "transfer-encoding"
        ),
        "expected a dedicated proxy header"
    );
    Ok(name)
}

impl Forward {
    pub(super) fn load(e: &Env<'_>) -> Result<Option<Arc<Self>>> {
        if !e.switch(&st::FORWARD_AUTH)? {
            return Ok(None);
        }
        ensure!(
            !e.switch(&st::TRUST_PROXY)?,
            "FORWARD_AUTH requires TRUST_PROXY off"
        );
        let mut peers = Vec::new();
        for item in e
            .raw(&st::FORWARD_AUTH_PEERS.setting)
            .context("FORWARD_AUTH_PEERS is required")?
            .split(',')
        {
            let net = Cidr::parse(item.trim()).filter(|net| !net.every_address())
                .context("FORWARD_AUTH_PEERS requires explicit proxy addresses or restricted CIDR ranges")?;
            peers.push(net);
        }
        let name = value(e, &st::FORWARD_AUTH_NAME).context("FORWARD_AUTH_NAME is required")?;
        ensure!(
            name.len() <= 32
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
            "FORWARD_AUTH_NAME must have 1 to 32 letters, digits, hyphens or underscores"
        );
        let preset = e.choice(&st::FORWARD_AUTH_PRESET)?;
        let mut presets: HashMap<String, PresetHeaders> =
            serde_json::from_str(include_str!("../../../../assets/forward_auth_presets.json"))?;
        let p = presets
            .remove(preset)
            .context("Unknown FORWARD_AUTH_PRESET")?;
        let source = if let Some(assertion) = p.assertion {
            Source::Assertion(Assertion {
                header: header(&assertion)?,
                url: endpoint(
                    value(e, &st::FORWARD_AUTH_JWKS_URL)
                        .context("FORWARD_AUTH_JWKS_URL is required")?,
                )
                .context("FORWARD_AUTH_JWKS_URL")?,
                issuer: value(e, &st::FORWARD_AUTH_ISSUER)
                    .context("FORWARD_AUTH_ISSUER is required")?,
                audience: value(e, &st::FORWARD_AUTH_AUDIENCE)
                    .context("FORWARD_AUTH_AUDIENCE is required")?,
                keys: SigningKeys::default(),
            })
        } else {
            let pick = |item: &Value, default: Option<String>| {
                value(e, item)
                    .or(default)
                    .as_deref()
                    .map(header)
                    .transpose()
                    .context(item.setting.env)
            };
            let secret = e
                .required_secret(&st::FORWARD_AUTH_SECRET)?
                .context("FORWARD_AUTH_SECRET or FORWARD_AUTH_SECRET_FILE is required")?;
            HeaderValue::from_str(&secret)
                .context("FORWARD_AUTH_SECRET must be a valid header value")?;
            let headers = Headers {
                subject: pick(&st::FORWARD_AUTH_SUBJECT_HEADER, p.subject)?
                    .context("FORWARD_AUTH_SUBJECT_HEADER is required")?,
                user: pick(&st::FORWARD_AUTH_USER_HEADER, p.user)?
                    .context("FORWARD_AUTH_USER_HEADER is required")?,
                fallback: if value(e, &st::FORWARD_AUTH_USER_HEADER).is_none() {
                    p.fallback.as_deref().map(header).transpose()?
                } else {
                    None
                },
                name: pick(&st::FORWARD_AUTH_NAME_HEADER, p.name)?,
                groups: pick(&st::FORWARD_AUTH_GROUPS_HEADER, p.groups)?,
                separator: value(e, &st::FORWARD_AUTH_GROUPS_SEPARATOR)
                    .or(p.separator)
                    .unwrap_or_else(|| ",".into()),
                secret_header: pick(&st::FORWARD_AUTH_SECRET_HEADER, None)?
                    .context("FORWARD_AUTH_SECRET_HEADER is required")?,
                secret: Secret::new(Sha256::digest(secret.as_bytes()).into()),
            };
            ensure!(
                ![
                    Some(&headers.subject),
                    Some(&headers.user),
                    headers.fallback.as_ref(),
                    headers.name.as_ref(),
                    headers.groups.as_ref()
                ]
                .contains(&Some(&headers.secret_header)),
                "FORWARD_AUTH_SECRET_HEADER must be separate from identity headers"
            );
            Source::Headers(headers)
        };
        Ok(Some(Arc::new(Self {
            issuer: format!("forward:{name}"),
            name,
            preset,
            source,
            peers,
            first: value(e, &st::FORWARD_AUTH_FIRST_SUBJECT)
                .as_deref()
                .map(oidc_key),
            auto_create: e.switch(&st::FORWARD_AUTH_AUTO_CREATE)?,
            two_factor: match e.choice(&st::FORWARD_AUTH_TWO_FACTOR)? {
                "provider" => SsoMode::Provider,
                "amr" => SsoMode::Amr,
                _ => SsoMode::Rchat,
            },
            logout: value(e, &st::FORWARD_AUTH_LOGOUT_URL)
                .map(endpoint)
                .transpose()
                .context("FORWARD_AUTH_LOGOUT_URL")?,
        })))
    }

    pub(super) fn announce(&self) {
        let proof = match self.source {
            Source::Headers(_) => "shared secret configured",
            Source::Assertion(_) => "signed assertions",
        };
        tracing::info!(preset = self.preset, peers = ?self.peers, proof, "Proxy sign-in enabled");
    }

    pub fn matches(&self, app: &AppCode) -> bool {
        app.identity.provider == self.name
            && app.identity.issuer == self.issuer
            && app.client_id == self.issuer
            && !app.confirm
            && app.kind == super::flow::FlowKind::Login
    }

    pub async fn identity(
        &self,
        sso: &Sso,
        profile_groups: &std::collections::BTreeSet<String>,
        peer: IpAddr,
        headers: &HeaderMap,
        now: i64,
    ) -> Option<(Identity, Vec<String>)> {
        if !self.peers.iter().any(|cidr| cidr.contains(peer)) {
            return None;
        }
        let (subject, user, display, groups, groups_missing, amr) = match &self.source {
            Source::Headers(p) => {
                let secret = one(headers, &p.secret_header)??;
                if !bool::from(p.secret.expose()[..].ct_eq(&Sha256::digest(secret.as_bytes())[..]))
                {
                    return None;
                }
                let subject = one(headers, &p.subject)??;
                let user = match one(headers, &p.user)? {
                    Some(name) => name,
                    None => one(headers, p.fallback.as_ref()?)??,
                };
                let display = match &p.name {
                    Some(key) => one(headers, key)?.map(str::to_owned),
                    None => None,
                };
                let group_header = match &p.groups {
                    Some(key) => one(headers, key)?,
                    None => None,
                };
                let groups = group_header
                    .unwrap_or_default()
                    .split(&p.separator)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                (
                    subject.to_owned(),
                    user.to_owned(),
                    display,
                    groups,
                    group_header.is_none(),
                    vec![],
                )
            }
            Source::Assertion(p) => {
                let token = one(headers, &p.header)??;
                let (alg, kid) = jwt::header(token).ok()?;
                if !matches!(alg, jwt::Alg::Rs256 | jwt::Alg::Es256) {
                    return None;
                }
                let key = p
                    .keys
                    .key(
                        sso.http(),
                        &p.url,
                        alg,
                        kid.as_deref(),
                        Duration::from_secs(30),
                    )
                    .await
                    .ok()?;
                let claims = jwt::verified(
                    token,
                    &key,
                    alg,
                    &p.issuer,
                    &p.audience,
                    now,
                    jwt::TokenKind::Proxy,
                )
                .ok()?;
                let subject = claims.get("sub")?.as_str()?;
                let user = match claims.get("user") {
                    Some(user) => user.as_str()?,
                    None => subject,
                };
                let display = claims
                    .get("name")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                let groups = match claims.get("groups") {
                    None => Vec::new(),
                    Some(v) => v
                        .as_array()?
                        .iter()
                        .map(|g| g.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()?,
                };
                (
                    subject.to_owned(),
                    user.to_owned(),
                    display,
                    groups,
                    claims.get("groups").is_none()
                        || claims
                            .get("_claim_names")
                            .and_then(|v| v.get("groups"))
                            .is_some(),
                    super::flow::registered_amr(claims.get("amr")),
                )
            }
        };
        if subject.trim().is_empty() || user.trim().is_empty() {
            return None;
        }
        Some((
            Identity {
                provider: self.name.clone(),
                issuer: self.issuer.clone(),
                subject: oidc_key(&subject),
                username_claim: super::accounts::clean_username(&user),
                display,
                groups_missing,
                groups: groups
                    .into_iter()
                    .filter(|g| {
                        sso.config.group_map.0.contains_key(g) || profile_groups.contains(g)
                    })
                    .collect(),
                sid: None,
            },
            amr,
        ))
    }
}

// A missing header can have a preset fallback. An ambiguous or malformed header cannot.
fn one<'a>(headers: &'a HeaderMap, key: &HeaderName) -> Option<Option<&'a str>> {
    let mut values = headers.get_all(key).iter();
    let Some(value) = values.next() else {
        return Some(None);
    };
    if values.next().is_some() {
        return None;
    }
    Some(Some(value.to_str().ok()?.trim()))
}
