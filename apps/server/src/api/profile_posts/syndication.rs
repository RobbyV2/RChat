use std::fmt::Write;

use axum::http::header;
use axum::response::{IntoResponse, Response};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use time::{OffsetDateTime, format_description::well_known::Rfc2822};

use super::ProfilePost;
use crate::server::branded::escape_html;

/// XML 1.0 Char. Rust characters already exclude surrogate code points.
pub(super) fn xml_char(c: char) -> bool {
    matches!(c as u32, 9 | 10 | 13 | 0x20..=0xfffd | 0x10000..)
}

/// Older channel messages may contain characters XML 1.0 cannot represent.
fn xml(text: &str) -> String {
    let clean = text.chars().filter(|&c| xml_char(c)).collect::<String>();
    escape_html(&clean)
}

/// Text only. Callers supply the permanent web link and a separate, stable
/// guid so edits and a new public origin do not create duplicate items.
pub(super) struct Feed(String);

impl Feed {
    pub(super) fn new(title: &str, link: &str, description: &str) -> Self {
        Self(format!(
            r#"<?xml version="1.0" encoding="UTF-8"?><rss version="2.0"><channel><title>{}</title><link>{}</link><description>{}</description>"#,
            xml(title),
            xml(link),
            xml(description),
        ))
    }

    pub(super) fn item(&mut self, guid: &str, link: &str, body: &str, created_at: i64) {
        // RSS descriptions contain HTML inside XML. Escape the plain text at
        // both layers, so feed readers cannot render user-provided markup.
        write!(
            self.0,
            r#"<item><guid isPermaLink="false">{}</guid><link>{}</link><description>{}</description>"#,
            xml(guid), xml(link), xml(&escape_html(body)),
        ).expect("write to string");
        if let Ok(date) = OffsetDateTime::from_unix_timestamp(created_at)
            && let Ok(date) = date.format(&Rfc2822)
        {
            write!(self.0, "<pubDate>{date}</pubDate>").expect("write to string");
        }
        self.0.push_str("</item>");
    }

    pub(super) fn response(mut self) -> Response {
        self.0.push_str("</channel></rss>");
        (
            [
                (header::CONTENT_TYPE, "application/rss+xml; charset=utf-8"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (header::CACHE_CONTROL, "private, no-store"),
            ],
            self.0,
        )
            .into_response()
    }
}

pub(super) fn profile(
    origin: &str,
    instance: &str,
    username: &str,
    posts: &[ProfilePost],
) -> Response {
    let path = utf8_percent_encode(username, NON_ALPHANUMERIC);
    let mut feed = Feed::new(
        &format!("Posts by @{username}"),
        &format!("{origin}/"),
        &format!("Public posts by @{username}"),
    );
    for post in posts {
        feed.item(
            &format!("rchat:{instance}:post:{}", post.id),
            &format!("{origin}/users/{path}/posts/{}/", post.id),
            &post.body,
            post.created_at,
        );
    }
    feed.response()
}
