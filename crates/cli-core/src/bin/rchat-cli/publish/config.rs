//! A preview resolves the destination without opening its credentials.
use rchat_cli_core::files::open_regular;
use rchat_netguard::client::Origin;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    io::Read,
    path::{Path, PathBuf},
};
use url::{Position, Url};
use zeroize::Zeroizing;

const CONFIG_LIMIT: u64 = 64 * 1024;
const SECRET_LIMIT: u64 = 4096;
const CONFIG: &str = "Check the publishing file's size, ownership and private permissions.";
const SECRET: &str = "Use a private file containing one access token or XMPP password.";
const INVALID: &str = "Check the publishing TOML and the fields for each destination.";
const ENDPOINT: &str = "Use a canonical HTTPS origin or an HTTPS BOSH endpoint for XMPP.";
const NAME: &str = "Use a short destination name starting with a letter or digit, with only ASCII letters, digits, hyphens and underscores.";

pub(super) struct Destination {
    pub endpoint: Url,
    pub target: Target,
    secret_file: PathBuf,
}

pub(super) enum Target {
    Matrix { sender: String, room: String },
    Xmpp { sender: String, recipient: String },
    PeerTube { channel: u64 },
    Mastodon,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    destinations: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    protocol: String,
    endpoint: String,
    secret_file: String,
    sender: Option<String>,
    room: Option<String>,
    recipient: Option<String>,
    channel: Option<u64>,
}

fn private_text(
    path: &Path,
    limit: u64,
    error: &'static str,
) -> Result<Zeroizing<String>, &'static str> {
    let (file, len) = open_regular(path, limit).map_err(|_| error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().map_err(|_| error)?;
        if meta.uid() != rustix::process::geteuid().as_raw()
            || !matches!(meta.mode() & 0o7777, 0o400 | 0o600)
            || meta.nlink() != 1
        {
            return Err(error);
        }
    }
    // Check permissions and read on the very same handle. Reject growth or
    // truncation during the read, including an extra line after the token.
    let mut text = Zeroizing::new(String::with_capacity(len as usize + 1));
    if file
        .take(len + 1)
        .read_to_string(&mut text)
        .map_err(|_| error)?
        != len as usize
    {
        return Err(error);
    }
    Ok(text)
}

fn check_name(name: &str) -> Result<(), &'static str> {
    if name.len() > 64
        || !name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return Err(NAME);
    }
    Ok(())
}

fn endpoint(raw: &str, bosh: bool) -> Result<Url, &'static str> {
    if raw.len() > 2048 {
        return Err(ENDPOINT);
    }
    let url = Url::parse(raw).map_err(|_| ENDPOINT)?;
    let origin = Origin::parse(&url[..Position::BeforePath]).ok_or(ENDPOINT)?;
    let host = origin.destination().host().as_str();
    // Compare the spelling before URL normalization to reject aliases,
    // discarded path components and empty user information.
    if !origin.tls()
        || host == "onion"
        || host.ends_with(".onion")
        || url.query().is_some()
        || url.fragment().is_some()
        || (raw != url.as_str() && raw != origin.as_str())
        || (!bosh && url.path() != "/")
        || url.path().contains("//")
        || !url
            .path()
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/-._~".contains(&b))
    {
        return Err(ENDPOINT);
    }
    Ok(url)
}

impl Entry {
    fn checked(self) -> Result<Destination, &'static str> {
        let target = match (
            self.protocol.as_str(),
            self.sender,
            self.room,
            self.recipient,
            self.channel,
        ) {
            ("matrix", Some(sender), Some(room), None, None) => {
                super::matrix::validate(&sender, &room)?;
                Target::Matrix { sender, room }
            }
            ("xmpp", Some(sender), None, Some(recipient), None) => {
                super::xmpp::validate(&sender, &recipient)?;
                Target::Xmpp { sender, recipient }
            }
            ("peertube", None, None, None, Some(channel)) if channel > 0 => {
                Target::PeerTube { channel }
            }
            ("mastodon", None, None, None, None) => Target::Mastodon,
            _ => return Err(INVALID),
        };
        let endpoint = endpoint(&self.endpoint, matches!(target, Target::Xmpp { .. }))?;
        let secret_file = Path::new(&self.secret_file);
        if !secret_file.is_absolute()
            || secret_file.file_name().is_none()
            || self.secret_file.chars().any(char::is_control)
        {
            return Err("Set secret_file to an absolute file path.");
        }
        Ok(Destination {
            endpoint,
            target,
            secret_file: self.secret_file.into(),
        })
    }
}

pub(super) fn load(path: &Path, name: &str) -> Result<Destination, &'static str> {
    check_name(name)?;
    let text = private_text(path, CONFIG_LIMIT, CONFIG)?;
    let config: Config = toml::from_str(&text).map_err(|_| INVALID)?;
    let mut selected = None;
    for (key, entry) in config.destinations {
        check_name(&key)?;
        let destination = entry.checked()?;
        if key == name {
            selected = Some(destination);
        }
    }
    selected.ok_or("No such publishing destination.")
}

impl Destination {
    pub(super) fn secret(&self) -> Result<Zeroizing<String>, &'static str> {
        let mut value = private_text(&self.secret_file, SECRET_LIMIT, SECRET)?;
        if value.ends_with('\n') {
            value.pop();
            if value.ends_with('\r') {
                value.pop();
            }
        }
        // Spaces can be part of an XMPP password. A bearer token must be
        // supplied on its own, without a scheme or surrounding whitespace.
        if value.trim().is_empty()
            || value.chars().any(char::is_control)
            || (!matches!(self.target, Target::Xmpp { .. })
                && !value.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(SECRET);
        }
        Ok(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::NamedTempFile;

    fn entry(name: &str, protocol: &str, endpoint: &str, secret: &Path, fields: &str) -> String {
        let path = serde_json::to_string(secret).unwrap();
        format!(
            "[destinations.{name}]\nprotocol = '{protocol}'\nendpoint = '{endpoint}'\nsecret_file = {path}\n{fields}\n"
        )
    }

    #[test]
    fn preview_selects_one_typed_destination_and_reads_no_secret() {
        let config = NamedTempFile::new().unwrap();
        let missing = config.path().with_extension("missing");
        let mut data = String::new();
        for (name, protocol, address, fields) in [
            (
                "room",
                "matrix",
                "https://matrix.test",
                "sender='@alice:chat.test'\nroom='!id:chat.test'",
            ),
            (
                "chat",
                "xmpp",
                "https://example.test/xmpp/http-bind",
                "sender='a@example.test'\nrecipient='b@example.test/phone'",
            ),
            (
                "my-video_1",
                "peertube",
                "https://localhost:8443/",
                "channel=42",
            ),
            ("social", "mastodon", "https://[::1]", ""),
        ] {
            data.push_str(&entry(name, protocol, address, &missing, fields));
        }
        fs::write(config.path(), data).unwrap();
        let read = |name| load(config.path(), name).unwrap();
        assert!(matches!(read("room").target, Target::Matrix { .. }));
        let chat = read("chat");
        assert!(matches!(chat.target, Target::Xmpp { .. }));
        assert_eq!(chat.endpoint.path(), "/xmpp/http-bind");
        assert!(matches!(
            read("my-video_1").target,
            Target::PeerTube { channel: 42 }
        ));
        assert!(matches!(read("social").target, Target::Mastodon));
        assert!(load(config.path(), "unknown").is_err());
        assert!(chat.secret().is_err());
    }

    #[test]
    fn extra_fields_wrong_protocol_and_invalid_identifiers_are_rejected() {
        let config = NamedTempFile::new().unwrap();
        let path = config.path();
        for (protocol, fields) in [
            ("Mastodon", ""),
            ("other", ""),
            ("mastodon", "token='private-value'"),
            ("mastodon", "sender='@me:chat.test'"),
            ("mastodon", "protocol='matrix'"),
            ("peertube", "channel=0"),
            ("peertube", "channel=-1"),
            ("peertube", "channel='42'"),
            ("peertube", "channel=1\nroom='!room'"),
            ("matrix", "sender='@me:chat.test'"),
            ("matrix", "sender='@me:chat.test'\nroom='#alias:chat.test'"),
            (
                "xmpp",
                "sender='a@chat.test/phone'\nrecipient='b@chat.test'",
            ),
            (
                "xmpp",
                "sender='a@chat.test'\nrecipient='b@chat.test'\nchannel=1",
            ),
        ] {
            fs::write(
                path,
                entry("home", protocol, "https://chat.test", path, fields),
            )
            .unwrap();
            let error = load(path, "home").err().unwrap();
            assert!(!error.contains("private-value"));
        }
        let make = |name, secret| entry(name, "mastodon", "https://chat.test", secret, "");
        fs::write(path, make("home", Path::new("relative"))).unwrap();
        assert!(load(path, "home").is_err());
        fs::write(path, format!("unknown=true\n{}", make("home", path))).unwrap();
        assert!(load(path, "home").is_err());
        fs::write(path, make("home", path) + &make("'wrong name'", path)).unwrap();
        assert!(load(path, "home").is_err());
    }

    #[test]
    fn only_canonical_https_destinations_are_displayed_or_contacted() {
        for name in ["", "-send", "../other", "two words", "a\nb", "a\u{202e}b"] {
            assert!(check_name(name).is_err());
        }
        assert!(check_name(&"a".repeat(65)).is_err());
        assert!(endpoint("https://127.0.0.1:8443", false).is_ok());
        assert!(endpoint("https://host.test/http-bind", false).is_err());
        for raw in [
            "http://localhost",
            "https://user:pass@host.test",
            "https://@host.test",
            "https://host.test/?secret",
            "https://host.test/#info",
            "https://host.onion",
            "https://host.onion.",
            "https://Host.test",
            "https://host.test:443",
            "https://host.test:0",
            "https://127.1",
            "https://host.test/../bind",
            "https://host.test/%2fbind",
            "https://host.test//bind",
            "https://host.test/\\bind",
            "https://host.test/\nbind",
        ] {
            assert!(endpoint(raw, true).is_err(), "{raw}");
        }
    }

    #[test]
    fn secret_is_one_bounded_line_read_at_send_time() {
        let config = NamedTempFile::new().unwrap();
        let secret = NamedTempFile::new().unwrap();
        fs::write(
            config.path(),
            entry("home", "mastodon", "https://chat.test", secret.path(), ""),
        )
        .unwrap();
        let mut destination = load(config.path(), "home").unwrap();
        for bad in [
            "",
            " ",
            "Bearer token",
            "one\ntwo",
            "one\n\n",
            "a\0b",
            "a\rb",
        ] {
            fs::write(secret.path(), bad).unwrap();
            assert!(destination.secret().is_err());
        }
        fs::write(secret.path(), "token\r\n").unwrap();
        assert!(destination.secret().unwrap().as_str() == "token");
        fs::write(secret.path(), " replacement password \n").unwrap();
        destination.target = Target::Xmpp {
            sender: "a@chat.test".into(),
            recipient: "b@chat.test".into(),
        };
        assert!(destination.secret().unwrap().as_str() == " replacement password ");
        secret.as_file().set_len(SECRET_LIMIT + 1).unwrap();
        assert!(destination.secret().is_err());
        config.as_file().set_len(CONFIG_LIMIT + 1).unwrap();
        assert_eq!(load(config.path(), "home").err(), Some(CONFIG));
    }

    #[cfg(unix)]
    #[test]
    fn both_files_must_be_private_and_regular() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let config = NamedTempFile::new().unwrap();
        let secret = NamedTempFile::new().unwrap();
        fs::write(
            config.path(),
            entry("home", "mastodon", "https://chat.test", secret.path(), ""),
        )
        .unwrap();
        fs::write(secret.path(), "token").unwrap();
        let destination = load(config.path(), "home").unwrap();
        for mode in [0o640, 0o601, 0o700] {
            for path in [config.path(), secret.path()] {
                fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            }
            assert!(load(config.path(), "home").is_err());
            assert!(destination.secret().is_err());
        }
        for path in [config.path(), secret.path()] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o400)).unwrap();
        }
        assert!(load(config.path(), "home").unwrap().secret().is_ok());
        let dir = tempfile::tempdir().unwrap();
        let alias = dir.path().join("alias");
        symlink(config.path(), &alias).unwrap();
        assert!(load(&alias, "home").is_err());
        fs::hard_link(secret.path(), dir.path().join("other")).unwrap();
        assert!(destination.secret().is_err());
    }
}
