//! A successful decode confirms support for this connection's instance.
//! Replies still select their own representation on every operation.
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use rchat_fed::pb::api;
use reqwest::{
    Method, Request, Response, StatusCode,
    header::{ACCEPT, CONTENT_LENGTH, CONTENT_TYPE, HeaderValue},
};

use super::{Error, Result, refusal};

#[derive(Clone, Default)]
pub(super) struct Negotiation(Arc<AtomicBool>);

// The generated operation table does not expose the response format. Keep
// files, exports, streams and empty replies opaque, even when a downloaded
// file itself has the API media type. Checked against OpenAPI below.
fn json_answer(method: &Method, parts: &[&str]) -> bool {
    match *method {
        Method::HEAD => false,
        Method::GET => !matches!(
            parts,
            ["admin", "config" | "reports", "export"]
                | ["admin", "e2ee", "compliance", "export"]
                | ["applications", _, "icon"]
                | ["apps", _, "sheets", _, "export"]
                | ["auth", "oidc", _, "callback" | "start"]
                | ["avatars", ..]
                | ["channels", _, "messages.rss"]
                | ["e2ee", "groups", _, "tree"]
                | ["fed", "invites", _, _, "icon"]
                | ["fed", "profiles", _, _, "avatar"]
                | ["gifs", "file"]
                | ["link_previews", "image"]
                | ["me", "p2p_backup", _]
                | ["me", "p2p_backup", _, "versions", _]
                | ["media", _]
                | ["messages", _, "embeds", _, "image"]
                | ["move", "relay"]
                | ["p2p", "pipe"]
                | ["relay", "stream"]
                | ["remote", _, "media", _]
                | ["rooms", _, "channels", _, "messages.rss"]
                | ["servers", _, "reports", "export"]
                | ["sfu", "ws"]
                | ["users", _, "posts.rss"]
                | ["users", _, "posts", _, "media"]
                | ["widgets", _, "framing"]
                | ["ws", ..]
        ),
        Method::POST => !matches!(
            parts,
            ["admin", "pow", "rotate"]
                | ["apps", _, "signals"]
                | ["auth", "oidc", _, "backchannel_logout"]
                | ["media", _, "device-pins"]
                | ["media", _, "device-pins" | "ipfs", _, "open"]
                | ["pow", "pass"]
                | ["push", "peer_wake"]
        ),
        _ => true,
    }
}

impl Negotiation {
    pub(super) fn prepare(&self, parts: &[&str], request: &mut Request) -> bool {
        let method = request.method();
        // Public incoming webhooks retain their own JSON contract. The
        // literal /token route resets a hook's token for the account owner.
        if matches!(parts, ["webhooks", ..])
            || (*method == Method::POST
                && matches!(parts, ["p2p", "hooks", _, token] if *token != "token"))
        {
            return false;
        }
        let asked = json_answer(method, parts);
        if asked {
            request
                .headers_mut()
                .insert(ACCEPT, HeaderValue::from_static(api::ACCEPT));
        }
        // Only replace ordinary JSON. Oversized or otherwise unrepresentable
        // documents use their original body without a second HTTP attempt.
        if self.0.load(Ordering::Relaxed)
            && request
                .headers()
                .get(CONTENT_TYPE)
                .is_some_and(|v| v == "application/json")
            && let Some(json) = request.body().and_then(reqwest::Body::as_bytes)
            && let Some(wire) = api::encode(json, api::MAX_BYTES)
        {
            request.headers_mut().remove(CONTENT_LENGTH);
            request
                .headers_mut()
                .insert(CONTENT_TYPE, HeaderValue::from_static(api::MEDIA_TYPE));
            *request.body_mut() = Some(wire.into());
        }
        asked
    }

    pub(super) fn received(&self, asked: bool, response: &mut Response) {
        if response.status() == StatusCode::UNSUPPORTED_MEDIA_TYPE {
            self.0.store(false, Ordering::Relaxed);
        }
        if asked
            && response
                .headers()
                .get(CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.split(';').next())
                .is_some_and(|v| v.trim().eq_ignore_ascii_case(api::MEDIA_TYPE))
        {
            response.extensions_mut().insert(self.clone());
        }
    }

    pub(super) fn decode(&self, status: StatusCode, bytes: &[u8], limit: usize) -> Result<Vec<u8>> {
        let json = api::decode(bytes, limit).ok_or_else(|| {
            if status.is_success() {
                Error::Decode
            } else {
                refusal(status.as_u16(), &[])
            }
        })?;
        if status != StatusCode::UNSUPPORTED_MEDIA_TYPE && !status.is_redirection() {
            self.0.store(true, Ordering::Relaxed);
        }
        Ok(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Client, api::OPS, call::Payload};
    use reqwest::header::HeaderMap;
    use serde_json::{Value, json};

    #[test]
    fn a_write_beyond_the_document_limit_uses_the_original_json() {
        let client = Client::builder("https://chat.example").build().unwrap();
        let negotiated = Negotiation::default();
        negotiated.0.store(true, Ordering::Relaxed);
        let body = json!({"values": "x".repeat(api::MAX_BYTES)});
        let parts = ["apps", "1", "signals"];
        let mut request = client
            .prepare(
                Method::POST,
                &parts,
                &[],
                HeaderMap::new(),
                Payload::json(&body).unwrap(),
            )
            .unwrap();
        negotiated.prepare(&parts, &mut request);
        assert_eq!(request.headers()[CONTENT_TYPE], "application/json");
        assert_eq!(
            request.body().unwrap().as_bytes().unwrap(),
            serde_json::to_vec(&body).unwrap()
        );
    }

    #[test]
    fn generated_operations_match_their_openapi_formats() {
        let doc: Value =
            serde_json::from_slice(include_bytes!("../../../../assets/openapi.json")).unwrap();
        let client = Client::builder("https://chat.example").build().unwrap();
        let negotiated = Negotiation::default();
        negotiated.0.store(true, Ordering::Relaxed);
        let mut counts = (0, 0, 0);
        for op in OPS {
            let schema = &doc["paths"][format!("/api/v1{}", op.path)]
                [op.method.as_str().to_ascii_lowercase()];
            assert_eq!(schema["operationId"], op.id);
            let external = matches!(
                op.id,
                "execute"
                    | "edit_hook_message"
                    | "webhook_info"
                    | "delete_hook_message"
                    | "execute_hook"
            );
            let json = schema["requestBody"]["content"]["application/json"].is_object();
            // The generated JSON decoders cover 200 and 201.
            let answer = ["200", "201"]
                .into_iter()
                .any(|code| schema["responses"][code]["content"]["application/json"].is_object());
            let parts: Vec<_> = op.path.trim_start_matches('/').split('/').collect();
            let body = if json {
                Payload::json(&json!({"field": null})).unwrap()
            } else {
                Payload::Empty
            };
            let mut request = client
                .prepare(op.method.clone(), &parts, &[], HeaderMap::new(), body)
                .unwrap();
            negotiated.prepare(&parts, &mut request);
            let sent = request
                .headers()
                .get(CONTENT_TYPE)
                .is_some_and(|v| v == api::MEDIA_TYPE);
            let asked = request
                .headers()
                .get(ACCEPT)
                .is_some_and(|v| v == api::ACCEPT);
            assert_eq!(
                (sent, asked),
                (json && !external, answer && !external),
                "{}",
                op.id
            );
            counts.0 += usize::from(sent);
            counts.1 += usize::from(asked);
            counts.2 += usize::from(sent || asked);
        }
        assert!(counts.0 >= 342 && counts.1 >= 831 && counts.2 >= 835);
    }
}
