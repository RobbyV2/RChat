#[cfg(target_arch = "wasm32")]
include!(concat!(env!("OUT_DIR"), "/emoji_spellings.rs"));

pub(crate) fn canonical(text: &str) -> Option<&'static str> {
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    return emojis::get(text).map(emojis::Emoji::as_str);

    #[cfg(target_arch = "wasm32")]
    match FULL.binary_search(&text) {
        Ok(at) => Some(FULL[at]),
        Err(_) => SHORT
            .binary_search_by_key(&text, |(short, _)| *short)
            .ok()
            .map(|at| FULL[usize::from(SHORT[at].1)]),
    }
}
