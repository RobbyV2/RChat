//! Only visible text is stored. Attributes, scripts and embedded content
//! never become markup, a preview or a request to a remote media server.
use crate::api::names::hidden_char;
use unicode_normalization::UnicodeNormalization;

const MAX_BYTES: usize = 32 * 1024;
const MAX_CHARS: usize = 5000;
const MAX_NODES: usize = 2048;

fn entities(mut raw: &str, out: &mut String) {
    while let Some((prefix, rest)) = raw.split_once('&') {
        out.push_str(prefix);
        // Do not repeatedly search the entire suffix of a malformed
        // document. Unknown names and unescaped ampersands stay literal.
        let end = rest.bytes().take(20).position(|c| c == b';');
        let decoded = end.and_then(|end| {
            let body = &rest[..end];
            let c = match body {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                "hellip" => char::from_u32(0x2026)?,
                "ndash" => char::from_u32(0x2013)?,
                "mdash" => char::from_u32(0x2014)?,
                "lsquo" => char::from_u32(0x2018)?,
                "rsquo" => char::from_u32(0x2019)?,
                "ldquo" => char::from_u32(0x201c)?,
                "rdquo" => char::from_u32(0x201d)?,
                _ => {
                    let code = body.strip_prefix('#')?;
                    let n = if let Some(hex) = code.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()?
                    } else {
                        code.parse().ok()?
                    };
                    char::from_u32(n)?
                }
            };
            Some((end, c))
        });
        match decoded {
            Some((end, c)) => {
                out.push(c);
                raw = &rest[end + 1..];
            }
            None => {
                out.push('&');
                raw = rest;
            }
        }
    }
    out.push_str(raw);
}

fn html(content: &str) -> Option<String> {
    let dom = tl::parse(content, tl::ParserOptions::default()).ok()?;
    if dom.nodes().len() > MAX_NODES {
        return None;
    }
    let mut out = String::with_capacity(content.len());
    // The flat node list avoids recursion on deeply nested remote markup.
    for node in dom.nodes() {
        match node {
            tl::Node::Raw(bytes) => entities(&bytes.as_utf8_str(), &mut out),
            tl::Node::Tag(tag) => match tag.name().as_utf8_str().to_ascii_lowercase().as_str() {
                "script" | "style" | "template" | "iframe" | "object" | "svg" | "math"
                | "noscript" | "embed" | "canvas" => return None,
                "p" | "div" | "br" | "blockquote" | "li" | "pre" | "hr" | "tr" | "h1" | "h2"
                | "h3" | "h4" | "h5" | "h6" => out.push('\n'),
                _ => {}
            },
            tl::Node::Comment(_) => {}
        }
    }
    Some(out)
}

pub(super) fn plain(content: &str, media_type: &str) -> Option<String> {
    if content.len() > MAX_BYTES {
        return None;
    }
    let text = match media_type {
        "text/html" => html(content)?,
        "text/plain" => content.to_owned(),
        _ => return None,
    };
    let mut out = String::new();
    let mut space = None;
    for c in text.nfc() {
        if c.is_whitespace() {
            if c == '\n' || c == '\r' {
                space = Some('\n');
            } else {
                space.get_or_insert(' ');
            }
        } else if !hidden_char(c) {
            if let Some(sep) = space.take()
                && !out.is_empty()
            {
                out.push(sep);
            }
            out.push(c);
        }
    }
    (!out.is_empty() && out.chars().count() <= MAX_CHARS).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_markup_without_fetching_or_reinterpreting_text() {
        let raw = r#"<p>Hello <a href="https://other.example/">reader</a> &amp; friends</p>
            <p>e&#x301; &quot;A&quot;&#39;s &lt;test&gt;<br>one&nbsp;two</p>
            <!-- omit --><img src="https://images.example/test" alt="omit">"#;
        assert_eq!(
            plain(raw, "text/html").as_deref(),
            Some("Hello reader & friends\né \"A\"'s <test>\none two")
        );
        assert_eq!(
            plain("&amp;lt; &#x202e;X\0", "text/html").as_deref(),
            Some("&lt; X")
        );
        assert_eq!(
            plain("a <b> &amp;", "text/plain").as_deref(),
            Some("a <b> &amp;")
        );
    }

    #[test]
    fn rejects_empty_active_oversized_and_unsupported_content() {
        for raw in [
            "<div> </div>",
            "<script>alert(1)</script>hi",
            "<p>\u{200b}</p>",
            "<style>hi</style>",
        ] {
            assert!(plain(raw, "text/html").is_none());
        }
        assert!(plain("text", "text/markdown").is_none());
        assert!(plain(&"a".repeat(MAX_CHARS + 1), "text/plain").is_none());
        assert!(plain(&"<br>".repeat(MAX_NODES + 1), "text/html").is_none());
    }
}
