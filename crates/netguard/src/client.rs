//! An explicitly chosen client origin. Public HTTP, redirects carrying credentials,
//! userinfo, and automatic proxy selection have no representation here.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use url::{Position, Url};

use crate::Destination;

#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
    base: Url,
    destination: Destination,
    local: bool,
}

impl Origin {
    /// Parse a bare origin. A host without a scheme always means HTTPS.
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        if input.is_empty()
            || input.len() > 2048
            || input.contains(['@', '%', '?', '#', '\\'])
            || input.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let address = if input.contains("://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        let (_, host) = address.split_once("://")?;
        let authority = host.strip_suffix('/').unwrap_or(host);
        if authority.contains('/') || authority.ends_with(':') {
            return None;
        }
        let base = Url::parse(&address).ok()?;
        if !matches!(base.scheme(), "https" | "http") {
            return None;
        }
        let destination = Destination::from_url(&base)?;
        let host = destination.host();
        if host.as_str() != base.host_str()? {
            return None;
        }
        let local =
            host.as_str() == "localhost" || host.literal().is_some_and(|ip| ip.is_loopback());
        if !local && (host.loopback() || base.scheme() != "https") {
            return None;
        }
        Some(Self {
            base,
            destination,
            local,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.base[..Position::BeforePath]
    }

    pub fn authority(&self) -> &str {
        &self.base[Position::BeforeHost..Position::BeforePath]
    }

    pub fn destination(&self) -> &Destination {
        &self.destination
    }

    pub fn tls(&self) -> bool {
        self.base.scheme() == "https"
    }

    /// Loopback always connects directly. Supply these addresses to the connector
    /// without consulting DNS, a proxy, or a system hosts file.
    pub fn local_only(&self) -> Option<Vec<SocketAddr>> {
        if !self.local {
            return None;
        }
        let port = self.destination.port();
        let literal = self.destination.host().literal();
        Some(match literal {
            Some(ip) => vec![SocketAddr::new(ip, port)],
            None => vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port),
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), port),
            ],
        })
    }

    pub fn owns(&self, url: &Url) -> bool {
        url.username().is_empty() && url.password().is_none() && url.origin() == self.base.origin()
    }

    /// Encode each path segment separately. Never use an untrusted path as a URL base.
    pub fn path<'a>(&self, parts: impl IntoIterator<Item = &'a str>) -> Option<Url> {
        let mut address = self.base.clone();
        let mut len = 0usize;
        {
            let mut segments = address.path_segments_mut().ok()?;
            segments.clear();
            for part in parts {
                len = len.checked_add(part.len())?.checked_add(1)?;
                if len > 8192
                    || matches!(part, "" | "." | "..")
                    || part.contains(['/', '\\', '%'])
                    || part.chars().any(char::is_control)
                {
                    return None;
                }
                segments.push(part);
            }
        }
        (len > 0).then_some(address)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_is_direct_and_local() {
        for bad in [
            "http://lan.local",
            "http://192.168.1.1",
            "http://[::]",
            "http://0.0.0.0",
            "http://example.localhost",
            "https://user@a",
            "http://localhost@a",
            "http:///localhost",
            "http://localhost./",
            "http://localhost:0",
            "https://example.org/../",
            "http://[::ffff:127.0.0.1]",
        ] {
            assert!(Origin::parse(bad).is_none());
        }
        let local = Origin::parse("http://localhost:1234/").unwrap();
        let pinned = local.local_only().unwrap();
        assert_eq!(pinned.len(), 2);
        assert!(
            pinned
                .iter()
                .all(|ip| ip.ip().is_loopback() && ip.port() == 1234)
        );
        let regular = Origin::parse("Example.ORG:443").unwrap();
        assert_eq!(regular.as_str(), "https://example.org");
        assert_eq!(regular.authority(), "example.org");
        assert_eq!(regular.local_only(), None);
        assert!(regular.path(["api", "..", "secret"]).is_none());
        assert!(regular.path(["api", "//other.org"]).is_none());
        let path = regular.path(["api", "a?x#y"]).unwrap();
        assert!(regular.owns(&path));
        assert_eq!(path.as_str(), "https://example.org/api/a%3Fx%23y");
        assert!(!regular.owns(&Url::parse("https://example.org:8080/").unwrap()));
    }
}
