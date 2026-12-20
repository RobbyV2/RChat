//! Bounded DM projections. The host keeps database transactions and signed message bodies.
use rchat_p2p::dm::{counts::Counts, previews, send, shown, threads, views};

use serde_json::{from_str, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name = changeCounts)]
pub fn change_counts(old: &str, channel: bool, change: &str) -> Result<String, JsError> {
    Ok(to_string(&Counts::apply(
        from_str(old)?,
        channel,
        from_str(change)?,
    ))?)
}

#[wasm_bindgen(js_name = threadPingTotal)]
pub fn thread_ping_total(threads: &str) -> Result<f64, JsError> {
    Ok(Counts {
        threads: from_str(threads)?,
        ..Default::default()
    }
    .thread_total() as f64)
}

#[wasm_bindgen(js_name = latestPreview)]
pub fn latest_preview(choices: &str) -> Result<String, JsError> {
    Ok(to_string(&previews::latest(&from_str::<Vec<_>>(choices)?))?)
}

#[wasm_bindgen(js_name = senderPreviews)]
pub fn sender_previews(raw: &str, shown: Option<String>) -> Result<String, JsError> {
    let shown = shown.as_deref().map(from_str::<Vec<_>>).transpose()?;
    Ok(to_string(&previews::cards(
        &from_str::<Vec<_>>(raw)?,
        shown.as_deref(),
    ))?)
}

#[wasm_bindgen(js_name = visibleEmbeds)]
pub fn visible_embeds(cards: &str, removed: &str, other: bool) -> Result<String, JsError> {
    let projection = previews::embeds(&from_str::<Vec<_>>(cards)?, &from_str(removed)?, other)
        .ok_or_else(|| JsError::new("not canonical"))?;
    Ok(to_string(&projection)?)
}

#[wasm_bindgen(js_name = dmView)]
pub fn dm_view(
    marks: &str,
    author: &str,
    me: &str,
    line: bool,
    editable: bool,
) -> Result<String, JsError> {
    Ok(to_string(&views::view(
        &from_str::<Vec<_>>(marks)?,
        author,
        me,
        line,
        editable,
    ))?)
}

#[wasm_bindgen(js_name = dmReactionTime)]
pub fn dm_reaction_time(
    marks: &str,
    me: &str,
    kind: &str,
    key: &str,
) -> Result<Option<f64>, JsError> {
    Ok(views::reaction_time(&from_str::<Vec<_>>(marks)?, me, kind, key).map(|n| n as f64))
}

#[wasm_bindgen(js_name = dmHeader)]
pub fn dm_header(heads: &str, now: f64, after: Option<f64>) -> Result<String, JsError> {
    Ok(to_string(&send::header(
        &from_str::<Vec<_>>(heads)?,
        now as i64,
        after.map(|n| n as i64),
    ))?)
}

#[wasm_bindgen(js_name = dmDraft)]
pub fn dm_draft(msg: &str, peer: &str, names: &str) -> Result<String, JsError> {
    Ok(to_string(&send::draft(
        &from_str(msg)?,
        peer,
        &from_str::<Vec<_>>(names)?,
    ))?)
}

#[wasm_bindgen(js_name = mentionsIn)]
pub fn mentions_in(body: &str, names: &str) -> Result<bool, JsError> {
    Ok(send::mentions(body, &from_str::<Vec<_>>(names)?))
}

#[wasm_bindgen(js_name = dmThreadRoot)]
pub fn dm_thread_root(
    room: &str,
    source: &str,
    kind: &str,
    nested: bool,
    gone: bool,
    sending: bool,
) -> bool {
    threads::is_root(room, source, kind, nested, gone, sending)
}

#[wasm_bindgen(js_name = dmThreads)]
pub fn dm_threads(rows: &str) -> Result<String, JsError> {
    Ok(to_string(&threads::latest(&from_str::<Vec<_>>(rows)?))?)
}

#[wasm_bindgen(js_name = shownNumber)]
pub fn shown_number(ms: f64) -> f64 {
    shown::number(0., ms)
}

#[wasm_bindgen(js_name = shownNumbers)]
pub fn shown_numbers(times: &[f64]) -> Vec<f64> {
    shown::numbering(times)
}

#[wasm_bindgen(js_name = shownCall)]
pub fn shown_call(sender: &str, ms: f64, call: &str) -> Result<String, JsError> {
    Ok(shown::call_log(sender, ms as i64, &from_str(call)?).to_string())
}

#[wasm_bindgen(js_name = shownMessage)]
pub fn shown_message(row: &str) -> Result<String, JsError> {
    Ok(shown::message(&from_str(row)?).to_string())
}
