//! The server's non-API fallback and the standalone private client use the
//! same immutable asset index. Only the HTML differs.
#[path = "../../../../../../apps/desktop/core/src/server/assets/site.rs"]
mod site;

use axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header::*},
    response::{IntoResponse, Response},
};
use flate2::read::GzDecoder;
use std::io::Read;

struct Asset {
    gzip: &'static [u8],
    size: usize,
    etag: &'static str,
    gzip_tag: &'static str,
    scripts: &'static str,
}

struct Entry {
    path: &'static str,
    client: Asset,
    hosted: Option<Asset>,
}

static FILES: &[Entry] = include!(concat!(env!("OUT_DIR"), "/web.rs"));

pub(super) fn embedded() -> bool {
    !FILES.is_empty()
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers.get_all(ACCEPT_ENCODING).iter().any(|encodings| {
        encodings
            .to_str()
            .unwrap_or_default()
            .split(',')
            .any(|entry| {
                let mut parts = entry.split(';');
                parts
                    .next()
                    .is_some_and(|value| value.trim().eq_ignore_ascii_case("gzip"))
                    && parts.all(|q| {
                        q.trim()
                            .strip_prefix("q=")
                            .and_then(|n| n.parse::<f32>().ok())
                            .is_some_and(|n| n > 0. && n <= 1.)
                    })
            })
    })
}

fn answer(
    files: &[Entry],
    hosted: bool,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
) -> Response {
    if !matches!(*method, Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, [(ALLOW, "GET, HEAD")]).into_response();
    }
    let Some((at, entry)) = site::find(path, |name| {
        files
            .binary_search_by_key(&name, |e| e.path)
            .ok()
            .map(|i| &files[i])
    }) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let asset = if hosted {
        entry.hosted.as_ref().unwrap_or(&entry.client)
    } else {
        &entry.client
    };
    let gzip = accepts_gzip(headers);
    let (tag, size) = if gzip {
        (asset.gzip_tag, asset.gzip.len())
    } else {
        (asset.etag, asset.size)
    };
    let cache = if at.starts_with(site::STATIC) {
        site::FOREVER
    } else {
        "no-cache"
    };
    let csp = site::CSP.replacen(
        "script-src 'self'",
        &format!("script-src 'self'{}", asset.scripts),
        1,
    );
    let mime = match site::mime(&at) {
        site::HTML => "text/html; charset=utf-8",
        mime => mime,
    };
    let mut response = Response::builder()
        .header(CONTENT_SECURITY_POLICY, csp)
        .header(CONTENT_TYPE, mime)
        .header(CACHE_CONTROL, cache)
        .header(VARY, "Accept-Encoding")
        .header(ETAG, tag);
    if gzip {
        response = response.header(CONTENT_ENCODING, "gzip");
    }
    let unchanged = headers.get_all(IF_NONE_MATCH).iter().any(|field| {
        field
            .to_str()
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .any(|value| value == "*" || value.trim_start_matches("W/") == tag)
    });
    let body = if unchanged {
        response = response.status(StatusCode::NOT_MODIFIED);
        Body::empty()
    } else {
        response = response.header(CONTENT_LENGTH, size);
        if *method == Method::HEAD {
            Body::empty()
        } else if gzip {
            Body::from(asset.gzip)
        } else {
            let mut bytes = Vec::with_capacity(asset.size);
            if GzDecoder::new(asset.gzip).read_to_end(&mut bytes).is_err() {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            Body::from(bytes)
        }
    };
    response
        .body(body)
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

pub(super) fn respond(hosted: bool, method: &Method, path: &str, headers: &HeaderMap) -> Response {
    let mut result = answer(FILES, hosted, method, path, headers);
    let headers = result.headers_mut();
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers
        .entry(CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(site::CSP));
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use base64::{Engine, engine::general_purpose::STANDARD};
    use rchat_crypto::hash::sha256;
    use std::io::Write;

    fn fixture() -> Entry {
        let bytes = b"fixture";
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(bytes).unwrap();
        Entry {
            path: "/index.html",
            client: Asset {
                gzip: gzip.finish().unwrap().leak(),
                etag: "\"plain\"",
                gzip_tag: "\"gzip\"",
                size: bytes.len(),
                scripts: "",
            },
            hosted: None,
        }
    }

    #[tokio::test]
    async fn exact_fallback_headers_and_traversal() {
        let files = [fixture()];
        let request = |method: &Method, path: &str, headers: &HeaderMap| {
            answer(&files, false, method, path, headers)
        };
        let mut headers = HeaderMap::new();
        for path in ["/", "/index.html", "/path/to/chat"] {
            let page = request(&Method::GET, path, &headers);
            assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
            assert_eq!(page.headers()[CACHE_CONTROL], "no-cache");
            assert_eq!(to_bytes(page.into_body(), 100).await.unwrap(), "fixture");
        }
        for path in [
            "/../index.html",
            "/%2e%2e/index.html",
            "/a%5c..%5cb",
            "/missing.js",
        ] {
            assert_eq!(
                request(&Method::GET, path, &headers).status(),
                StatusCode::NOT_FOUND
            );
        }
        assert_eq!(
            request(&Method::POST, "/", &headers).status(),
            StatusCode::METHOD_NOT_ALLOWED
        );
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip;q=0"));
        let head = request(&Method::HEAD, "/", &headers);
        assert_eq!(head.headers()[CONTENT_LENGTH], "7");
        assert_eq!(head.headers()[ETAG], "\"plain\"");
        assert!(to_bytes(head.into_body(), 0).await.unwrap().is_empty());
        headers.insert(ACCEPT_ENCODING, HeaderValue::from_static("br, gzip"));
        let gzip = request(&Method::GET, "/", &headers);
        assert_eq!(gzip.headers()[CONTENT_ENCODING], "gzip");
        assert_eq!(gzip.headers()[ETAG], "\"gzip\"");
        headers.insert(IF_NONE_MATCH, HeaderValue::from_static("\"gzip\""));
        assert_eq!(
            request(&Method::GET, "/", &headers).status(),
            StatusCode::NOT_MODIFIED
        );
    }

    #[tokio::test]
    async fn social_pages_use_the_selected_copy_of_the_app() {
        let mut home = fixture();
        home.hosted = Some(Asset {
            etag: "\"hosted\"",
            ..fixture().client
        });
        let files = [home];
        let headers = HeaderMap::new();
        for (hosted, tag) in [(false, "\"plain\""), (true, "\"hosted\"")] {
            for path in ["/user/a.b", "/users/alice/", "/users/alice/posts/7/"] {
                let page = answer(&files, hosted, &Method::HEAD, path, &headers);
                assert_eq!(page.status(), StatusCode::OK);
                assert_eq!(page.headers()[CONTENT_TYPE], "text/html; charset=utf-8");
                assert_eq!(page.headers()[CACHE_CONTROL], "no-cache");
                assert_eq!(page.headers()[ETAG], tag);
                assert!(to_bytes(page.into_body(), 0).await.unwrap().is_empty());
            }
        }
    }

    #[tokio::test]
    async fn every_embedded_page_has_one_marker_and_a_matching_digest() {
        if !embedded() {
            return;
        }
        let mut count = 0;
        let headers = HeaderMap::new();
        for entry in FILES.iter().filter(|f| f.path.ends_with(".html")) {
            count += 1;
            for hosted in [false, true] {
                let res = respond(hosted, &Method::GET, entry.path, &headers);
                let (parts, body) = res.into_parts();
                let bytes = to_bytes(body, 8 * 1024 * 1024).await.unwrap();
                let html = std::str::from_utf8(&bytes).unwrap();
                let marker = if hosted {
                    "rchat-hosted"
                } else {
                    "rchat-cli-web"
                };
                assert_eq!(
                    html.matches(&format!("<head><meta name=\"{marker}\" content=\"1\">"))
                        .count(),
                    1
                );
                assert_eq!(html.contains("name=\"rchat-hosted\""), hosted);
                assert_eq!(html.contains("name=\"rchat-cli-web\""), !hosted);
                let paused = html.matches("<template data-rchat-script><script").count();
                if hosted {
                    assert_eq!(paused, 0);
                } else {
                    // Only the private storage loader can run immediately.
                    assert_eq!(paused + 1, html.matches("<script").count());
                    assert_eq!(paused, html.matches("</script></template>").count());
                }
                assert_eq!(
                    parts.headers[ETAG],
                    format!("\"{}\"", STANDARD.encode(sha256(&bytes)))
                );
                assert_eq!(parts.headers[CONTENT_LENGTH], bytes.len().to_string());
                let policy = parts.headers[CONTENT_SECURITY_POLICY].to_str().unwrap();
                assert!(!policy.contains("script-src 'self' 'unsafe-inline'"));
                assert!(!policy.contains("ipc:"));
            }
        }
        assert!(count > 0);
    }
}
