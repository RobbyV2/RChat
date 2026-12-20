//! AWS AssumeRoleWithWebIdentity. The projected token can only go to the
//! partition's STS endpoint. Neither a storage URL nor a redirect selects it.
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use rchat_settings::{Env, items as st};
use s3::creds::Credentials;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use zeroize::Zeroizing;

use crate::{clock::Clock, outbound::Outbound, secret::Secret};

const TOKEN_LIMIT: usize = 20_000;
const REPLY_LIMIT: usize = 64 * 1024;
const REFRESH_EARLY: i64 = 5 * 60;

#[derive(Clone)]
pub(super) struct Identity {
    role: Secret,
    file: PathBuf,
    endpoint: String,
}

fn partition(region: &str) -> Result<(&'static str, &'static str)> {
    let valid = region.len() <= 48
        && region.split('-').count() >= 3
        && region.split('-').all(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
        && region
            .rsplit('-')
            .next()
            .is_some_and(|n| n.bytes().all(|c| c.is_ascii_digit()));
    if !valid {
        bail!("Use an AWS region name in AWS_REGION and S3_REGION");
    }
    Ok(if region.starts_with("cn-") {
        ("aws-cn", "amazonaws.com.cn")
    } else if region.starts_with("us-gov-") {
        ("aws-us-gov", "amazonaws.com")
    } else {
        ("aws", "amazonaws.com")
    })
}

impl Identity {
    pub(super) fn load(env: &Env<'_>, aws: &str, region: &str, endpoint: &str) -> Result<Self> {
        let (scope, suffix) = partition(aws)?;
        if partition(region)?.0 != scope {
            bail!("AWS_REGION and S3_REGION must belong to the same AWS partition");
        }
        let role = env
            .raw(&st::AWS_ROLE_ARN.setting)
            .context("S3 web identity needs AWS_ROLE_ARN")?;
        let file = env
            .raw(&st::AWS_WEB_IDENTITY_TOKEN_FILE.setting)
            .context("S3 web identity needs AWS_WEB_IDENTITY_TOKEN_FILE")?;
        let valid = role
            .strip_prefix(&format!("arn:{scope}:iam::"))
            .and_then(|value| value.split_once(":role/"))
            .is_some_and(|(account, name)| {
                account.len() == 12
                    && account.bytes().all(|b| b.is_ascii_digit())
                    && !name.is_empty()
                    && name.len() <= 576
                    && !name.ends_with('/')
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"/_+=,.@-".contains(&b))
            });
        if !valid {
            bail!("Use a role ARN for the selected AWS partition in AWS_ROLE_ARN");
        }
        // The signed storage requests also contain a session token. Never send
        // it to a third-party compatible store, an HTTP endpoint or a URL prefix.
        let s3 = endpoint.strip_suffix('/').unwrap_or(endpoint);
        if s3 != format!("https://s3.{region}.{suffix}")
            && !(scope == "aws" && region == "us-east-1" && s3 == "https://s3.amazonaws.com")
        {
            bail!("For web identity set S3_ENDPOINT to https://s3.{region}.{suffix}");
        }
        let global = scope == "aws" && env.choice(&st::AWS_STS_REGIONAL_ENDPOINTS)? == "legacy";
        let endpoint = if global {
            "https://sts.amazonaws.com/".to_string()
        } else {
            format!("https://sts.{aws}.{suffix}/")
        };
        Ok(Self {
            role: Secret::new(role),
            file: file.into(),
            endpoint,
        })
    }

    pub(super) fn client(&self) -> Result<Client> {
        let http = crate::net_guard::operator_client(
            [self.endpoint.as_str()],
            Duration::from_secs(15),
            Some(Duration::from_secs(5)),
        )?;
        Ok(Client {
            http,
            identity: self.clone(),
        })
    }

    #[cfg(test)]
    pub(super) fn test_endpoint(&mut self, endpoint: String) {
        self.endpoint = endpoint;
    }

    #[cfg(test)]
    pub(super) fn endpoint(&self) -> &str {
        &self.endpoint
    }

    async fn token(&self) -> Result<Zeroizing<String>> {
        let mut value = Zeroizing::new(String::new());
        let file = tokio::fs::File::open(&self.file)
            .await
            .map_err(|_| anyhow::anyhow!("Cannot open AWS_WEB_IDENTITY_TOKEN_FILE"))?;
        file.take((TOKEN_LIMIT + 1) as u64)
            .read_to_string(&mut value)
            .await
            .map_err(|_| anyhow::anyhow!("Cannot read AWS_WEB_IDENTITY_TOKEN_FILE"))?;
        if value.len() > TOKEN_LIMIT
            || value.trim().is_empty()
            || !value.trim().bytes().all(|c| c.is_ascii_graphic())
        {
            bail!("AWS_WEB_IDENTITY_TOKEN_FILE must contain one token of at most 20000 bytes");
        }
        Ok(value)
    }
}

pub(super) struct Client {
    http: Outbound,
    identity: Identity,
}

pub(super) struct Session {
    pub(super) keys: Credentials,
    pub(super) refresh_at: i64,
}

impl Client {
    pub(super) async fn exchange(&self, clock: &Clock) -> Result<Session> {
        let identity = &self.identity;
        // Reopen on every request. Kubernetes rotates this file by replacing
        // a symlink while the process is running.
        let token = tokio::time::timeout(Duration::from_secs(5), identity.token())
            .await
            .context("Reading AWS_WEB_IDENTITY_TOKEN_FILE timed out")??;
        let mut response = self
            .http
            .post(&identity.endpoint)
            .form(&[
                ("Action", "AssumeRoleWithWebIdentity"),
                ("RoleArn", identity.role.expose().as_str()),
                ("RoleSessionName", "rchat-media"),
                ("Version", "2011-06-15"),
                ("WebIdentityToken", token.trim()),
            ])
            .send()
            .await
            .map_err(|_| anyhow::anyhow!("Cannot reach AWS STS"))?;
        if !response.status().is_success() {
            bail!(
                "AWS STS refused web identity (HTTP {})",
                response.status().as_u16()
            );
        }
        let mut body = Zeroizing::new(Vec::new());
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow::anyhow!("Could not read the AWS STS reply"))?
        {
            if chunk.len() > REPLY_LIMIT - body.len() {
                bail!("AWS STS reply exceeded 64 KiB");
            }
            body.extend_from_slice(&chunk);
        }
        decode(&body, clock.unix())
    }
}

#[derive(Deserialize)]
struct Reply {
    #[serde(rename = "AssumeRoleWithWebIdentityResult")]
    result: Issued,
}

#[derive(Deserialize)]
struct Issued {
    #[serde(rename = "Credentials")]
    credentials: Temporary,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Temporary {
    access_key_id: Secret,
    secret_access_key: Secret,
    session_token: Secret,
    expiration: String,
}

fn decode(body: &[u8], now: i64) -> Result<Session> {
    // Decoder messages can contain body fragments and must never reach logs.
    let reply: Reply = quick_xml::de::from_reader(body)
        .map_err(|_| anyhow::anyhow!("Invalid AWS STS credentials reply"))?;
    let Temporary {
        access_key_id,
        secret_access_key,
        session_token,
        expiration,
    } = reply.result.credentials;
    let expires = chrono::DateTime::parse_from_rfc3339(&expiration)
        .map_err(|_| anyhow::anyhow!("Invalid AWS STS session expiry"))?
        .timestamp();
    let refresh_at = expires.saturating_sub(REFRESH_EARLY);
    if refresh_at <= now {
        bail!("AWS STS session expires in five minutes or less. Check the system clock");
    }
    for part in [&access_key_id, &secret_access_key, &session_token] {
        if part.expose().is_empty() || !part.expose().bytes().all(|b| b.is_ascii_graphic()) {
            bail!("AWS STS returned incomplete credentials");
        }
    }
    // Supply all values directly so the SDK never searches local profiles,
    // the metadata service or an unrelated ambient credential provider.
    let keys = Credentials::new(
        Some(access_key_id.expose()),
        Some(secret_access_key.expose()),
        None,
        Some(session_token.expose()),
        None,
    )?;
    Ok(Session { keys, refresh_at })
}
