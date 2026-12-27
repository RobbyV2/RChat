use std::time::Duration;

use axum::http::StatusCode;
use rchat_netcard::CARD_MAX;
use rchat_netguard::client::Origin;
use tokio::sync::Semaphore;
use url::Url;

use super::{ResolvedName, not_found, verify};
use crate::api::ApiError;
use crate::net_guard::{self, Policy};
use crate::state::AppState;

const RECORD_MAX: usize = 8 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);
static LOOKUPS: Semaphore = Semaphore::const_new(16);

fn unavailable() -> ApiError {
    ApiError::unavailable("ArNS lookup unavailable. Try again later.", Some(5))
}

fn invalid() -> ApiError {
    ApiError::unavailable_at(
        StatusCode::BAD_GATEWAY,
        "The ArNS answer could not be verified",
    )
}

async fn fetch(state: &AppState, url: Url, max: usize) -> Result<Vec<u8>, ApiError> {
    if state.instance.serves(&url) || state.domains.serves(&url) {
        return Err(unavailable());
    }
    let mut policy = Policy::issuers();
    policy.web_ports_only = true;
    policy.own_hosts = state
        .instance
        .allowed_hosts
        .iter()
        .map(|h| h.name.clone())
        .collect();
    let checked = net_guard::check(&url, &policy)
        .await
        .map_err(|_| unavailable())?;
    let client = checked
        .client(TIMEOUT, Duration::from_secs(4))
        .map_err(|_| unavailable())?;
    let mut response = client.get(url).send().await.map_err(|_| unavailable())?;
    match response.status() {
        StatusCode::OK => {}
        StatusCode::NOT_FOUND => return Err(not_found()),
        _ => return Err(unavailable()),
    }
    if response
        .content_length()
        .is_some_and(|size| size > max as u64)
    {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| unavailable())? {
        if chunk.len() > max - bytes.len() {
            return Err(invalid());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn lookup<F, Fut>(
    gateways: &[Origin],
    name: &str,
    get: F,
    now: impl Fn() -> i64,
) -> Result<ResolvedName, ApiError>
where
    F: Fn(Url, usize) -> Fut,
    Fut: Future<Output = Result<Vec<u8>, ApiError>>,
{
    // Do not disclose the name to more than two gateways. No URL in
    // either response (or the signed card) is ever used as a destination.
    let [first, second, ..] = gateways else {
        return Err(not_found());
    };
    if first == second || !verify::arns_name(name) {
        return Err(invalid());
    }
    let disagree = || {
        ApiError::unavailable_at(
            StatusCode::BAD_GATEWAY,
            format!("ArNS gateways disagree about {name}. Try again later."),
        )
    };
    let record = |gateway: &Origin| {
        let url = gateway
            .path(["ar-io", "resolver", "records", name])
            .ok_or_else(invalid)?;
        Ok::<_, ApiError>(get(url, RECORD_MAX))
    };
    let (a, b) = tokio::try_join!(record(first)?, record(second)?)?;
    let id = verify::transaction(name, &a).ok_or_else(invalid)?;
    if verify::transaction(name, &b).ok_or_else(invalid)? != id {
        return Err(disagree());
    }
    let data = |gateway: &Origin| {
        let url = gateway.path(["raw", id.as_str()]).ok_or_else(invalid)?;
        Ok::<_, ApiError>(get(url, CARD_MAX))
    };
    let (a, b) = tokio::try_join!(data(first)?, data(second)?)?;
    if a != b {
        return Err(disagree());
    }
    verify::anchor(name, id, &a, &b, now()).ok_or_else(invalid)
}

pub(super) async fn resolve(state: &AppState, name: &str) -> Result<ResolvedName, ApiError> {
    if !state.cards.arns() || name.ends_with(".eth") {
        return Err(not_found());
    }
    if !verify::arns_name(name) {
        return Err(ApiError::invalid("Invalid ArNS name", "name"));
    }
    let _slot = LOOKUPS.try_acquire().map_err(|_| unavailable())?;
    tokio::time::timeout(
        TIMEOUT,
        lookup(
            &state.cards.gateways,
            name,
            |url, max| fetch(state, url, max),
            || state.clock.unix(),
        ),
    )
    .await
    .map_err(|_| unavailable())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use std::sync::Mutex;

    #[tokio::test]
    async fn a_lookup_uses_only_the_configured_gateways_even_for_the_signed_card() {
        use super::super::{Config, publish};
        use crate::api::test_util::each_db;
        use crate::instance::Instance;
        for (mut state, temp) in each_db("card_arns").await {
            state.cards = Config::parse(true, 7, true, Some("a.example,b.example"))
                .unwrap()
                .with_client_cid(Some(&rchat_netcard::raw_cid(b"web client")))
                .unwrap();
            state.instance = Instance::ephemeral_at("https://chat.example");
            let anchor = publish::get(&state, true, None).await.unwrap();
            let id = URL_SAFE_NO_PAD.encode([3; 32]);
            let record = serde_json::to_vec(&serde_json::json!({
                "resolvedId": id, "name": "chat_ar", "url": "https://untrusted.example/anything"
            }))
            .unwrap();
            let requested = Mutex::new(Vec::new());
            let get = |url: Url, max| {
                assert!(state.cards.gateways.iter().any(|g| g.owns(&url)));
                let result = if url.path() == "/ar-io/resolver/records/chat_ar" {
                    assert_eq!(max, RECORD_MAX);
                    record.clone()
                } else {
                    assert_eq!(url.path(), format!("/raw/{id}"));
                    assert_eq!(max, CARD_MAX);
                    anchor.bytes.to_vec()
                };
                requested.lock().unwrap().push(url);
                std::future::ready(Ok(result))
            };
            let result = lookup(&state.cards.gateways, "chat_ar", get, || state.clock.unix())
                .await
                .unwrap();
            assert_eq!(result.card, anchor.info.cid);
            assert_eq!(result.transaction_id, id);
            assert_eq!(result.primary, "https://chat.example");
            assert_eq!(requested.lock().unwrap().len(), 4);
            assert_eq!(
                resolve(&state, "chat.eth").await.unwrap_err().status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                resolve(&state, "../chat").await.unwrap_err().status(),
                StatusCode::BAD_REQUEST
            );
            temp.done(state).await;
        }
    }

    #[tokio::test]
    async fn disagreeing_transactions_do_not_trigger_any_data_fetch() {
        let gateways = ["a.example", "b.example"].map(|host| Origin::parse(host).unwrap());
        let requested = Mutex::new(Vec::new());
        let get = |url: Url, max: usize| {
            assert_eq!(max, RECORD_MAX);
            assert_eq!(url.path(), "/ar-io/resolver/records/chat_ar");
            let id = URL_SAFE_NO_PAD.encode([u8::from(gateways[0].owns(&url)); 32]);
            requested.lock().unwrap().push(url);
            std::future::ready(Ok(serde_json::to_vec(
                &serde_json::json!({"resolvedId": id}),
            )
            .unwrap()))
        };
        let error = lookup(&gateways, "chat_ar", get, || 0).await.unwrap_err();
        assert_eq!(error.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            error.error(),
            "ArNS gateways disagree about chat_ar. Try again later."
        );
        assert_eq!(requested.lock().unwrap().len(), 2);
    }
}
