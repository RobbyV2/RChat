use url::Url;

pub const SCHEME: &str = "rchat";
const MAX_LEN: usize = 4096;

// An `rchat://host/path` link (or, on phones only, an `https://host/path` app link) the app may route,
// or None. Only the host and path are used later; credentials, other schemes and oversized links
// are dropped here.
pub fn deep_link(raw: &str) -> Option<String> {
    if raw.len() > MAX_LEN {
        return None;
    }
    let url = Url::parse(raw.trim()).ok()?;
    let host = url.host_str().unwrap_or_default();
    let app_link = cfg!(mobile) && url.scheme() == "https";
    match (url.scheme(), host, url.username(), url.password()) {
        (scheme, host, "", None) if (scheme == SCHEME || app_link) && !host.is_empty() => {
            Some(url.into())
        }
        _ => None,
    }
}

// Pages the webview may show itself: the bundled app, or the dev server while developing.
pub fn is_app_url(url: &Url, dev: Option<&Url>) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if dev.is_some_and(|dev| dev.origin() == url.origin()) {
        return true;
    }
    if url.port().is_some() {
        return false;
    }
    match (url.scheme(), url.host_str()) {
        ("tauri", Some("localhost")) => true,
        // Only these webviews translate the bundled protocol to a loopback HTTP origin.
        ("http" | "https", Some("tauri.localhost")) => cfg!(any(windows, target_os = "android")),
        _ => false,
    }
}

// Links the system may open in the browser or mail app.
pub fn is_external(url: &Url) -> bool {
    match url.scheme() {
        "http" | "https" => url.host_str().is_some_and(|h| !h.is_empty()),
        "mailto" => true,
        _ => false,
    }
}

// Each wakeup names only the links that arrived together. Startup may still
// have older links waiting when a different account receives the wakeup.
#[derive(Default)]
pub struct PendingLinks {
    batch: u64,
    links: Vec<(u64, String)>,
}

impl PendingLinks {
    pub fn push(&mut self, links: Vec<String>) -> u64 {
        self.batch += 1;
        self.links
            .extend(links.into_iter().map(|url| (self.batch, url)));
        let extra = self.links.len().saturating_sub(20);
        self.links.drain(..extra);
        self.batch
    }

    pub fn take(&mut self, batch: Option<u64>) -> Vec<String> {
        self.links
            .extract_if(.., |(id, _)| batch.is_none_or(|batch| batch == *id))
            .map(|(_, url)| url)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn a_wakeup_can_take_its_batch_before_startup_drains_older_links() {
        let mut queue = PendingLinks::default();
        queue.push(vec!["old".into()]);
        let new = queue.push(vec!["first".into(), "second".into()]);
        assert_eq!(queue.take(Some(new)), ["first", "second"]);
        assert_eq!(queue.take(None), ["old"]);
        assert!(queue.take(Some(new)).is_empty());
    }

    #[test]
    fn deep_links_keep_host_and_path() {
        let sso = "rchat://chat.example.com/sso?code=ab12";
        assert_eq!(deep_link(sso).as_deref(), Some(sso));
        assert_eq!(
            deep_link("rchat://chat.example.com/invite/lobby/#password=x").as_deref(),
            Some("rchat://chat.example.com/invite/lobby/#password=x")
        );
        assert_eq!(
            deep_link(" rchat://localhost:3000/s/main/4/ ").as_deref(),
            Some("rchat://localhost:3000/s/main/4/")
        );
    }

    #[test]
    fn app_links_are_https_on_phones_only() {
        let link = "https://chat.example.com/invite/x/";
        if cfg!(mobile) {
            assert_eq!(deep_link(link).as_deref(), Some(link));
            assert_eq!(deep_link("https://me:pw@chat.example.com/"), None);
        } else {
            assert_eq!(deep_link(link), None);
        }
        assert_eq!(deep_link("http://chat.example.com/invite/x/"), None);
    }

    #[test]
    fn deep_links_reject_other_shapes() {
        assert_eq!(deep_link("ftp://chat.example.com/invite/x/"), None);
        assert_eq!(deep_link("rchat:invite"), None);
        assert_eq!(deep_link("rchat:///invite/x/"), None);
        assert_eq!(deep_link("rchat://me:pw@chat.example.com/"), None);
        assert_eq!(deep_link("rchat://user@chat.example.com/"), None);
        assert_eq!(deep_link("not a url"), None);
        let long = format!("rchat://a.com/{}", "x".repeat(MAX_LEN));
        assert_eq!(deep_link(&long), None);
    }

    #[test]
    fn app_urls() {
        let dev = url("http://127.0.0.1:1430");
        assert!(is_app_url(&url("tauri://localhost/s/main/1/"), None));
        let http = cfg!(any(windows, target_os = "android"));
        assert_eq!(
            is_app_url(&url("http://tauri.localhost/login/"), None),
            http
        );
        assert_eq!(is_app_url(&url("https://tauri.localhost/"), None), http);
        for foreign in [
            "tauri://user@localhost/",
            "tauri://localhost:81/",
            "https://tauri.localhost:1443/",
            "http://user@127.0.0.1:1430/",
            "http://tauri.localhost.example.org/",
        ] {
            assert!(!is_app_url(&url(foreign), Some(&dev)));
        }
        assert!(is_app_url(&url("http://127.0.0.1:1430/login/"), Some(&dev)));
        assert!(!is_app_url(&url("http://127.0.0.1:1431/"), Some(&dev)));
        assert!(!is_app_url(&url("http://127.0.0.1:1430/"), None));
        assert!(!is_app_url(&url("https://chat.example.com/"), Some(&dev)));
        assert!(!is_app_url(&url("tauri://evil.com/"), None));
    }

    #[test]
    fn external_urls() {
        assert!(is_external(&url("https://example.com/a")));
        assert!(is_external(&url("http://localhost:3000/")));
        assert!(is_external(&url("mailto:someone@example.com")));
        assert!(!is_external(&url("file:///etc/passwd")));
        assert!(!is_external(&url("javascript:alert(1)")));
        assert!(!is_external(&url("rchat://chat.example.com/")));
        assert!(!is_external(&url("data:text/html,hi")));
    }
}
