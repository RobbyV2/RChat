use serde::Serialize;
use std::collections::HashSet;

pub const MAX_URLS: usize = 3;
/// Longest link, in bytes, as written and once cleaned, that gets a preview.
pub const URL_MAX: usize = 2048;
/// Most characters of a card's site name, title and description.
pub const SITE_NAME_MAX: usize = 200;
pub const TITLE_MAX: usize = 300;
pub const DESCRIPTION_MAX: usize = 600;

#[cfg(not(target_arch = "wasm32"))]
mod meta;
#[cfg(not(target_arch = "wasm32"))]
pub use meta::{Meta, parse_meta};

/// A CSS color as `#rrggbb` (lowercase): `#rgb`, `#rrggbb` or `rgb(r, g, b)` with whole numbers
/// from 0 to 255. Anything else (names, alpha, percentages) is no color.
pub fn parse_color(raw: &str) -> Option<String> {
    let t = raw.trim().to_ascii_lowercase();
    if let Some(hex) = t.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => Some(hex.chars().flat_map(|c| [c, c]).collect::<String>()),
            6 => Some(hex.to_string()),
            _ => None,
        }
        .map(|h| format!("#{h}"));
    }
    let inner = t.strip_prefix("rgb(")?.strip_suffix(')')?;
    let parts: Vec<&str> = match inner.contains(',') {
        true => inner.split(',').map(str::trim).collect(),
        false => inner.split_ascii_whitespace().collect(),
    };
    let [r, g, b] = parts.as_slice() else {
        return None;
    };
    let channel = |p: &str| match p.bytes().all(|b| b.is_ascii_digit()) && p.len() <= 3 {
        true => p.parse::<u8>().ok(),
        false => None,
    };
    Some(format!(
        "#{:02x}{:02x}{:02x}",
        channel(r)?,
        channel(g)?,
        channel(b)?
    ))
}

const SECRET_PARAMS: &[&str] = &[
    "password",
    "passwd",
    "pass",
    "pwd",
    "token",
    "access_token",
    "refresh_token",
    "id_token",
    "auth",
    "secret",
    "api_key",
    "apikey",
    "key",
    "sig",
    "signature",
    "code",
];

pub fn invite_path(path: &str) -> bool {
    let mut parts = path.split('/').skip(1);
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some("invite" | "i"), Some(name), None | Some(""), None) if !name.is_empty()
    )
}

/// Whether the link's path looks like a credential: a long opaque token segment, or a
/// one-time action (password reset, sign-in, verify, unsubscribe) or a webhook URL. Fetching it
/// could use it up, so it gets no preview.
pub fn sensitive_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    let opaque = |run: &str| {
        run.len() >= 16
            && run.bytes().filter(u8::is_ascii_digit).count() >= 2
            && run.bytes().filter(u8::is_ascii_alphabetic).count() >= 2
    };
    let token = |seg: &str| {
        seg.len() >= 32
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            && seg.split(['-', '_']).any(opaque)
    };
    path.split('/').any(token)
        || [
            "/webhooks/",
            "/webhook/",
            "/hooks/",
            "/reset",
            "/verify",
            "/magic",
            "/unsubscribe",
            "/login/",
            "/confirm",
            "/activate",
        ]
        .iter()
        .any(|p| lower.contains(p))
}

/// The public part of a URL query using the URL standard's form encoding.
pub fn public_query(query: &str) -> String {
    let kept = form_urlencoded::parse(query.as_bytes()).filter(|(key, _)| {
        let key = key.to_ascii_lowercase();
        !SECRET_PARAMS.contains(&key.as_str()) && !key.starts_with("x-amz-")
    });
    form_urlencoded::Serializer::new(String::new())
        .extend_pairs(kept)
        .finish()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn normalize(raw: &str) -> Option<String> {
    if raw.len() > URL_MAX {
        return None;
    }
    let mut url = url::Url::parse(raw).ok()?;
    if url.host().is_none() || invite_path(url.path()) {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    let query = public_query(url.query().unwrap_or_default());
    url.set_query((!query.is_empty()).then_some(query.as_str()));
    Some(String::from(url)).filter(|clean| clean.len() <= URL_MAX)
}

/// Every link of `content` in text order, scrubbed, with whether it is inside or touching a
/// `||spoiler||` (`crate::spoilers`, read like the client). A spoilered word is read both whole
/// and split at its markers, so `||https://x.example||` yields `https://x.example/`.
fn scan(content: &str, mut visit: impl FnMut(&str, bool)) {
    let spoilers = crate::spoilers::spans(content, false);
    let mut words: Vec<(usize, &str)> = Vec::new();
    let mut from = 0;
    for (i, c) in content.char_indices() {
        if c.is_whitespace() || c == '<' || c == '>' {
            words.push((from, &content[from..i]));
            from = i + c.len_utf8();
        }
    }
    words.push((from, &content[from..]));
    for (at, word) in words {
        let spoilered = crate::spoilers::overlaps(&spoilers, at, at + word.len());
        let pieces = match spoilered {
            true => std::iter::once(word).chain(word.split("||")).collect(),
            false => vec![word],
        };
        for piece in pieces {
            let trimmed =
                piece.trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '"', '\'']);
            if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
                continue;
            }
            visit(trimmed, spoilered);
        }
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct PreviewLinks {
    /// The first distinct links in the open, up to the requested limit.
    pub shown: Vec<String>,
    /// Distinct links that appear only in spoilers.
    pub hidden: Vec<String>,
}

/// Parses URLs with the host's URL implementation. The spoiler and deduplication rules apply
/// to the normalized URL, so another spelling in the open wins even after the display limit.
pub fn preview_links(
    content: &str,
    max: usize,
    normalize: impl Fn(&str) -> Option<String>,
) -> PreviewLinks {
    let mut links = PreviewLinks {
        shown: Vec::new(),
        hidden: Vec::new(),
    };
    let mut open = HashSet::new();
    let mut hidden = HashSet::new();
    scan(content, |raw, spoiler| {
        let Some(url) = normalize(raw) else { return };
        if spoiler {
            if hidden.insert(url.clone()) {
                links.hidden.push(url);
            }
        } else if open.insert(url.clone()) && links.shown.len() < max {
            links.shown.push(url);
        }
    });
    links.hidden.retain(|url| !open.contains(url));
    links
}
