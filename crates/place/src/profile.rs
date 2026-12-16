//! Server profiles, the same for hosted servers and P2P rooms (`assets/profile_fields.json`):
//! how long names and descriptions may be, the parts a moderator can reset, and how a
//! description is cleaned.

/// The most characters a server name takes.
pub const NAME_MAX: usize = 32;
/// The most characters a description takes.
pub const BIO_MAX: usize = 190;
/// The parts of a server profile a moderator can reset.
pub const RESET_FIELDS: [&str; 4] = ["name", "bio", "avatar", "banner"];
/// The lock choices of a reset in seconds; -1 locks until a moderator lifts it.
pub const LOCK_SECS: [i64; 4] = [86_400, 604_800, 2_592_000, -1];
/// What a server's "Server profiles" setting may be.
pub const MODES: [&str; 3] = ["all", "no_names", "off"];

/// Text as a description keeps it: control characters other than newlines dropped, white space
/// trimmed from both ends, and runs of more than two newlines cut to two.
pub fn clean_multiline(text: &str) -> String {
    let kept: String = text
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    let mut out = String::with_capacity(kept.len());
    let mut newlines = 0;
    for c in kept.trim().chars() {
        newlines = match c {
            '\n' => newlines + 1,
            _ => 0,
        };
        if newlines <= 2 {
            out.push(c);
        }
    }
    out
}

/// Whether `text` is a color as profiles write it: `#` and six hex digits.
pub fn is_color(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 7 && b[0] == b'#' && b[1..].iter().all(u8::is_ascii_hexdigit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limits_are_those_of_the_shared_table() {
        let table: serde_json::Value =
            serde_json::from_str(include_str!("../../../assets/profile_fields.json")).unwrap();
        assert_eq!(table["name"]["max"], NAME_MAX);
        assert_eq!(table["bio"]["max"], BIO_MAX);
        assert_eq!(table["reset_fields"], serde_json::json!(RESET_FIELDS));
        assert_eq!(table["lock_secs"], serde_json::json!(LOCK_SECS));
        assert_eq!(table["modes"], serde_json::json!(MODES));
        assert_eq!(table["color"]["pattern"], "^#[0-9a-fA-F]{6}$");
    }

    #[test]
    fn a_description_is_cleaned() {
        assert_eq!(clean_multiline("  a\u{7}b\n\n\n\nc \u{85}"), "ab\n\nc");
        assert_eq!(clean_multiline("\t\n x \n"), "x");
        assert_eq!(clean_multiline("\u{feff}x"), "\u{feff}x");
    }

    #[test]
    fn colors_are_six_hex_digits() {
        assert!(is_color("#a0B9ff"));
        assert!(!is_color("#a0B9f"));
        assert!(!is_color("a0B9ff0"));
        assert!(!is_color("#a0B9fg"));
    }
}
