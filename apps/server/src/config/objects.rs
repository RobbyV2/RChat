//! The configured media store has exactly one credential source. A request takes
//! one bucket snapshot. Renewal swaps the entire signer without interrupting a read.
mod identity;
pub(super) mod named;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rchat_settings::{Env, items as st};
use s3::creds::Credentials;
use s3::{Bucket, Region};
use tokio::sync::watch;

use super::{Secret, secret};
use crate::clock::Clock;
use identity::Identity;

#[derive(Clone)]
pub(super) struct StoreConfig {
    endpoint: String,
    bucket: String,
    region: String,
    source: Source,
}

#[derive(Clone)]
enum Source {
    Static { access: Secret, secret: Secret },
    Identity(Identity),
}

impl StoreConfig {
    pub(super) fn load(env: &Env<'_>) -> Result<Option<Self>> {
        let endpoint = env.raw(&st::S3_ENDPOINT.setting);
        let bucket = env.raw(&st::S3_BUCKET.setting);
        let access = secret(env, &st::S3_ACCESS_KEY)?;
        let secret = secret(env, &st::S3_SECRET_KEY)?;
        // Ambient AWS variables alone must never enable a store or contact AWS.
        if endpoint.is_none() && bucket.is_none() && access.is_none() && secret.is_none() {
            return Ok(None);
        }
        let endpoint = endpoint.context("Set S3_ENDPOINT for the media store")?;
        let bucket = bucket.context("Set S3_BUCKET for the media store")?;
        if bucket.len() > 255
            || bucket == "."
            || bucket == ".."
            || !bucket
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c))
        {
            bail!("Set S3_BUCKET to a bucket name without an address or path");
        }
        let region = env.raw(&st::S3_REGION.setting);
        let (region, source) = match (access, secret) {
            (Some(access), Some(secret)) => (
                region.unwrap_or_else(|| "us-east-1".into()),
                Source::Static { access, secret },
            ),
            (None, None) => {
                let aws = env.raw(&st::AWS_REGION.setting).or_else(|| region.clone())
                    .context("Set AWS_REGION for S3 web identity or supply S3_ACCESS_KEY and S3_SECRET_KEY")?;
                let region = region.unwrap_or_else(|| aws.clone());
                let identity = Identity::load(env, &aws, &region, &endpoint)?;
                (region, Source::Identity(identity))
            }
            _ => bail!(
                "Set both S3_ACCESS_KEY and S3_SECRET_KEY, or leave both unset for web identity"
            ),
        };
        Ok(Some(Self {
            endpoint: endpoint.trim_end_matches('/').into(),
            bucket,
            region,
            source,
        }))
    }

    fn bucket(&self, credentials: Credentials) -> Result<Arc<Bucket>> {
        let region = Region::Custom {
            region: self.region.clone(),
            endpoint: self.endpoint.clone(),
        };
        Ok(Arc::from(
            Bucket::new(&self.bucket, region, credentials)?.with_path_style(),
        ))
    }

    pub(super) async fn open(&self, clock: Clock) -> Result<MediaStore> {
        match &self.source {
            Source::Static { access, secret } => {
                let credentials = Credentials::new(
                    Some(access.expose()),
                    Some(secret.expose()),
                    None,
                    None,
                    None,
                )?;
                Ok(self.bucket(credentials)?.into())
            }
            Source::Identity(identity) => {
                let client = identity.client()?;
                let session = client.exchange(&clock).await?;
                let (tx, rx) = watch::channel(self.bucket(session.keys)?);
                // The sender owns no receiver, so both the last server clone and
                // the last CLI operation stop the refresh task when dropped.
                tokio::spawn(renew(client, session.refresh_at, clock, tx));
                Ok(MediaStore(rx))
            }
        }
    }
}

#[derive(Clone)]
pub struct MediaStore(watch::Receiver<Arc<Bucket>>);

impl From<Arc<Bucket>> for MediaStore {
    fn from(bucket: Arc<Bucket>) -> Self {
        Self(watch::channel(bucket).1)
    }
}

impl MediaStore {
    pub(crate) fn current(&self) -> Arc<Bucket> {
        self.0.borrow().clone()
    }
}

async fn renew(
    client: identity::Client,
    mut refresh_at: i64,
    clock: Clock,
    tx: watch::Sender<Arc<Bucket>>,
) {
    let mut backoff = 2;
    loop {
        // Check wall time again after a suspended machine resumes. Keep a
        // working session through transient errors. AWS enforces its expiry.
        let delay = refresh_at.saturating_sub(clock.unix()).clamp(0, 60) as u64;
        tokio::select! {
            _ = tx.closed() => return,
            _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
        }
        if refresh_at > clock.unix() {
            continue;
        }
        let result = tokio::select! {
            _ = tx.closed() => return,
            result = client.exchange(&clock) => result,
        };
        match result {
            Ok(session) => {
                let mut next = (**tx.borrow()).clone();
                next.set_credentials(session.keys);
                if tx.send(Arc::new(next)).is_err() {
                    return;
                }
                refresh_at = session.refresh_at;
                backoff = 2;
            }
            Err(error) => {
                tracing::warn!("S3 web identity renewal failed: {error}. Retrying in {backoff}s");
                refresh_at = clock.unix().saturating_add(backoff);
                backoff = (backoff * 2).min(60);
            }
        }
    }
}

#[cfg(test)]
mod tests;
