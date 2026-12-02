//! Direct delivery to the configured application's notification service.
use crate::{
    net_guard,
    outbound::{Outbound, Value},
    secret::Secret,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use jsonwebtoken::{Algorithm, EncodingKey, Header, encode};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use serde_json::{Value as JsonValue, json};
use sha2::{Digest as _, Sha256};
use std::time::Duration;
use tokio::sync::Mutex;
use url::Url;

const APPLE: &str = "https://api.push.apple.com";
const APPLE_SANDBOX: &str = "https://api.sandbox.push.apple.com";
const OAUTH: &str = "https://oauth2.googleapis.com/token";
const FCM: &str = "https://fcm.googleapis.com";
const FCM_SCOPE: &str = "https://www.googleapis.com/auth/firebase.messaging";
const MAX_REPLY: usize = 16 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ApnsInput {
    team_id: String,
    key_id: String,
    topic: String,
    private_key: String,
    #[serde(default)]
    sandbox: bool,
}
#[derive(Deserialize)]
struct FcmInput {
    project_id: String,
    client_email: String,
    private_key: String,
    private_key_id: Option<String>,
}

pub(super) struct Apple {
    team: String,
    kid: String,
    pub topic: String,
    key: EncodingKey,
    sandbox: bool,
    tokens: Mutex<Option<(i64, Secret)>>,
}
pub(super) struct Google {
    pub project: String,
    email: String,
    kid: Option<String>,
    key: EncodingKey,
    tokens: Mutex<Option<(i64, Secret)>>,
}
#[derive(Default)]
pub(crate) struct Providers {
    pub(super) apple: Option<Apple>,
    pub(super) google: Option<Google>,
    // A loopback test can speak the provider protocol without using live credentials.
    #[cfg(test)]
    pub(crate) test_origin: Option<Url>,
}
impl Providers {
    pub(crate) fn configured(apns: Option<&Secret>, fcm: Option<&Secret>) -> anyhow::Result<Self> {
        let apple = apns
            .map(|input| {
                let c: ApnsInput = serde_json::from_str(input.expose())
                    .map_err(|_| anyhow::anyhow!("Invalid PUSH_APNS_CREDENTIALS JSON"))?;
                let apple_id = |s: &str| {
                    s.len() == 10
                        && s.bytes()
                            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                };
                anyhow::ensure!(
                    apple_id(&c.team_id) && apple_id(&c.key_id) && bundle(&c.topic),
                    "Invalid APNs team, key ID or topic"
                );
                let key = EncodingKey::from_ec_pem(c.private_key.as_bytes())
                    .map_err(|_| anyhow::anyhow!("Invalid APNs signing key"))?;
                Ok::<_, anyhow::Error>(Apple {
                    team: c.team_id,
                    kid: c.key_id,
                    topic: c.topic,
                    key,
                    sandbox: c.sandbox,
                    tokens: Mutex::new(None),
                })
            })
            .transpose()?;
        let google = fcm
            .map(|input| {
                let c: FcmInput = serde_json::from_str(input.expose())
                    .map_err(|_| anyhow::anyhow!("Invalid PUSH_FCM_CREDENTIALS JSON"))?;
                anyhow::ensure!(
                    project_id(&c.project_id)
                        && c.client_email.len() <= 254
                        && c.client_email.as_bytes().iter().all(u8::is_ascii)
                        && c.client_email.contains('@'),
                    "Invalid Firebase project or service account email"
                );
                let key = EncodingKey::from_rsa_pem(c.private_key.as_bytes())
                    .map_err(|_| anyhow::anyhow!("Invalid Firebase signing key"))?;
                Ok::<_, anyhow::Error>(Google {
                    project: c.project_id,
                    email: c.client_email,
                    kid: c.private_key_id,
                    key,
                    tokens: Mutex::new(None),
                })
            })
            .transpose()?;
        Ok(Self {
            apple,
            google,
            #[cfg(test)]
            test_origin: None,
        })
    }
    pub(super) fn application(&self, transport: &str) -> Option<&str> {
        match transport {
            "apns" => self.apple.as_ref().map(|a| a.topic.as_str()),
            "fcm" => self.google.as_ref().map(|g| g.project.as_str()),
            _ => None,
        }
    }
    async fn request(&self, url: Url) -> Result<(Outbound, Url), ()> {
        let apple = matches!(
            url.host_str(),
            Some("api.push.apple.com" | "api.sandbox.push.apple.com")
        );
        let mut policy = net_guard::Policy::previews();
        policy.http = net_guard::Http::Never;
        #[cfg(test)]
        let url = if let Some(origin) = &self.test_origin {
            let path = url.path().to_owned();
            let url = origin.join(&path).map_err(|_| ())?;
            let h = url.host_str().ok_or(())?;
            policy.allowed = vec![
                net_guard::AllowedHost::parse(&format!(
                    "{h}:{}",
                    url.port_or_known_default().ok_or(())?
                ))
                .ok_or(())?,
            ];
            policy.http = net_guard::Http::AllowedHostsOnly;
            policy.web_ports_only = false;
            url
        } else {
            url
        };
        let addr = tokio::time::timeout(Duration::from_secs(4), net_guard::check(&url, &policy))
            .await
            .map_err(|_| ())?
            .map_err(|_| ())?;
        let timeout = Duration::from_secs(8);
        let connect = Duration::from_secs(3);
        let client = if apple {
            addr.http2_client(timeout, connect)
        } else {
            addr.client(timeout, connect)
        }
        .map_err(|_| ())?;
        Ok((client, url))
    }
    async fn apple_token(&self, apple: &Apple, now: i64) -> Result<Secret, ()> {
        let mut cache = apple.tokens.lock().await;
        if let Some((_, key)) = cache.as_ref().filter(|(until, _)| *until > now) {
            return Ok(key.clone());
        }
        let mut header = Header::new(Algorithm::ES256);
        header.kid = Some(apple.kid.clone());
        let jwt =
            encode(&header, &json!({"iss":apple.team,"iat":now}), &apple.key).map_err(|_| ())?;
        let key = Secret::new(format!("bearer {jwt}"));
        *cache = Some((now + 48 * 60, key.clone()));
        Ok(key)
    }
    async fn google_token(&self, g: &Google, now: i64) -> Result<Secret, ()> {
        let mut cache = g.tokens.lock().await;
        if let Some((_, token)) = cache.as_ref().filter(|(expires, _)| *expires > now + 60) {
            return Ok(token.clone());
        }
        let mut header = Header::new(Algorithm::RS256);
        header.kid = g.kid.clone();
        let assertion = encode(
            &header,
            &json!({"iss":g.email,"scope":FCM_SCOPE,"aud":OAUTH,"iat":now,"exp":now+3600}),
            &g.key,
        )
        .map_err(|_| ())?;
        let (client, url) = self
            .request(Url::parse(OAUTH).expect("fixed OAuth endpoint"))
            .await?;
        let response = client
            .post(url)
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &assertion),
            ])
            .send()
            .await
            .map_err(|_| ())?;
        if !response.status().is_success() {
            return Err(());
        }
        #[derive(Deserialize)]
        struct Access {
            access_token: String,
            token_type: String,
            expires_in: i64,
        }
        let access: Access = serde_json::from_slice(&bounded(response).await?).map_err(|_| ())?;
        if !access.token_type.eq_ignore_ascii_case("bearer")
            || access.access_token.is_empty()
            || access.expires_in <= 0
        {
            return Err(());
        }
        let token = Secret::new(format!("Bearer {}", access.access_token));
        *cache = Some((now + access.expires_in.min(3600), token.clone()));
        Ok(token)
    }
}

fn bundle(s: &str) -> bool {
    s.len() <= 255
        && s.split('.').count() > 1
        && s.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}
fn project_id(s: &str) -> bool {
    (6..=63).contains(&s.len())
        && s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && s.as_bytes().last().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
pub(super) fn device_token(transport: &str, s: &str) -> bool {
    match transport {
        "apns" => {
            (2..=1024).contains(&s.len())
                && s.len().is_multiple_of(2)
                && s.bytes().all(|b| b.is_ascii_hexdigit())
        }
        "fcm" => {
            s.len() == 22
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }
        _ => false,
    }
}

async fn bounded(mut response: reqwest::Response) -> Result<Vec<u8>, ()> {
    if response
        .content_length()
        .is_some_and(|n| n > MAX_REPLY as u64)
    {
        return Err(());
    }
    let mut bytes = Vec::new();
    while let Some(part) = response.chunk().await.map_err(|_| ())? {
        if bytes.len() + part.len() > MAX_REPLY {
            return Err(());
        }
        bytes.extend_from_slice(&part)
    }
    Ok(bytes)
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::api::push) struct SendOptions {
    pub now: i64,
    pub attempts: i64,
    pub ttl: i64,
    pub high: bool,
    pub bytes: usize,
}
#[derive(Debug, PartialEq, Eq)]
pub(in crate::api::push) enum Sent {
    Accepted,
    Obsolete,
    Retry(i64),
    Drop,
}
#[derive(Serialize)]
pub(in crate::api::push) struct Notice<'a> {
    pub device: &'a str,
    pub tag: &'a str,
    pub path: &'a str,
    pub title: &'a str,
    pub body: &'a str,
    pub fallback: Option<&'a str>,
    pub silent: bool,
    pub read_through: Option<i64>,
}
impl Notice<'_> {
    fn fits(&self, transport: &str, recipient: &str, ttl: i64, high: bool, bytes: usize) -> bool {
        let data = if transport == "apns" {
            self.apns()
        } else {
            self.fcm(recipient, ttl, high)
        };
        serde_json::to_vec(&data).is_ok_and(|v| v.len() <= bytes.min(4096))
    }
    fn apns(&self) -> JsonValue {
        let mut aps = json!({"alert":{"title":self.title,"body":self.fallback.unwrap_or(self.body)},
            "thread-id":format!("{}/{}",self.device,self.tag),"mutable-content":1});
        if !self.silent {
            aps["sound"] = "default".into()
        }
        let mut data = json!({"aps":aps,"rchat_device":self.device,"rchat_tag":self.tag,"rchat_path":self.path,"rchat_read_through":self.read_through});
        if self.fallback.is_some() {
            data["rchat_preview"] = self.body.into()
        }
        data
    }
    fn fcm(&self, installation: &str, ttl: i64, high: bool) -> JsonValue {
        let mut data = json!({"rchat_device":self.device,"rchat_tag":self.tag,"rchat_path":self.path,
            "rchat_title":self.title,"rchat_body":self.fallback.unwrap_or(self.body),"rchat_sound":if self.silent {"0"} else {"1"}});
        if let Some(mark) = self.read_through {
            data["rchat_read_through"] = mark.to_string().into()
        }
        if self.fallback.is_some() {
            data["rchat_preview"] = self.body.into()
        }
        json!({"message":{"fid":installation,"data":data,
            "android":{"priority":if high{"HIGH"}else{"NORMAL"},"ttl":format!("{ttl}s")}}})
    }
}

impl Providers {
    pub(super) async fn send(
        &self,
        transport: &str,
        token: &str,
        mut notice: Notice<'_>,
        options: SendOptions,
    ) -> Sent {
        let SendOptions {
            now,
            attempts,
            ttl,
            high,
            bytes,
        } = options;
        if !notice.fits(transport, token, ttl, high, bytes) {
            notice.body = notice.fallback.unwrap_or("New notification");
            notice.fallback = None;
            if !notice.fits(transport, token, ttl, high, bytes) {
                notice.body = "New notification";
                notice.path = "/";
                notice.read_through = None;
                if !notice.fits(transport, token, ttl, high, bytes) {
                    return Sent::Drop;
                }
            }
        }
        if !device_token(transport, token) {
            return Sent::Obsolete;
        }
        let response = match transport {
            "apns" => {
                let Some(a) = &self.apple else {
                    return Sent::Drop;
                };
                let base = if a.sandbox { APPLE_SANDBOX } else { APPLE };
                let uri = Url::parse(base)
                    .expect("fixed Apple origin")
                    .join(&format!("/3/device/{token}"))
                    .expect("validated device token");
                let Ok((http, url)) = self.request(uri).await else {
                    return Sent::Retry(now + 10);
                };
                let Ok(auth) = self.apple_token(a, now).await else {
                    return Sent::Retry(now + 60);
                };
                let topic = Secret::new(a.topic.clone());
                let collapse = Secret::new(
                    URL_SAFE_NO_PAD
                        .encode(Sha256::digest(format!("{}/{}", notice.device, notice.tag))),
                );
                http.post(url)
                    .header("Authorization", Value::Secret(&auth))
                    .header("apns-topic", Value::Secret(&topic))
                    .header("apns-collapse-id", Value::Secret(&collapse))
                    .header(
                        "apns-expiration",
                        Value::Number(if ttl == 0 { 0 } else { now + ttl }),
                    )
                    .header("apns-priority", Value::Number(if high { 10 } else { 5 }))
                    .header("apns-push-type", Value::Fixed("alert"))
                    .header("Content-Type", Value::Fixed("application/json"))
                    .body(serde_json::to_vec(&notice.apns()).expect("native notice"))
                    .send()
                    .await
            }
            "fcm" => {
                let Some(g) = &self.google else {
                    return Sent::Drop;
                };
                let Ok(auth) = self.google_token(g, now).await else {
                    return Sent::Retry(now + 60);
                };
                let uri = Url::parse(FCM)
                    .expect("fixed Firebase origin")
                    .join(&format!("/v1/projects/{}/messages:send", g.project))
                    .expect("validated Firebase project");
                let Ok((http, url)) = self.request(uri).await else {
                    return Sent::Retry(now + 10);
                };
                http.post(url)
                    .header("Authorization", Value::Secret(&auth))
                    .header("Content-Type", Value::Fixed("application/json"))
                    .body(serde_json::to_vec(&notice.fcm(token, ttl, high)).expect("native notice"))
                    .send()
                    .await
            }
            _ => return Sent::Drop,
        };
        let Ok(response) = response else {
            return Sent::Retry(now + 10);
        };
        let status = response.status();
        if status.is_success() {
            return Sent::Accepted;
        }
        if status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS {
            let scale = 1_i64 << (attempts.clamp(1, 4) - 1);
            let delay = if status == StatusCode::TOO_MANY_REQUESTS {
                60
            } else {
                15
            } * scale;
            let hinted = crate::api::push::retry::retry_at(response.headers(), now, delay);
            // Firebase requires exponential backoff and at least a minute after a quota refusal.
            return Sent::Retry(if transport == "fcm" {
                hinted.max(now + delay)
            } else {
                hinted
            });
        }
        let error = bounded(response)
            .await
            .ok()
            .and_then(|b| serde_json::from_slice::<JsonValue>(&b).ok());
        let reason = error
            .as_ref()
            .and_then(|x| x.get("reason"))
            .and_then(JsonValue::as_str);
        if transport == "apns" {
            if status == StatusCode::GONE
                || (status == StatusCode::BAD_REQUEST
                    && matches!(reason, Some("BadDeviceToken" | "DeviceTokenNotForTopic")))
            {
                return Sent::Obsolete;
            }
            if reason == Some("ExpiredProviderToken")
                && let Some(a) = &self.apple
            {
                *a.tokens.lock().await = None;
                return Sent::Retry(now + 1);
            }
        } else {
            let unregistered = error
                .as_ref()
                .and_then(|v| v.pointer("/error/details"))
                .and_then(JsonValue::as_array)
                .is_some_and(|all| all.iter().any(|v| v["errorCode"] == "UNREGISTERED"));
            if status == StatusCode::NOT_FOUND && unregistered {
                return Sent::Obsolete;
            }
            if status == StatusCode::UNAUTHORIZED
                && let Some(g) = &self.google
            {
                *g.tokens.lock().await = None;
                return Sent::Retry(now + 1);
            }
        }
        Sent::Drop
    }
}

#[cfg(test)]
mod tests;
