//! Public static files only. No RChat session, proxy, redirects or mirror URLs.
use super::{Exit, Result, problem};
use rchat_netguard::{Guard, client::Origin};
use reqwest::{Client, StatusCode, redirect::Policy};
use std::time::Duration;
use url::{Position, Url};
use zeroize::Zeroizing;

const CONNECT: Duration = Duration::from_secs(10);

fn path(raw: &str) -> bool {
    raw.len() <= 2048
        && raw.split('/').all(|part| {
            !part.is_empty()
                && !matches!(part, "." | "..")
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        })
}

fn index_url(raw: &str) -> Option<(Origin, Url)> {
    let url = Url::parse(raw).ok()?;
    let origin = Origin::parse(&url[..Position::BeforePath])?;
    (url.as_str() == raw
        && url.query().is_none()
        && url.fragment().is_none()
        && url.path().ends_with("/index.json")
        && path(url.path().strip_prefix('/')?)
        && origin.owns(&url))
    .then_some((origin, url))
}

// Accept an absolute URL, root-relative path or relative filename only within
// the selected directory. Validate the raw suffix before URL normalization.
pub(super) fn package_url(index: &Url, raw: &str) -> Option<Url> {
    let relative = raw
        .strip_prefix(index.as_str().strip_suffix("index.json")?)
        .or_else(|| raw.strip_prefix(index.path().strip_suffix("index.json")?))
        .unwrap_or(raw);
    if !relative.ends_with(".rchat-plugin") || !path(relative) {
        return None;
    }
    index.join(relative).ok()
}

pub(super) struct Repository {
    pub index: Url,
    origin: Origin,
    client: Client,
}

impl Repository {
    pub async fn open(raw: &str) -> Result<Self> {
        let (origin, index) = index_url(raw).ok_or_else(|| problem(
            Exit::Usage, "Choose an HTTPS index.json URL without credentials, query or fragment. HTTP is only allowed on loopback."
        ))?;
        let dest = origin.destination();
        let host = dest.host().as_str();
        let refused = || {
            problem(
                Exit::Refused,
                "Use a public repository or an explicit loopback address.",
            )
        };
        let unreachable = || problem(Exit::Unreachable, "Could not resolve the repository host.");
        let mut builder = Client::builder()
            .no_proxy()
            .redirect(Policy::none())
            .connect_timeout(CONNECT)
            .timeout(Duration::from_secs(60));
        if let Some(pins) = origin.local_only() {
            builder = builder.resolve_to_addrs(host, &pins);
        } else {
            Guard::default()
                .public(dest.clone())
                .map_err(|_| refused())?;
            if dest.host().literal().is_none() {
                let pins: Vec<_> =
                    tokio::time::timeout(CONNECT, tokio::net::lookup_host((host, dest.port())))
                        .await
                        .map_err(|_| unreachable())?
                        .map_err(|_| unreachable())?
                        .collect();
                if !(1..=64).contains(&pins.len())
                    || pins.iter().any(|addr| rchat_netguard::blocked(addr.ip()))
                {
                    return Err(refused());
                }
                builder = builder.resolve_to_addrs(host, &pins);
            }
        }
        let client = builder
            .build()
            .map_err(|_| problem(Exit::Unreachable, "Could not open the repository client."))?;
        Ok(Self {
            index,
            origin,
            client,
        })
    }

    pub async fn get(&self, url: &Url, limit: usize) -> Result<Zeroizing<Vec<u8>>> {
        if !self.origin.owns(url) {
            return Err(problem(Exit::Refused, "Repository origin changed."));
        }
        let failed = |_| problem(Exit::Unreachable, "Could not download a repository file.");
        let mut response = self.client.get(url.clone()).send().await.map_err(failed)?;
        if response.status() != StatusCode::OK || response.url() != url {
            return Err(problem(
                Exit::Server,
                "The repository did not return the requested file directly.",
            ));
        }
        let too_large = || problem(Exit::Limit, "Repository file exceeds its size limit.");
        if response.content_length().is_some_and(|n| n > limit as u64) {
            return Err(too_large());
        }
        let mut bytes = Zeroizing::new(Vec::new());
        while let Some(chunk) = response.chunk().await.map_err(failed)? {
            if chunk.len() > limit - bytes.len() {
                return Err(too_large());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    }
}
