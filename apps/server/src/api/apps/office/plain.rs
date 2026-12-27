//! Only plain text can be projected into the record. Reject non-text roots,
//! map entries, embeds, formatting and nested values before Yrs decodes them.
//! Document::with_edit still checks the actual update and its dependencies.

const MAX_ITEMS: u32 = 4096;
const MAX_CLIENT: u64 = (1 << 53) - 1;

// V1 uses unsigned lib0 varints and UTF-8 byte lengths. These reads allocate
// nothing, even when the counts or lengths on the wire are wrong.
struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn byte(&mut self) -> Option<u8> {
        let (byte, rest) = self.0.split_first()?;
        self.0 = rest;
        Some(*byte)
    }

    fn uint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..53).step_by(7) {
            let b = self.byte()?;
            value |= u64::from(b & 127) << shift;
            if b < 128 {
                return (value <= MAX_CLIENT).then_some(value);
            }
        }
        None
    }

    fn number(&mut self) -> Option<u32> {
        self.uint()?.try_into().ok()
    }

    fn string(&mut self) -> Option<&'a str> {
        let len = self.number()? as usize;
        let (data, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        std::str::from_utf8(data).ok()
    }

    fn text(&mut self) -> Option<()> {
        let mut left = MAX_ITEMS;
        let clients = self.number()?;
        for _ in 0..clients {
            let count = self.number()?;
            left = left.checked_sub(count)?;
            // Client zero is reserved for the server's record edits.
            if count == 0 || self.uint()? == 0 {
                return None;
            }
            let mut clock = self.number()?;
            for _ in 0..count {
                let info = self.byte()?;
                // ContentString, optionally with left and/or right origins.
                if info & 0x3f != 4 {
                    return None;
                }
                if info & 0xc0 == 0 && (self.number()? != 1 || self.string()? != "body") {
                    return None;
                }
                for flag in [0x80, 0x40] {
                    if info & flag != 0 {
                        self.uint()?;
                        self.number()?.checked_add(1)?;
                    }
                }
                let text = self.string()?;
                if text.is_empty() {
                    return None;
                }
                clock = clock.checked_add(text.encode_utf16().count() as u32)?;
            }
        }
        let clients = self.number()?;
        for _ in 0..clients {
            self.uint()?;
            let count = self.number()?;
            left = left.checked_sub(count)?;
            if count == 0 {
                return None;
            }
            for _ in 0..count {
                let start = self.number()?;
                let len = self.number()?;
                if len == 0 {
                    return None;
                }
                start.checked_add(len)?;
            }
        }
        self.0.is_empty().then_some(())
    }
}

pub(crate) fn is_text(update: &[u8]) -> bool {
    update.len() <= 1 << 20 && Input(update).text().is_some()
}

// Byte offsets for Yrs' default mode. Do not split a UTF-8 code point or
// count a common prefix twice when one string is a prefix of the other.
pub(crate) fn change<'a>(old: &str, new: &'a str) -> (u32, u32, &'a str) {
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (
        prefix as u32,
        (old.len() - prefix - suffix) as u32,
        &new[prefix..new.len() - suffix],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_only_use_the_changed_span() {
        assert_eq!(change("abc", "abc"), (3, 0, ""));
        assert_eq!(change("abc", "ab"), (2, 1, ""));
        assert_eq!(change("ab", "abc"), (2, 0, "c"));
        assert_eq!(change("a\u{1f642}b", "a\u{1f643}b"), (1, 4, "\u{1f643}"));
        assert_eq!(change("\u{e9}aa", "\u{e9}ba"), (2, 1, "b"));
        assert_eq!(change("aaaa", "aa"), (2, 2, ""));
    }

    #[test]
    fn text_inserts_and_deletes() {
        let insert = [1, 1, 2, 0, 4, 1, 4, b'b', b'o', b'd', b'y', 1, b'x', 0];
        assert!(is_text(&insert));
        for end in 0..insert.len() {
            assert!(!is_text(&insert[..end]));
        }
        assert!(is_text(&[1, 1, 2, 1, 132, 2, 0, 1, b'y', 0]));
        assert!(is_text(&[0, 1, 0, 1, 0, 1]));
        assert!(!is_text(&[0, 1, 0, 1, 0, 0]));
        assert!(!is_text(&[0, 1, 0, 1, 255, 255, 255, 255, 15, 1]));
        for (i, bad) in [(2, 0), (4, 8), (4, 36), (6, 127), (7, b'a'), (12, 255)] {
            let mut bytes = insert;
            bytes[i] = bad;
            assert!(!is_text(&bytes));
        }
        assert!(!is_text(&[0, 0, 1]));
        assert!(!is_text(&[255; 20]));
        assert!(!is_text(&[1, 129, 32]));
    }
}
