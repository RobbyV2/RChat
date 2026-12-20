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

/// Match a known name or local nickname at word boundaries, skipping code. A contact
/// nickname is not subject to the server's username restrictions or candidate cap.
pub fn mentions_any(content: &str, names: &[String]) -> bool {
    let text = mask_code(content).to_lowercase();
    names.iter().filter(|s| !s.is_empty()).any(|s| {
        let name = s.to_lowercase();
        text.match_indices('@').any(|(at, _)| {
            !text[..at].chars().next_back().is_some_and(is_word)
                && text[at + 1..]
                    .strip_prefix(&name)
                    .is_some_and(|tail| !tail.chars().next().is_some_and(is_word))
        })
    })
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

/// A role as known at the place being addressed. The caller supplies roles in its stable
/// order, with mentionability restricted to the roles the sender is entitled to use.
#[derive(Clone, serde::Deserialize)]
pub struct NamedRole<I> {
    pub id: I,
    pub name: String,
    pub mentionable: bool,
}

#[derive(Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct Groups<I> {
    pub everyone: bool,
    pub here: bool,
    pub roles: Vec<I>,
}

/// Group mentions the author can send in this channel. In a hosted channel the role id is an
/// integer; in an encrypted room it is the role's signed event id.
pub fn select<I>(
    candidates: &[String],
    everyone: bool,
    any_role: bool,
    roles: impl IntoIterator<Item = NamedRole<I>>,
    max: usize,
) -> Groups<I> {
    let wanted: HashSet<&str> = candidates.iter().map(String::as_str).collect();
    let roles = roles
        .into_iter()
        .filter(|r| {
            (any_role || r.mentionable) && wanted.contains(r.name.trim().to_lowercase().as_str())
        })
        .take(max)
        .map(|r| r.id)
        .collect();
    Groups {
        everyone: everyone && wanted.contains("everyone"),
        here: everyone && wanted.contains("here"),
        roles,
    }
}

/// The groups a member belongs to for this message, in display order. The caller supplies
/// online status at delivery and the member's current roles.
pub fn addresses<I: PartialEq>(
    groups: &Groups<I>,
    online: bool,
    mine: &[I],
) -> Vec<rchat_notify::GroupKind> {
    use rchat_notify::GroupKind;
    [
        groups.everyone.then_some(GroupKind::Everyone),
        (online && groups.here).then_some(GroupKind::Here),
        groups
            .roles
            .iter()
            .any(|r| mine.contains(r))
            .then_some(GroupKind::Role),
    ]
    .into_iter()
    .flatten()
    .collect()
}
