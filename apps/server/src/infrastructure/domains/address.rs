use url::{Host, Url};

/// A configured domain is a DNS name and an exact port. It is never a URL,
/// address literal, wildcard, or allowlist suffix.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) struct Address {
    pub(super) host: String,
    pub(super) port: u16,
}

impl Address {
    pub(super) fn parse(raw: &str) -> Option<Self> {
        if raw.is_empty()
            || raw.contains(['/', '@', '?', '#', '%', '\\', ','])
            || raw.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let (name, port) = match raw.split_once(':') {
            Some((name, port)) => {
                if !port.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                (name, port.parse::<u16>().ok().filter(|p| *p != 0)?)
            }
            None => (raw, 443),
        };
        let Host::Domain(name) = Host::parse(name).ok()? else {
            return None;
        };
        let host = name.strip_suffix('.').unwrap_or(&name);
        if host.len() > 253
            || host.split('.').any(|part| {
                !(1..=63).contains(&part.len())
                    || part.starts_with('-')
                    || part.ends_with('-')
                    || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        Some(Self {
            host: host.to_owned(),
            port,
        })
    }

    pub(super) fn from_url(url: &Url) -> Option<Self> {
        let mut key = Self::parse(url.host_str()?)?;
        key.port = url.port_or_known_default().filter(|p| *p != 0)?;
        Some(key)
    }

    pub(super) fn authority(&self) -> String {
        match self.port {
            443 => self.host.clone(),
            port => format!("{}:{port}", self.host),
        }
    }

    pub(super) fn origin(&self) -> String {
        format!("https://{}", self.authority())
    }
}

pub(super) fn seeds(input: Option<&str>) -> anyhow::Result<Vec<Address>> {
    let mut names = Vec::new();
    for raw in input
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let name = Address::parse(raw).ok_or_else(|| {
            anyhow::anyhow!("SITE_DOMAINS expects a comma list of DNS names with optional ports")
        })?;
        anyhow::ensure!(!names.contains(&name), "Duplicate SITE_DOMAINS address");
        names.push(name);
        anyhow::ensure!(names.len() < super::MAX, "Too many site domains");
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_domain_is_an_exact_name_and_port() {
        let parse = |raw| Address::parse(raw).unwrap().authority();
        assert_eq!(parse("CHAT.Example.:443"), "chat.example");
        assert_eq!(
            parse("B\u{fc}cher.example:8443"),
            "xn--bcher-kva.example:8443"
        );
        assert_eq!(parse("chat.example:80"), "chat.example:80");
        for bad in [
            "",
            "chat..example",
            "chat.example..",
            "bad-.example",
            "-bad.example",
            "a_b",
            "chat.example:0",
            "chat.example:",
            "chat.example:65536",
            "chat.example:+443",
            "https://chat.example",
            "bad@chat.example",
            "chat.example/path",
            "chat.example#bad",
            "chat.example?no",
            "chat.example%2f",
            "*.example",
            "chat .example",
            "c\nhat.example",
            "chat.example,other.example",
            "127.0.0.1",
            "[::1]",
            "0x7f000001",
            "127.1",
        ] {
            assert!(Address::parse(bad).is_none(), "{bad:?}");
        }
        assert!(seeds(Some("A.example, a.example.:443")).is_err());
    }
}
