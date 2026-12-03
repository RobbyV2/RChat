//! Photo details taken out of a file on the device, as the instance takes them out of an upload
//! (`rchat-media-strip`).

use rchat_media_strip::{HEAD, Kind, strip};
use wasm_bindgen::prelude::*;

/// The bytes of the start of a file `photo_kind` reads at most.
#[wasm_bindgen]
pub fn photo_head() -> usize {
    HEAD
}

/// The kind of file that starts with `head`, when it is one that carries photo details (`jpeg`,
/// `png`, `webp`, `gif`, `heif` or `jxl`); empty for every other file.
#[wasm_bindgen]
pub fn photo_kind(head: &[u8]) -> String {
    Kind::of(head)
        .map(Kind::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The file in `bytes` without its photo details; nothing for a file of no kind that carries
/// any, which stays as it is. Fails with `unreadable` for a file whose structure does not read.
#[wasm_bindgen]
pub fn photo_without_details(bytes: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
    strip(bytes).map_err(|_| JsError::new("unreadable"))
}
