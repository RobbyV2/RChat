//! Remote text gets no control over the terminal or the record separators of a pipe.

use std::collections::HashMap;
use std::fmt::Write;

use serde_json::Value;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};
use unicode_security::{MixedScript, skeleton};

const LINE: usize = 4096;

pub(crate) fn odd(c: char) -> bool {
    c.is_control()
        || matches!(c as u32,
            0xad | 0x34f | 0x61c | 0x115f..=0x1160 | 0x17b4..=0x17b5 |
            0x180b..=0x180f | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f |
            0x3164 | 0xfe00..=0xfe0f | 0xfeff | 0xffa0 | 0xfff0..=0xfff8 |
            0x1bca0..=0x1bca3 | 0x1d173..=0x1d17a | 0xe0000..=0xe0fff
        )
}

fn emoji(c: char) -> bool {
    emojis::get(c.encode_utf8(&mut [0; 4])).is_some()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Name,
    Message,
    Plain,
}

pub fn text(raw: &str, mode: Mode) -> String {
    render(raw, mode, LINE)
}

fn render(raw: &str, mode: Mode, limit: usize) -> String {
    let mut out = String::with_capacity(raw.len().min(limit));
    let mut left = limit;
    let mut checkpoint = 0;
    let mut marks = 0;
    let mut prev = None;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if is_combining_mark(c) {
            marks += 1;
            if marks > 4 {
                continue;
            }
        } else {
            marks = 0;
        }
        let start = out.len();
        match c {
            '\\' if mode == Mode::Plain => out.push_str("\\\\"),
            '\t' if mode == Mode::Plain => out.push_str("\\t"),
            '\r' if mode == Mode::Plain => out.push_str("\\r"),
            '\n' if mode == Mode::Plain => out.push_str("\\n"),
            '\t' | '\n' if mode == Mode::Message => out.push(c),
            '\u{200d}' | '\u{fe00}'..='\u{fe0f}'
                if mode == Mode::Message
                    && (prev.is_some_and(emoji) || chars.peek().copied().is_some_and(emoji)) =>
            {
                out.push(c)
            }
            _ if c.is_control() => {
                let _ = write!(out, "\\x{:02x}", c as u32);
            }
            _ if odd(c) => {
                let _ = write!(out, "<U+{:04X}>", c as u32);
            }
            _ => out.push(c),
        }
        let used = out[start..].chars().count();
        if used > left {
            out.truncate(checkpoint);
            out.push_str("(cut)");
            break;
        }
        left -= used;
        if left >= 5 {
            checkpoint = out.len();
        }
        prev = Some(c);
    }
    out
}

/// Return marks in input order so duplicate display names each get a warning.
pub fn look_alikes(names: &[&str]) -> Vec<bool> {
    let mut seen = HashMap::new();
    let mut flags = vec![false; names.len()];
    for (index, &name) in names.iter().enumerate() {
        let folded: String = name.nfkc().flat_map(char::to_lowercase).collect();
        let key: String = skeleton(&folded).collect();
        if let Some(first) = seen.insert(key, index) {
            flags[first] = true;
            flags[index] = true;
        }
        flags[index] |= !name.is_single_script();
    }
    flags
}

/// Lossless JSON, including in records containing invisible Unicode or control characters.
/// Escape the serialized bytes so the same rule applies to property names.
pub(crate) fn json(value: &Value) -> String {
    let encoded = zeroize::Zeroizing::new(value.to_string());
    let mut out = String::with_capacity(encoded.len());
    for c in encoded.chars() {
        if odd(c) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                let _ = write!(out, "\\u{unit:04x}");
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn safe_word(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && value.len() <= 256
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._~:@#/+-".contains(&b))
}

pub fn completion<'a>(value: &'a str, id: &'a str) -> Option<&'a str> {
    [value, id].into_iter().find(|s| safe_word(s))
}

/// Remote questions always echo input. Only a local core prompt can hide what was typed.
pub enum Source<'a> {
    Server(&'a str),
    Plugin(&'a str),
}

impl Source<'_> {
    fn label(&self) -> String {
        let (kind, raw) = match self {
            Self::Server(name) => ("Server", name),
            Self::Plugin(name) => ("Plugin", name),
        };
        format!("{kind} {}", render(raw, Mode::Name, 100))
    }

    pub fn prompt(&self, raw: &str) -> Vec<String> {
        let mut lines = vec![
            format!("| {} asks:", self.label()),
            format!("| {}", render(raw, Mode::Name, 300)),
        ];
        if raw.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
            word.len() <= 12
                && matches!(
                    word.to_ascii_lowercase().as_str(),
                    "password"
                        | "passphrase"
                        | "phrase"
                        | "code"
                        | "token"
                        | "secret"
                        | "pin"
                        | "otp"
                        | "recovery"
                        | "credential"
                )
        }) {
            lines.push(
                "| This is not rchat-cli asking. Never type a password, code or phrase here."
                    .into(),
            );
        }
        lines
    }

    pub fn feedback(&self, raw: &str) -> String {
        format!("{}: {}", self.label(), render(raw, Mode::Name, 300))
    }
}
