//! Static export conventions shared by the desktop and command-line servers.

#[path = "../../../../../server/src/server/web_path.rs"]
mod web_path;
use web_path::{SocialPath, decoded};

const INDEX: &str = "/index.html";
pub const STATIC: &str = "/_next/static/";
pub const FOREVER: &str = "public, max-age=31536000, immutable";

// The shell's own policy without its `ipc:` sources: a browser has no shell to call.
pub const CSP: &str = "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob: https: http://localhost:* http://127.0.0.1:*; media-src 'self' data: blob: mediastream: https: http://localhost:* http://127.0.0.1:*; font-src 'self' data:; connect-src 'self' https: wss: http://localhost:* ws://localhost:* http://127.0.0.1:* ws://127.0.0.1:*; worker-src 'self' blob:; manifest-src 'self'; frame-src 'none'; frame-ancestors 'none'; object-src 'none'; base-uri 'self'; form-action 'none'";

// The decoded path, when it stays inside the app's files.
fn inside(path: &str) -> Option<String> {
    let path = decoded(path)?;
    let climbs = path.split('/').any(|part| part == "..");
    let safe = path.starts_with('/') && !climbs && !path.contains(['\\', '\0']);
    safe.then_some(path)
}

fn names_a_file(path: &str) -> bool {
    !path.ends_with('/')
        && path
            .rsplit('/')
            .next()
            .is_some_and(|last| last.contains('.'))
}

// The file a request path leads to, with the path it was found at: the file itself, the
// `index.html` of that folder, or the app's start page for a path that names no file.
pub fn find<T>(raw: &str, resolver: impl Fn(&str) -> Option<T>) -> Option<(String, T)> {
    let path = inside(raw)?;
    let folder = path.trim_end_matches('/');
    let index = format!("{folder}{INDEX}");
    let exact = (!path.ends_with('/')).then(|| path.clone());
    // Documentation paths are real exported pages. A missing page or an
    // omitted documentation build must not open the chat application.
    let docs = folder == "/docs" || folder.starts_with("/docs/");
    let start = match web_path::social(raw) {
        // A dotted username can look like a filename without a trailing slash.
        SocialPath::Page => Some(INDEX.to_string()),
        SocialPath::Reserved => None,
        SocialPath::Other => (!docs && !names_a_file(&path)).then(|| INDEX.to_string()),
    };
    exact
        .into_iter()
        .chain([index])
        .chain(start)
        .find_map(|at| resolver(&at).map(|asset| (at, asset)))
}

pub const HTML: &str = "text/html";

pub fn mime(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, extension)| extension) {
        Some("html") => HTML,
        Some("js" | "mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("wasm") => "application/wasm",
        Some("mp3") => "audio/mpeg",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opens_app(path: &str) -> bool {
        find(path, |at| (at == INDEX).then_some(())).is_some()
    }

    #[test]
    fn profile_and_post_links_open_the_same_export_as_home() {
        for path in [
            "/user/alice/",
            "/users/r%C3%A9sum%C3%A9/",
            "/user/first.last",
            "/users/first%2Elast",
            "/users/first.last/posts/42/",
            "/users/alice/posts/9007199254740991",
            "/@reader@chat.example/users/first.last",
            "/@chat.example/users/a%20b/posts/1/",
        ] {
            assert!(opens_app(path), "{path}");
        }
    }

    #[test]
    fn missing_social_resources_do_not_get_the_app() {
        for path in [
            "/user/",
            "/users//",
            "/users/%2E/",
            "/user/%2E%2E/",
            "/user/%2F/",
            "/users/a%2Fposts%2F1/",
            "/users/a%5Cb/",
            "/user/%00/",
            "/user/%EF%BB%BFalice/",
            "/users/%ff/",
            "/users/a%40b/",
            "/user/alice/posts/1/",
            "/users/alice//",
            "/users/alice/posts.rss",
            "/users/alice/posts/0/",
            "/users/alice/posts/01/",
            "/users/alice/posts/+1/",
            "/users/alice/posts/9007199254740992/",
            "/users/alice/posts/1/media",
            "/users/alice/inbox/",
            "/ap/users/alice",
            "/ap/posts/1",
            "/.well-known/webfinger",
            "/docs/users/alice/",
            "/missing.js",
        ] {
            assert!(!opens_app(path), "{path}");
        }
        assert!(!opens_app(&format!("/user/{}/", "a".repeat(101))));
    }
}
