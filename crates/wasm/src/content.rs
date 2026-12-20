use rchat_content::{
    expiry::UploadExpiry, hooks, links, mentions, polls, reactions, spoilers, timers,
};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn content_timers() -> Vec<u32> {
    timers::TIMERS.to_vec()
}

#[wasm_bindgen]
pub fn content_timer(seconds: f64) -> bool {
    timers::is_timer(seconds)
}

#[wasm_bindgen]
pub fn content_post_timer(channel: f64, held: &[f64]) -> u32 {
    timers::post_timer(Some(channel), held.iter().copied().map(Some))
}

#[wasm_bindgen]
pub fn content_expiry(sent: f64, duration: f64, received: f64) -> f64 {
    timers::expiry(sent, duration, received)
}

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

/// Spoilers of `text`, each with its start and end counted in UTF-16 code units, the way
/// JavaScript indexes a string. `cut` marks an excerpt, where an unclosed `||` at the end hides
/// the rest.
#[wasm_bindgen]
pub fn content_spoiler_spans(text: &str, cut: bool) -> String {
    // Spans come in order and never overlap, so the text is walked once.
    let mut at = (0, 0);
    let mut units = |byte: usize| {
        at = (byte, at.1 + text[at.0..byte].encode_utf16().count());
        at.1
    };
    let spans: Vec<serde_json::Value> = spoilers::spans(text, cut)
        .into_iter()
        .map(|spoilers::Span { start, end, closed }| {
            let (start, end) = (units(start), units(end));
            serde_json::json!({ "start": start, "end": end, "closed": closed })
        })
        .collect();
    serde_json::to_string(&spans).expect("spoiler spans")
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

/// The stored form of a reaction, or undefined when `text` is not one emoji.
#[wasm_bindgen]
pub fn content_reaction_key(text: &str) -> Option<String> {
    reactions::key(text)
}

/// Distinct emojis one message can carry.
#[wasm_bindgen]
pub fn content_reactions_max() -> usize {
    reactions::REACTIONS_MAX
}

/// Whether a message carrying `distinct` emojis takes one more, or one it `has` already.
#[wasm_bindgen]
pub fn content_reaction_takes(distinct: usize, has: bool) -> bool {
    reactions::takes(distinct, has)
}

#[wasm_bindgen]
pub fn content_hook_events() -> String {
    serde_json::to_string(&hooks::EVENTS).expect("webhook events")
}

/// Channel-scoped role ids and names in display order, with each role's mentionability.
#[wasm_bindgen]
pub fn content_group_select(
    text: &str,
    everyone: bool,
    any_role: bool,
    roles: &str,
    max: u32,
) -> String {
    let roles = serde_json::from_str::<Vec<mentions::NamedRole<String>>>(roles).unwrap_or_default();
    let groups = mentions::select(
        &mentions::candidates(text),
        everyone,
        any_role,
        roles,
        max as usize,
    );
    serde_json::to_string(&groups).expect("group mentions")
}

#[wasm_bindgen]
pub fn content_group_addresses(groups: &str, online: bool, mine: &str) -> String {
    let (Ok(groups), Ok(mine)) = (
        serde_json::from_str::<mentions::Groups<String>>(groups),
        serde_json::from_str::<Vec<String>>(mine),
    ) else {
        return "[]".into();
    };
    serde_json::to_string(&mentions::addresses(&groups, online, &mine)).expect("addressed groups")
}

/// Poll deadlines use whole Unix seconds, which are exactly representable in JavaScript.
fn poll_time(seconds: f64) -> Option<i64> {
    (seconds.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&seconds))
        .then_some(seconds as i64)
}

#[wasm_bindgen]
pub fn content_poll_prepare(request: &str, posted: f64) -> String {
    let (Ok(req), Some(posted)) = (
        serde_json::from_str::<polls::PollReq>(request),
        poll_time(posted),
    ) else {
        return "null".into();
    };
    match req.validate() {
        Ok(poll) => {
            serde_json::json!({ "question": poll.question, "def": poll.definition(posted) })
                .to_string()
        }
        Err(error) => serde_json::json!({ "error": error.message }).to_string(),
    }
}

#[wasm_bindgen]
pub fn content_poll_peer(input: &str) -> Option<String> {
    polls::replicated::peer(serde_json::from_str(input).ok()?).map(|p| p.to_string())
}

#[wasm_bindgen]
pub fn content_poll_sealed(input: &str) -> Option<String> {
    polls::replicated::sealed(serde_json::from_str(input).ok()?).map(|p| p.to_string())
}

#[wasm_bindgen]
pub fn content_poll_count(def: &str, votes: &str) -> String {
    let result = serde_json::from_str(def).ok().and_then(|def| {
        polls::replicated::count(&def, &serde_json::from_str::<Vec<_>>(votes).ok()?)
    });
    serde_json::to_string(&result).expect("poll results")
}

#[wasm_bindgen]
pub fn content_poll_ballot(rules: &str, keys: &str, choices: &str) -> bool {
    let (Ok(rules), Ok(keys), Ok(choices)) = (
        serde_json::from_str(rules),
        serde_json::from_str::<Vec<String>>(keys),
        serde_json::from_str(choices),
    ) else {
        return false;
    };
    polls::replicated::ballot(&rules, &keys, &choices).is_some()
}

#[wasm_bindgen]
pub fn content_poll_option(text: &str, emoji: Option<String>) -> String {
    let (Ok(text), Ok(emoji)) = (
        polls::option_text(text),
        polls::option_emoji(emoji.as_deref()),
    ) else {
        return "null".into();
    };
    serde_json::json!({ "text": text, "emoji": emoji, "folded": text.to_lowercase() }).to_string()
}

#[wasm_bindgen]
pub fn content_poll_tally(rules: &str, options: &str, ballots: &str) -> String {
    let (Ok(rules), Ok(options), Ok(ballots)) = (
        serde_json::from_str::<polls::VoteRules>(rules),
        serde_json::from_str::<Vec<i64>>(options),
        serde_json::from_str::<Vec<polls::Ballot>>(ballots),
    ) else {
        return "null".into();
    };
    if options.len() > polls::OPTIONS_MAX || rules.scale.is_some_and(|s| s != 5 && s != 10) {
        return "null".into();
    }
    serde_json::to_string(&polls::tally(rules.kind, rules.scale, &options, &ballots))
        .expect("poll tally")
}

#[wasm_bindgen]
pub fn content_poll_results_visible(setting: &str, closed: bool, voted: bool) -> bool {
    polls::ShowResults::parse(setting).is_some_and(|r| polls::results_visible(r, closed, voted))
}

#[cfg(test)]
mod tests {
    use super::content_spoiler_spans;
    use serde_json::{Value, json};

    fn spans(text: &str, cut: bool) -> Value {
        serde_json::from_str(&content_spoiler_spans(text, cut)).expect("spans are JSON")
    }

    #[test]
    fn spoiler_spans_count_utf16_units() {
        assert_eq!(
            spans("a ||b|| c", false),
            json!([{ "start": 2, "end": 7, "closed": true }])
        );
        assert_eq!(
            spans("\u{1F600}||b||", false),
            json!([{ "start": 2, "end": 7, "closed": true }])
        );
        assert_eq!(
            spans("\u{e9} ||b", true),
            json!([{ "start": 2, "end": 5, "closed": false }])
        );
        assert_eq!(spans("plain", false), json!([]));
        assert_eq!(
            spans("\u{1F600}||a|| \u{1F600} ||b||", false),
            json!([
                { "start": 2, "end": 7, "closed": true },
                { "start": 11, "end": 16, "closed": true }
            ])
        );
    }
}
