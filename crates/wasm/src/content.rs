use rchat_content::{expiry::UploadExpiry, hooks, links, mentions, polls};
use wasm_bindgen::prelude::*;

// Use the platform URL parser on both sides. The browser already provides the URL standard's
// parser, including international domain names. Query and preview rules stay in rchat-content.
#[cfg(target_arch = "wasm32")]
fn normalize(raw: &str) -> Option<String> {
    let url = web_sys::Url::new(raw).ok()?;
    if url.host().is_empty() || links::invite_path(&url.pathname()) {
        return None;
    }
    url.set_username("");
    url.set_password("");
    url.set_hash("");
    let search = url.search();
    let query = links::public_query(search.strip_prefix('?').unwrap_or(&search));
    url.set_search(&query);
    Some(url.href())
}

#[cfg(not(target_arch = "wasm32"))]
use links::normalize;

#[wasm_bindgen]
pub fn content_preview_links(text: &str, max: usize) -> String {
    serde_json::to_string(&links::preview_links(text, max, normalize)).expect("preview links")
}

#[wasm_bindgen]
pub fn content_mask_code(text: &str) -> String {
    mentions::mask_code(text)
}

#[wasm_bindgen]
pub fn content_mention_candidates(text: &str) -> String {
    serde_json::to_string(&mentions::candidates(text)).expect("mention candidates")
}

/// Option ids in display order and one ordered list of ids per voter. Returns rounds and
/// the winning option id. An invalid input returns JSON null.
#[wasm_bindgen]
pub fn content_poll_runoff(options: &str, ballots: &str) -> String {
    let (Ok(options), Ok(ballots)) = (
        serde_json::from_str::<Vec<i64>>(options),
        serde_json::from_str::<Vec<Vec<i64>>>(ballots),
    ) else {
        return "null".into();
    };
    serde_json::to_string(&polls::instant_runoff(&options, &ballots)).expect("poll rounds")
}

/// Effective seconds a file stays, or undefined when kept until removed. The stored choice
/// is absent for the instance default, zero for unlimited or the chosen duration.
#[wasm_bindgen]
pub fn content_upload_lifetime(stored: Option<f64>, cap_days: u32) -> Option<f64> {
    let choice = UploadExpiry::from_stored(stored.map(|seconds| seconds as i64));
    choice
        .lifetime(i64::from(cap_days))
        .map(|seconds| seconds as f64)
}

#[wasm_bindgen]
pub fn content_hook_events() -> String {
    serde_json::to_string(&hooks::EVENTS).expect("webhook events")
}
