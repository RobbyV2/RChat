use anyhow::{Context, ensure};
use rchat_netguard::client::Origin;
use url::Url;

/// Cards have no implicit publisher, gateway list or wallet. The operator supplies
/// the CID of the client served at PUBLIC_URL, which may run on a separate web host.
#[derive(Clone)]
pub(crate) struct Config {
    pub(super) helios: Option<super::ens::Helios>,
    net_card: bool,
    renew_days: u32,
    arns: bool,
    pub(super) gateways: Vec<Origin>,
    pub(super) client_cid: Option<String>,
    pub(super) cache: std::sync::Arc<super::publish::Cache>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            helios: None,
            net_card: false,
            renew_days: 7,
            arns: false,
            gateways: vec![],
            client_cid: None,
            cache: Default::default(),
        }
    }
}

impl Config {
    pub(crate) fn parse(
        net_card: bool,
        card_renew_days: u32,
        arns: bool,
        arns_gateways: Option<&str>,
    ) -> anyhow::Result<Self> {
        ensure!(
            (1..=25).contains(&card_renew_days),
            "CARD_RENEW_DAYS must be 1 to 25"
        );
        let mut gateways = Vec::<Origin>::new();
        for entry in arns_gateways
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let gateway = Origin::parse(entry)
                .filter(|o| o.tls() && o.destination().port() == 443 && public_host(o))
                .context("ARNS_GATEWAYS must contain public HTTPS gateway origins")?;
            ensure!(
                !gateways.contains(&gateway),
                "ARNS_GATEWAYS must name distinct gateways"
            );
            gateways.push(gateway);
        }
        ensure!(
            gateways.len() != 1,
            "ARNS_GATEWAYS needs at least two gateways"
        );
        Ok(Self {
            net_card,
            renew_days: card_renew_days,
            arns,
            gateways,
            ..Self::default()
        })
    }

    pub(crate) fn with_client_cid(mut self, cid: Option<&str>) -> anyhow::Result<Self> {
        if let Some(cid) = cid.map(str::trim).filter(|s| !s.is_empty()) {
            ensure!(
                client_cid(cid),
                "NET_CARD_CLIENT_CID must be a raw or dag-pb CIDv1 with SHA-256"
            );
            self.client_cid = Some(cid.to_owned());
        }
        Ok(self)
    }

    pub(crate) fn enabled(&self) -> bool {
        self.net_card && self.client_cid.is_some()
    }

    pub(crate) fn renew_days(&self) -> u32 {
        self.renew_days
    }

    pub(crate) fn arns(&self) -> bool {
        self.arns && self.gateways.len() >= 2
    }

    /// Only a configured public origin can be signed. No request header can select it.
    pub(super) fn primary(&self, url: Option<&Url>) -> Option<String> {
        let url = url?;
        if !self.enabled() || url.scheme() != "https" {
            return None;
        }
        let origin = Origin::parse(url.as_str())?;
        (public_host(&origin) && rchat_fed::call::bare_origin(origin.as_str()))
            .then(|| origin.as_str().to_owned())
    }
}

fn public_host(origin: &Origin) -> bool {
    let host = origin.destination().host();
    let name = host.as_str();
    !host.blocked()
        && host.literal().is_none()
        && name.contains('.')
        && ![".onion", ".i2p", ".local", ".localhost"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
}

// The two encodings accepted by netcard are 36 bytes: version, codec,
// multihash tag and length, then a 32-byte digest. Check the partially
// occupied base32 groups at both ends as well as the alphabet.
fn client_cid(cid: &str) -> bool {
    cid.len() == 59
        && (cid.starts_with("bafkrei") || cid.starts_with("bafybei"))
        && matches!(cid.as_bytes()[7], b'a'..=b'h')
        && cid
            .bytes()
            .all(|b| b.is_ascii_lowercase() || matches!(b, b'2'..=b'7'))
        && matches!(
            cid.as_bytes()[58],
            b'a' | b'e' | b'i' | b'm' | b'q' | b'u' | b'y' | b'4'
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_requires_a_build_and_a_public_pinned_https_origin() {
        let site = Url::parse("https://chat.example:8443").unwrap();
        let cid = rchat_netcard::raw_cid(b"my client build");
        assert!(
            !Config::default()
                .with_client_cid(Some(&cid))
                .unwrap()
                .enabled()
        );
        let config = Config::parse(true, 7, false, None).unwrap();
        assert!(config.primary(Some(&site)).is_none());
        assert!(config.clone().with_client_cid(Some("not-a-cid")).is_err());
        let config = config.with_client_cid(Some(&cid)).unwrap();
        assert_eq!(
            config.primary(Some(&site)).as_deref(),
            Some("https://chat.example:8443")
        );
        assert!(config.primary(None).is_none());
        for url in [
            "http://chat.example",
            "https://localhost",
            "https://127.0.0.1",
            "https://router.local",
            "https://chat.example/path",
            "https://example.onion",
        ] {
            assert!(
                config.primary(Some(&Url::parse(url).unwrap())).is_none(),
                "{url}"
            );
        }
        for days in [0, 26] {
            assert!(Config::parse(true, days, false, None).is_err());
        }
    }

    #[test]
    fn gateway_configuration_cannot_turn_a_lookup_into_a_proxy() {
        let config = |value| Config::parse(false, 7, true, value);
        assert!(!config(None).unwrap().arns());
        assert!(
            config(Some("https://a.example, https://b.example/"))
                .unwrap()
                .arns()
        );
        for bad in [
            "a.example",
            "A.example,https://a.example:443",
            "a.example,http://b.example",
            "a.example,https://localhost",
            "a.example,https://127.0.0.1",
            "a.example,user@b.example",
            "a.example,b.example:8443",
            "a.example,b.example/path",
            "a.example,b.example?x",
        ] {
            assert!(config(Some(bad)).is_err(), "{bad}");
        }
    }
}
