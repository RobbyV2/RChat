//! Only the private listener owns a profile. The browser seals a snapshot of
//! its Web Storage with the page key before sending it, even on loopback. A
//! replacement listener never receives a plaintext credential from a live tab.
use super::{Exit, Result, WebFolder, exact};
use axum::{
    body::{Bytes, to_bytes},
    extract::Request,
    http::{Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rchat_cli_core::account::web::MAX_SECRETS;
use rchat_crypto::{
    aead::{self, Aead},
    hash::sha256,
    random,
};
use std::sync::Arc;
use tokio::sync::Mutex;
use zeroize::Zeroizing;

pub(super) struct Page {
    key: Zeroizing<[u8; 32]>,
    folder: Option<Arc<WebFolder>>,
    snapshot: Mutex<Snapshot>,
    // Tab handoffs such as SSO verifiers must never survive the CLI.
    tabs: Mutex<Snapshot>,
}

struct Snapshot {
    bytes: Bytes,
    tag: String,
}

impl Snapshot {
    fn new(bytes: Bytes) -> Self {
        let tag = format!("\"{}\"", STANDARD.encode(sha256(&bytes)));
        Self { bytes, tag }
    }
}

const LOCAL: &[u8] = b"rchat-cli-web:local:v1";
const TABS: &[u8] = b"rchat-cli-web:tabs:v1";

fn authentic(key: &[u8; 32], bytes: &[u8], context: &[u8]) -> bool {
    let Some((nonce, ciphertext)) = bytes.split_at_checked(24) else {
        return false;
    };
    aead::open(Aead::XChaCha20Poly1305, key, nonce, context, ciphertext)
        .map(Zeroizing::new)
        .is_ok()
}

impl Page {
    pub(super) fn open(folder: WebFolder) -> Result<Self> {
        let (book, local) = folder.book();
        let sealed = folder.secrets()?;
        let vault = if super::super::interactive() {
            Some(super::super::unlock(book, &local)?)
        } else {
            // Never prompt a pipeline or overwrite a vault we cannot open.
            match book.unlock(
                &local,
                std::env::var_os("RCHAT_CLI_KEYSTORE").is_none(),
                |_| Err(Exit::NeedsApp),
            ) {
                Err(Exit::NeedsApp) if sealed.is_none() => None,
                Ok(vault) => Some(vault),
                Err(e) => return Err(e),
            }
        };
        let Some(vault) = vault else {
            eprintln!(
                "No keychain or interactive terminal. Web sign-ins last only until this process exits."
            );
            return Self::temporary();
        };
        let key = folder.page_key(vault.as_ref())?;
        if sealed.as_ref().is_some_and(|s| !authentic(&key, s, LOCAL)) {
            return Err(Exit::Refused);
        }
        Ok(Self {
            key,
            folder: Some(Arc::new(folder)),
            tabs: Mutex::new(Snapshot::new(Bytes::new())),
            snapshot: Mutex::new(Snapshot::new(Bytes::copy_from_slice(
                &sealed.unwrap_or_default(),
            ))),
        })
    }

    pub(super) fn temporary() -> Result<Self> {
        Ok(Self {
            key: Zeroizing::new(random::array().map_err(|_| Exit::Error)?),
            folder: None,
            tabs: Mutex::new(Snapshot::new(Bytes::new())),
            snapshot: Mutex::new(Snapshot::new(Bytes::new())),
        })
    }

    pub(super) async fn answer(&self, req: Request) -> Response {
        let (store, context, folder) = match req.uri().path() {
            "/.rchat-cli/page-key" if *req.method() == Method::GET => {
                let persistence = if self.folder.is_some() {
                    "persistent"
                } else {
                    "temporary"
                };
                return (
                    [
                        ("content-type", "application/octet-stream"),
                        ("x-rchat-profile", persistence),
                    ],
                    self.key.to_vec(),
                )
                    .into_response();
            }
            "/.rchat-cli/secrets" => (&self.snapshot, LOCAL, self.folder.as_ref()),
            "/.rchat-cli/tabs" => (&self.tabs, TABS, None),
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        match *req.method() {
            Method::GET => {
                let snapshot = store.lock().await;
                (
                    [(header::ETAG, snapshot.tag.clone())],
                    STANDARD.encode(&snapshot.bytes),
                )
                    .into_response()
            }
            Method::PUT => {
                let (parts, body) = req.into_parts();
                let Ok(bytes) = to_bytes(body, MAX_SECRETS).await else {
                    return StatusCode::PAYLOAD_TOO_LARGE.into_response();
                };
                let mut snapshot = store.lock().await;
                if !exact(&parts.headers, "if-match", &snapshot.tag) {
                    return StatusCode::PRECONDITION_FAILED.into_response();
                }
                if !authentic(&self.key, &bytes, context) {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                if let Some(folder) = folder {
                    let folder = Arc::clone(folder);
                    let copy = bytes.clone();
                    if !matches!(
                        tokio::task::spawn_blocking(move || folder.save_secrets(&copy)).await,
                        Ok(Ok(()))
                    ) {
                        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
                    }
                }
                *snapshot = Snapshot::new(bytes);
                (
                    StatusCode::NO_CONTENT,
                    [(header::ETAG, snapshot.tag.clone())],
                )
                    .into_response()
            }
            _ => StatusCode::NOT_FOUND.into_response(),
        }
    }
}
