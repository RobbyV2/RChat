pub(crate) fn canonical(text: &str) -> Option<String> {
    if text.is_empty() || text.len() > 64 {
        return None;
    }
    #[cfg(not(target_arch = "wasm32"))]
    return emojis::get(text).map(|emoji| emoji.as_str().to_owned());

    #[cfg(target_arch = "wasm32")]
    {
        let trie = zerotrie::ZeroTriePerfectHash::from_bytes(include_bytes!(concat!(
            env!("OUT_DIR"),
            "/emoji_spellings.trie"
        )));
        let mut selectors = trie.get(text.as_bytes())?;
        if selectors == 0 {
            return Some(text.to_owned());
        }
        let mut full = String::with_capacity(text.len() + 3 * selectors.count_ones() as usize);
        for c in text.chars() {
            full.push(c);
            if selectors & 1 != 0 {
                full.push('\u{fe0f}');
            }
            selectors >>= 1;
        }
        Some(full)
    }
}
