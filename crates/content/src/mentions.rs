use std::collections::HashSet;

pub const NAME_MAX: usize = 100;
pub const CANDIDATES_MAX: usize = 400;

// Sorted ranges of the Unicode letter, number and mark categories, plus underscore.
const WORD_RANGES: &[(u32, u32)] = include!(concat!(env!("OUT_DIR"), "/word_ranges.rs"));

fn is_word(c: char) -> bool {
    let value = u32::from(c);
    let at = WORD_RANGES.partition_point(|&(_, end)| end < value);
    WORD_RANGES
        .get(at)
        .is_some_and(|&(start, _)| value >= start)
}

fn fence(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("```") || t.starts_with("~~~")
}

/// Blanks out fenced code blocks and closed inline code spans (same rules as `maskCode` in
/// `apps/web/app/lib/mentions.ts`), so `@name` inside code is not a mention.
pub fn mask_code(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut fenced = false;
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        if fence(line) {
            fenced = !fenced;
            out.extend(line.chars().map(|_| ' '));
            continue;
        }
        if fenced {
            out.extend(line.chars().map(|_| ' '));
            continue;
        }
        let chars: Vec<char> = line.chars().collect();
        let mut masked = chars.clone();
        let mut open: Option<(usize, usize)> = None;
        let mut i = 0;
        while i < chars.len() {
            if chars[i] != '`' {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && chars[i] == '`' {
                i += 1;
            }
            let len = i - start;
            match open {
                None => open = Some((start, len)),
                Some((from, n)) if n == len => {
                    masked[from..i].fill(' ');
                    open = None;
                }
                Some(_) => {}
            }
        }
        out.extend(masked);
    }
    out
}

/// Lowercase usernames that `content` may mention, in order of appearance: for every `@` not
/// preceded by a word character, each run of following characters (no `@`, no line break) that
/// is not followed by a word character. This is the word-boundary rule of `mentionsUser` in
/// `apps/web/app/lib/mentions.ts`, so a username with spaces or dots can be mentioned. Code is
/// skipped.
pub fn candidates(content: &str) -> Vec<String> {
    let text: Vec<char> = mask_code(&content.to_lowercase()).chars().collect();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (at, c) in text.iter().enumerate() {
        if *c != '@' || (at > 0 && is_word(text[at - 1])) {
            continue;
        }
        let mut end = at + 1;
        while end < text.len() && end - at <= NAME_MAX && text[end] != '@' && text[end] != '\n' {
            let next = text.get(end + 1);
            if !next.is_some_and(|n| is_word(*n)) && !text[end].is_whitespace() {
                let name: String = text[at + 1..=end].iter().collect();
                if seen.insert(name.clone()) {
                    out.push(name);
                    if out.len() == CANDIDATES_MAX {
                        return out;
                    }
                }
            }
            end += 1;
        }
    }
    out
}
