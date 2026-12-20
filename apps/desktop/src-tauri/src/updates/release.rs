// The release service can announce a version and signature. The build decides the channel
// endpoints, installer, asset path, signing key and destination.
use crate::integration::installation::{Installation, installation};
use base64::{Engine, engine::general_purpose::STANDARD};
use rchat_desktop_core::settings::Channel;
use rchat_forwarder::{Forwarder, RoutedClient};
use semver::Version;
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Update, UpdaterExt};
use url::Url;

const DOWNLOAD: &str = "https://github.com/RobbyV2/RChat/releases/download/";
const MANIFEST_LIMIT: usize = 128 * 1024;
const PACKAGE_LIMIT: usize = 512 * 1024 * 1024;
const INVALID: &str = "The update information didn’t match this build.";
const NETWORK: &str = "Couldn’t reach GitHub. Check your connection and try again.";
const UNVERIFIED: &str = "Couldn’t verify the download. The file was discarded.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Installer {
    Image,
    Mac,
    Nsis,
    Msi,
}

impl Installer {
    pub(super) fn for_app(app: &AppHandle) -> Result<Self, &'static str> {
        let package = installation(app.clone());
        if matches!(package, Installation::Package | Installation::Scoop) {
            return Err("Use your package manager to update this installation.");
        }
        if package == Installation::Other {
            return Err("Run the installed app to check for updates.");
        }
        let key = app
            .config()
            .plugins
            .0
            .get("updater")
            .and_then(|u| u.get("pubkey"))
            .and_then(|k| k.as_str())
            .and_then(|k| STANDARD.decode(k).ok())
            .and_then(|k| String::from_utf8(k).ok())
            .and_then(|k| minisign_verify::PublicKey::decode(&k).ok());
        if key.is_none() {
            return Err("This build doesn’t have an update signing key.");
        }
        match (package, tauri_plugin_updater::target().as_deref()) {
            (Installation::AppImage, Some("linux-x86_64")) => Ok(Self::Image),
            (Installation::Mac, Some("darwin-x86_64" | "darwin-aarch64")) => Ok(Self::Mac),
            (Installation::Nsis, Some("windows-x86_64")) => Ok(Self::Nsis),
            (Installation::Msi, Some("windows-x86_64")) => Ok(Self::Msi),
            _ => Err("Use the installer you downloaded to update this build."),
        }
    }

    fn kind(self) -> &'static str {
        match self {
            Self::Image => "appimage",
            Self::Mac => "app",
            Self::Nsis => "nsis",
            Self::Msi => "msi",
        }
    }

    fn asset(self, version: &str) -> String {
        match self {
            Self::Image => format!("rchat_{version}_amd64.AppImage"),
            Self::Mac => format!("RChat_{version}_universal.app.tar.gz"),
            Self::Nsis => format!("RChat_{version}_x64-setup.exe"),
            Self::Msi => format!("RChat_{version}_x64_en-US.msi"),
        }
    }

    // The universal archive gets its versioned filename when copied into the release.
    fn signed_file(self, version: &str) -> String {
        match self {
            Self::Mac => "RChat.app.tar.gz".into(),
            _ => self.asset(version),
        }
    }
}

fn release_tag(channel: Channel, version: &Version) -> Option<String> {
    if !version.build.is_empty() {
        return None;
    }
    match channel {
        Channel::Stable if version.pre.is_empty() => Some(version.to_string()),
        Channel::Stable => None,
        Channel::Weekly => {
            let date = version.pre.as_str().strip_prefix("weekly.")?;
            if date.len() != 8 || !date.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let (year, month, day) = (&date[..4], &date[4..6], &date[6..]);
            let y = year.parse().ok()?;
            let m = time::Month::try_from(month.parse::<u8>().ok()?).ok()?;
            time::Date::from_calendar_date(y, m, day.parse().ok()?).ok()?;
            (y > 0).then(|| format!("weekly-{year}-{month}-{day}"))
        }
    }
}

fn allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && match url.host_str() {
            Some("github.com") => url.path().starts_with("/RobbyV2/RChat/releases/download/"),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com") => true,
            _ => false,
        }
}

async fn fetch(
    routed: &RoutedClient,
    url: &str,
    limit: usize,
    timeout: Duration,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Vec<u8>, &'static str> {
    let client = routed
        .apply(reqwest::Client::builder())
        .https_only(true)
        .referer(false)
        .redirect(reqwest::redirect::Policy::custom(|next| {
            if next.previous().len() <= 4 && allowed_redirect(next.url()) {
                next.follow()
            } else {
                next.stop()
            }
        }))
        .connect_timeout(Duration::from_secs(12))
        .read_timeout(Duration::from_secs(30))
        .timeout(timeout)
        .build()
        .map_err(|_| NETWORK)?;
    let mut response = client.get(url).send().await.map_err(|_| NETWORK)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err("GitHub couldn’t provide this release. Try again later.");
    }
    let total = response.content_length();
    if total.is_some_and(|len| len == 0 || len > limit as u64) {
        return Err(INVALID);
    }
    let mut bytes = Vec::new();
    let mut last = Instant::now();
    progress(0, total);
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        if chunk.len() > limit - bytes.len() {
            return Err(INVALID);
        }
        bytes
            .try_reserve(chunk.len())
            .map_err(|_| "There isn’t enough memory for the update.")?;
        bytes.extend_from_slice(&chunk);
        if last.elapsed() >= Duration::from_millis(200) {
            progress(bytes.len() as u64, total);
            last = Instant::now();
        }
    }
    if bytes.is_empty() || total.is_some_and(|len| len != bytes.len() as u64) {
        return Err("The download was interrupted. Try again.");
    }
    Ok(bytes)
}

#[derive(Clone, Serialize)]
pub(super) struct Offer {
    version: String,
    tag: String,
    #[serde(skip)]
    package: Arc<Update>,
    #[serde(skip)]
    routed: RoutedClient,
}

pub(super) async fn check(
    app: &AppHandle,
    installer: Installer,
    channel: Channel,
) -> Result<Option<Offer>, &'static str> {
    let routed = app
        .state::<Forwarder>()
        .client(None, vec![])
        .await
        .map_err(|_| NETWORK)?;
    let bytes = fetch(
        &routed,
        channel.endpoint(),
        MANIFEST_LIMIT,
        Duration::from_secs(30),
        |_, _| {},
    )
    .await?;
    let json: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
    let version = json["version"]
        .as_str()
        .filter(|v| v.len() <= 96)
        .ok_or(INVALID)?;
    let parsed = Version::parse(version).map_err(|_| INVALID)?;
    let tag = release_tag(channel, &parsed).ok_or(INVALID)?;
    if !parsed.cmp_precedence(&app.package_info().version).is_gt() {
        return Ok(None);
    }
    let target = format!(
        "{}-{}",
        tauri_plugin_updater::target().ok_or(INVALID)?,
        installer.kind()
    );
    let asset = format!("{DOWNLOAD}{tag}/{}", installer.asset(version));
    let platform = &json["platforms"][&target];
    if platform["url"].as_str() != Some(asset.as_str()) {
        return Err(INVALID);
    }
    let signature = platform["signature"].as_str().ok_or(INVALID)?;
    // Reject malformed offers before spending bandwidth on a download. This only checks
    // the declared metadata. The plugin authenticates this same immutable signature and
    // the payload before we can construct a Verified download.
    check_identity(signature, &installer.signed_file(version), version)?;
    let metadata = serde_json::json!({
        "version": version,
        "platforms": { (target.clone()): { "url": asset, "signature": signature } },
    });
    let client = routed.clone();
    let updater = app
        .updater_builder()
        .configure_client(move |builder| client.apply(builder))
        .target(target)
        .build()
        .map_err(|_| INVALID)?;
    let package = updater
        .restore_update(metadata)
        .map_err(|_| INVALID)?
        .ok_or(INVALID)?;
    Ok(Some(Offer {
        version: version.into(),
        tag,
        package: Arc::new(package),
        routed,
    }))
}

#[derive(Clone, Serialize)]
pub(super) struct Verified {
    #[serde(flatten)]
    offer: Offer,
    #[serde(skip)]
    bytes: Arc<Vec<u8>>,
}

// Match the CLI’s complete field layout so a duplicate filename or version cannot
// change its meaning. Only the authenticated comment can bind the target to the bytes.
fn signed_for(comment: &str, file: &str, version: &str) -> bool {
    let mut fields = comment.split('\t');
    let timestamp = fields.next().and_then(|s| s.strip_prefix("timestamp:"));
    timestamp.is_some_and(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
        && fields.next().and_then(|s| s.strip_prefix("file:")) == Some(file)
        && fields.next().and_then(|s| s.strip_prefix("version:")) == Some(version)
        && fields.next().is_none()
}

fn check_identity(encoded: &str, file: &str, version: &str) -> Result<(), &'static str> {
    if encoded.len() > 8192 {
        return Err(INVALID);
    }
    let raw = STANDARD.decode(encoded).map_err(|_| INVALID)?;
    let text = std::str::from_utf8(&raw).map_err(|_| INVALID)?;
    if text.lines().count() != 4 {
        return Err(INVALID);
    }
    let signature = minisign_verify::Signature::decode(text).map_err(|_| INVALID)?;
    signed_for(signature.trusted_comment(), file, version)
        .then_some(())
        .ok_or(INVALID)
}

impl Offer {
    pub fn version(&self) -> &str {
        &self.version
    }

    pub async fn download(
        &self,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<Vec<u8>, &'static str> {
        fetch(
            &self.routed,
            self.package.download_url.as_str(),
            PACKAGE_LIMIT,
            Duration::from_secs(1200),
            progress,
        )
        .await
    }

    pub fn verify(self, bytes: Vec<u8>) -> Result<Verified, &'static str> {
        self.package.verify(&bytes).map_err(|_| UNVERIFIED)?;
        Ok(Verified {
            offer: self,
            bytes: Arc::new(bytes),
        })
    }
}

impl Verified {
    pub fn version(&self) -> &str {
        self.offer.version()
    }

    pub fn install(&self) -> Result<(), &'static str> {
        self.offer
            .package
            .install(self.bytes.as_slice())
            .map_err(|_| "Couldn’t install the update. Check disk space and permissions.")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dated_weekly_and_stable_releases_never_cross() {
        for (version, stable, weekly) in [
            ("1.2.3", Some("1.2.3"), None),
            ("1.2.4-weekly.20261212", None, Some("weekly-2026-12-12")),
            ("1.2.4-weekly.1", None, None),
            ("1.2.4-weekly.20261312", None, None),
            ("1.2.4-weekly.20260229", None, None),
            ("1.2.4-weekly.20240229", None, Some("weekly-2024-02-29")),
            ("1.2.4-weekly.20260431", None, None),
            ("1.2.4-rc.1", None, None),
            ("1.2.4+local", None, None),
        ] {
            let version = Version::parse(version).unwrap();
            assert_eq!(release_tag(Channel::Stable, &version).as_deref(), stable);
            assert_eq!(release_tag(Channel::Weekly, &version).as_deref(), weekly);
        }
    }

    #[test]
    fn trusted_comment_has_one_exact_filename_and_version() {
        let file = Installer::Mac.signed_file("1.2.3");
        let valid = format!("timestamp:42\tfile:{file}\tversion:1.2.3");
        assert!(signed_for(&valid, &file, "1.2.3"));
        assert!(!signed_for(&valid, &file, "1.2.4"));
        assert!(!signed_for(
            &valid,
            &Installer::Nsis.signed_file("1.2.3"),
            "1.2.3"
        ));
        for extra in ["\tfile:other", "\tversion:2.0.0", "\n"] {
            assert!(!signed_for(&format!("{valid}{extra}"), &file, "1.2.3"));
        }
    }

    #[test]
    fn malformed_or_substituted_offers_fail_before_download() {
        // Structurally readable fields only. No cryptographic material is needed here.
        let mut packet = [0u8; 74];
        packet[..2].copy_from_slice(b"ED");
        let file = Installer::Nsis.signed_file("1.2.3");
        let text = format!(
            "untrusted comment: test\n{}\ntrusted comment: timestamp:42\tfile:{file}\tversion:1.2.3\n{}\n",
            STANDARD.encode(packet),
            STANDARD.encode([0u8; 64]),
        );
        let metadata = STANDARD.encode(&text);
        assert!(check_identity(&metadata, &file, "1.2.3").is_ok());
        assert!(check_identity(&metadata, &Installer::Msi.signed_file("1.2.3"), "1.2.3").is_err());
        assert!(check_identity(&metadata, &file, "1.2.4").is_err());
        for bad in [
            String::new(),
            "!".repeat(8193),
            STANDARD.encode(text + "extra"),
        ] {
            assert!(check_identity(&bad, &file, "1.2.3").is_err());
        }
    }

    #[test]
    fn redirects_allow_only_the_release_and_asset_hosts() {
        for (url, allowed) in [
            (
                "https://github.com/RobbyV2/RChat/releases/download/1.2.3/latest.json",
                true,
            ),
            ("https://release-assets.githubusercontent.com/1?a=b", true),
            (
                "https://github.com/elsewhere/releases/download/1.2.3/latest.json",
                false,
            ),
            ("http://objects.githubusercontent.com/a", false),
            ("https://objects.githubusercontent.com:7000/x", false),
            ("https://github.com@127.0.0.1/x", false),
            ("https://user@objects.githubusercontent.com/x", false),
            ("https://objects.githubusercontent.com.example.org/x", false),
            ("file:///tmp/update", false),
        ] {
            assert_eq!(allowed_redirect(&Url::parse(url).unwrap()), allowed);
        }
    }

    #[test]
    fn installer_names_match_the_release_job() {
        assert_eq!(
            Installer::Image.asset("1.2.3"),
            "rchat_1.2.3_amd64.AppImage"
        );
        assert_eq!(
            Installer::Mac.asset("1.2.3"),
            "RChat_1.2.3_universal.app.tar.gz"
        );
        assert_eq!(Installer::Mac.signed_file("1.2.3"), "RChat.app.tar.gz");
        assert_eq!(Installer::Nsis.asset("1.2.3"), "RChat_1.2.3_x64-setup.exe");
        assert_eq!(Installer::Msi.asset("1.2.3"), "RChat_1.2.3_x64_en-US.msi");
    }
}
