//! Shared route cooldowns and one message bucket across all of a client's clones.
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::time::Duration;

use reqwest::{
    Method, Request,
    header::{HeaderMap, RETRY_AFTER},
};
use tokio::{
    sync::{Mutex, OnceCell},
    time::{Instant, sleep_until},
};

use crate::{
    Client, Error, Response, Result,
    api::InstanceInfo,
    call::{self, Payload},
    wire::bucket::{Policy, Single},
};

const MAX_RETRIES: usize = 2;
const MAX_WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(crate) struct Pace {
    hasher: RandomState,
    waits: Mutex<HashMap<u64, Instant>>,
    messages: OnceCell<MessageLimits>,
}

struct MessageLimits {
    chars: usize,
    bucket: Mutex<Option<Single>>,
}

fn message(method: &Method, parts: &[&str]) -> bool {
    matches!(
        (method, parts),
        (
            &Method::POST,
            ["channels", _, "messages" | "guest-messages"]
                | ["dms", _, "messages"]
                | ["messages", _, "thread"]
        ) | (&Method::PUT, ["dms", _, "seal"])
    )
}

fn delay(headers: &HeaderMap, now_ms: i64) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds));
    }
    let at = rchat_pow::client::http_date_ms(value)?;
    Some(Duration::from_millis(
        at.saturating_sub(now_ms).max(0) as u64
    ))
}

impl Pace {
    async fn limits(&self, client: &Client) -> Result<&MessageLimits> {
        self.messages
            .get_or_try_init(|| async {
                let parts = ["instance"];
                let request =
                    client.prepare(Method::GET, &parts, &[], HeaderMap::new(), Payload::Empty)?;
                let response = self.send(client, &parts, request).await?;
                let limits = call::json::<InstanceInfo>(response.value)?.limits;
                let policy = match (limits.message_rate_burst, limits.message_rate_per_minute) {
                    (Some(burst), Some(rate)) if burst > 0 && rate > 0 => {
                        let burst = burst.try_into().map_err(|_| Error::Decode)?;
                        let rate = rate.try_into().map_err(|_| Error::Decode)?;
                        Some(Single::new(Policy::per_minute(burst, rate), Instant::now()))
                    }
                    _ => None,
                };
                Ok(MessageLimits {
                    chars: limits.message_chars.try_into().map_err(|_| Error::Decode)?,
                    bucket: Mutex::new(policy),
                })
            })
            .await
    }

    pub(crate) async fn validate(&self, client: &Client, content: &str) -> Result<()> {
        if content.trim().is_empty()
            || !rchat_content::within_limit(content, self.limits(client).await?.chars)
        {
            return Err(Error::Content);
        }
        Ok(())
    }

    async fn message(&self, client: &Client) -> Result<()> {
        let mut guard = self.limits(client).await?.bucket.lock().await;
        if let Some(single) = guard.as_mut() {
            while !single.take(1., Instant::now()) {
                let at = single.ready_at(1., Instant::now()).ok_or(Error::Decode)?;
                sleep_until(at).await;
            }
        }
        Ok(())
    }

    async fn wait(&self, key: u64) {
        loop {
            let until = {
                let mut waits = self.waits.lock().await;
                waits.retain(|_, at| *at > Instant::now());
                waits.get(&key).copied()
            };
            match until {
                Some(at) => sleep_until(at).await,
                None => return,
            }
        }
    }

    pub async fn request(
        &self,
        client: &Client,
        parts: &[&str],
        request: Request,
    ) -> Result<Response<Vec<u8>>> {
        if message(request.method(), parts) {
            self.message(client).await?;
        }
        self.send(client, parts, request).await
    }

    async fn send(
        &self,
        client: &Client,
        parts: &[&str],
        mut request: Request,
    ) -> Result<Response<Vec<u8>>> {
        let key = self.hasher.hash_one((request.method(), parts));
        let read = matches!(*request.method(), Method::GET | Method::HEAD);
        let mut retried = 0;
        loop {
            self.wait(key).await;
            if client.is_ended() {
                return Err(Error::Credential);
            }
            let backup = request.try_clone();
            let response = if parts.first() == Some(&"pow") {
                client.exchange(parts, request).await?
            } else {
                client.trust().send(client, parts, request).await?
            };
            let status = response.status().as_u16();
            if !matches!(status, 429 | 503) || response.headers().contains_key("x-trust-required") {
                return Client::response(response).await;
            }
            let header = delay(response.headers(), client.server_time_ms());
            let result = Client::response(response).await;
            let reason = match &result {
                Err(Error::Api(e)) => e
                    .api
                    .body
                    .reason
                    .as_ref()
                    .and_then(|r| r.retry_after)
                    .map(Duration::from_secs),
                _ => None,
            };
            let Some(wait) = header.max(reason) else {
                return result;
            };
            if wait > MAX_WAIT {
                return result;
            }
            let at = Instant::now() + wait.max(Duration::from_millis(10));
            {
                let mut waits = self.waits.lock().await;
                waits
                    .entry(key)
                    .and_modify(|until| *until = (*until).max(at))
                    .or_insert(at);
            }
            // Only a definite rate refusal can replay a write. A network error or
            // unavailable upstream leaves its outcome unknown.
            if retried == MAX_RETRIES || (!read && status != 429) {
                return result;
            }
            let Some(next) = backup else { return result };
            request = next;
            retried += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Json, Router, routing::get};
    use serde_json::{Value, json};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::net::TcpListener;

    #[test]
    fn dates_are_measured_from_the_instances_clock() {
        let mut headers = HeaderMap::new();
        headers.insert(
            RETRY_AFTER,
            "Sun, 06 Nov 1994 08:49:37 GMT".parse().unwrap(),
        );
        assert_eq!(delay(&headers, 784111775000), Some(Duration::from_secs(2)));
        headers.insert(RETRY_AFTER, "2".parse().unwrap());
        assert_eq!(delay(&headers, 0), Some(Duration::from_secs(2)));
    }

    #[tokio::test]
    async fn a_capacity_response_and_a_rate_response_each_delay_the_next_request() {
        let times = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = times.clone();
        let requests = Arc::new(AtomicUsize::new(0));
        let app = Router::new().route(
            "/api/v1/test",
            get(move || async move {
                recorded.lock().unwrap().push(Instant::now());
                let mut headers = HeaderMap::new();
                let (status, data) = match requests.fetch_add(1, Ordering::SeqCst) {
                    0 => {
                        headers.insert(RETRY_AFTER, "1".parse().unwrap());
                        (503, json!({"error":"busy"}))
                    }
                    1 => (
                        429,
                        json!({"error":"wait","reason":{"kind":"rate","retry_after":1}}),
                    ),
                    _ => (200, json!({"ok":true})),
                };
                (
                    reqwest::StatusCode::from_u16(status).unwrap(),
                    headers,
                    Json(data),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::builder(format!("http://{}", listener.local_addr().unwrap()))
            .build()
            .unwrap();
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let answer = client
            .request::<Value>(Method::GET, &["test"], &[], None)
            .await
            .unwrap();
        assert_eq!(answer.value["ok"], true);
        let times = times.lock().unwrap();
        assert_eq!(times.len(), 3);
        assert!(
            times
                .windows(2)
                .all(|w| w[1] - w[0] >= Duration::from_secs(1))
        );
        task.abort();
    }
}
