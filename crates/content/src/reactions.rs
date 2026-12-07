//! Reactions on a message, the same on hosted servers and in P2P rooms.

/// Longest accepted reaction in UTF-8 bytes (the longest emoji the picker offers, a kiss with
/// two skin tones, takes 35).
pub const EMOJI_MAX_BYTES: usize = 64;

/// Distinct emojis one message can carry.
pub const REACTIONS_MAX: usize = 20;

/// The stored form of `text` when it is exactly one emoji of the Unicode emoji list (skin
/// tones, ZWJ sequences, keycaps and flags included): its fully-qualified sequence, so U+2764
/// and U+2764 U+FE0F (red heart) are the same reaction. None for anything else.
pub fn key(text: &str) -> Option<String> {
    crate::emoji::canonical(text)
}

/// [`key`] as the emoji list holds it, for the server's stored rows.
#[cfg(not(target_arch = "wasm32"))]
pub fn stored(text: &str) -> Option<&'static str> {
    crate::emoji::known(text)
}

/// Whether a message carrying `distinct` emojis takes a reaction: one it `has` already, or a new
/// one while it is under [`REACTIONS_MAX`].
pub fn takes(distinct: usize, has: bool) -> bool {
    has || distinct < REACTIONS_MAX
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn one_emoji_up_to_the_byte_limit_is_a_reaction() {
        let kiss =
            "\u{1f469}\u{1f3fb}\u{200d}\u{2764}\u{fe0f}\u{200d}\u{1f48b}\u{200d}\u{1f468}\u{1f3ff}";
        assert_eq!(kiss.len(), 35);
        assert_eq!(key(kiss).as_deref(), Some(kiss));
        assert_eq!(key("\u{2764}").as_deref(), Some("\u{2764}\u{fe0f}"));
        assert_eq!(stored("\u{2764}"), Some("\u{2764}\u{fe0f}"));
        for bad in ["", "a", "\u{1f44d}\u{1f44d}", ":wave:"] {
            assert_eq!(key(bad), None, "{bad:?}");
        }
        assert_eq!(key(&"\u{1f44d}".repeat(17)), None);
    }

    #[test]
    fn a_full_message_takes_only_the_emojis_it_has() {
        assert!(takes(REACTIONS_MAX - 1, false));
        assert!(!takes(REACTIONS_MAX, false));
        assert!(takes(REACTIONS_MAX, true));
    }
}
