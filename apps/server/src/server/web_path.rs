//! Paths shared by the Next proxy and the portable web export.

fn hex(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).map(|digit| digit as u8)
}

pub(super) fn decoded(path: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(path.len());
    let mut rest = path.bytes();
    while let Some(byte) = rest.next() {
        bytes.push(match byte {
            b'%' => hex(rest.next()?)? * 16 + hex(rest.next()?)?,
            other => other,
        });
    }
    String::from_utf8(bytes).ok()
}

#[derive(PartialEq, Eq)]
pub(super) enum SocialPath {
    Page,
    Reserved,
    Other,
}

pub(super) fn without_owner(path: &str) -> &str {
    path.strip_prefix("/@")
        .and_then(|route| route.find('/').map(|i| &route[i..]))
        .unwrap_or(path)
}

// The hosted link parser accepts positive decimal JavaScript safe integers.
fn post_id(id: &str) -> bool {
    !id.starts_with('0')
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|id| id < 1 << 53)
}

// Only classify the URL for the HTML fallback. The client resolves the account
// and opens the link, and the API decides which profile or post it can read.
pub(super) fn social(path: &str) -> SocialPath {
    use SocialPath::*;

    let path = without_owner(path);
    let path = path.strip_suffix('/').unwrap_or(path);
    let mut parts = path.split('/').skip(1);
    let users = match parts.next() {
        Some("users") => true,
        Some("user") => false,
        // ActivityPub and WebFinger have their own handlers. A miss there
        // must not turn into a successful HTML response.
        Some("ap") => return Reserved,
        Some(".well-known") if parts.next() == Some("webfinger") => return Reserved,
        _ => return Other,
    };
    // Split before decoding so an escaped slash can't create a new segment.
    let Some(name) = parts.next().and_then(decoded) else {
        return Reserved;
    };
    if matches!(name.as_str(), "" | "." | "..")
        || name.trim_matches(|c: char| c.is_whitespace() || u32::from(c) == 0xfeff) != name
        || name.contains(['/', '\\', '@'])
        || name.chars().any(char::is_control)
        || name.chars().flat_map(char::to_lowercase).count() > 100
    {
        return Reserved;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => Page,
        (Some("posts"), Some(id), None) if users && post_id(id) => Page,
        _ => Reserved,
    }
}
