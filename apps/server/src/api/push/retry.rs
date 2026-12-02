use axum::http::{HeaderMap, header::RETRY_AFTER};
use std::time::UNIX_EPOCH;

/// The site clock and the relay can express the same retry deadline as seconds or an HTTP date.
pub(super) fn retry_at(headers: &HeaderMap, now: i64, fallback: i64) -> i64 {
    let hinted = headers.get(RETRY_AFTER).and_then(|header| {
        let text = header.to_str().ok()?.trim();
        if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
            return Some(now.saturating_add(text.parse().unwrap_or(i64::MAX)));
        }
        let date = httpdate::parse_http_date(text)
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?;
        i64::try_from(date.as_secs()).ok()
    });
    hinted
        .unwrap_or_else(|| now.saturating_add(fallback))
        .max(now.saturating_add(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn relay_retry_deadlines_cover_both_http_forms_and_expiration() {
        let now = 784111740;
        let mut headers = HeaderMap::new();
        for (text, wait) in [
            ("41", 41),
            ("Sun, 06 Nov 1994 08:49:37 GMT", 37),
            ("0", 1),
            ("Sun, 06 Nov 1994 08:48:00 GMT", 1),
            ("-7", 8),
            ("invalid", 8),
        ] {
            headers.insert(RETRY_AFTER, HeaderValue::from_static(text));
            assert_eq!(retry_at(&headers, now, 8), now + wait);
        }
        headers.insert(
            RETRY_AFTER,
            HeaderValue::from_static("9999999999999999999999999999"),
        );
        assert_eq!(retry_at(&headers, now, 8), i64::MAX);
    }
}
