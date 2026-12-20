//! Process configuration. Nothing logged here contains a URL, credential or
//! private device material. Read mounted secrets once at startup.
use rchat_p2p::host::Local;
use std::{fs, path::PathBuf};
use url::Url;
use zeroize::Zeroizing;

pub struct Config {
    pub(super) instance: Url,
    pub(super) secret: Zeroizing<String>,
    pub(super) dir: PathBuf,
}

impl Config {
    pub fn read(env: impl Fn(&str) -> Option<String>) -> Result<Self, Local> {
        let given = |name: &str| {
            env(name)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        };
        let port = given("SERVER_PORT").unwrap_or_else(|| "3000".into());
        let url = given("BRIDGE_API_URL").unwrap_or_else(|| format!("http://127.0.0.1:{port}"));
        let instance = Url::parse(&url)
            .ok()
            .filter(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.has_host()
                    && u.username().is_empty()
                    && u.password().is_none()
            })
            .ok_or_else(|| Local::new("BRIDGE_API_URL must be an http or https URL"))?;
        let secret = if let Some(text) = given("BRIDGE_SECRET") {
            text
        } else {
            let file = given("BRIDGE_SECRET_FILE")
                .ok_or_else(|| Local::new("BRIDGE_SECRET or BRIDGE_SECRET_FILE must be set"))?;
            let text = Zeroizing::new(
                fs::read_to_string(file)
                    .map_err(|_| Local::new("BRIDGE_SECRET_FILE cannot be read"))?,
            );
            if text.trim().is_empty() {
                return Err(Local::new("BRIDGE_SECRET_FILE is empty"));
            }
            text.trim().to_owned()
        };
        let dir = given("BRIDGE_DATA_DIR").unwrap_or_else(|| "/data/bridge".into());
        Ok(Self {
            instance,
            secret: Zeroizing::new(secret),
            dir: dir.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn direct_precedes_mounted_secret_and_errors_do_not_disclose_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("secret");
        let file = path.to_string_lossy();
        let read = |env: &[(&str, &str)]| {
            Config::read(|k| {
                env.iter()
                    .find(|(n, _)| k == *n)
                    .map(|(_, s)| s.to_string())
            })
        };
        assert!(read(&[]).is_err());
        let direct = read(&[
            ("BRIDGE_SECRET", "  local "),
            ("BRIDGE_SECRET_FILE", &file),
            ("SERVER_PORT", "3002"),
        ])
        .unwrap();
        assert_eq!(&*direct.secret, "local");
        assert_eq!(direct.dir, PathBuf::from("/data/bridge"));
        assert_eq!(direct.instance.port(), Some(3002));
        assert!(read(&[("BRIDGE_SECRET_FILE", &file)]).is_err());
        fs::write(&path, " secret from file\n").unwrap();
        let mounted = read(&[("BRIDGE_SECRET_FILE", &file)]).unwrap();
        assert_eq!(&*mounted.secret, "secret from file");
        let error = read(&[
            ("BRIDGE_API_URL", "https://name:password@example.net"),
            ("BRIDGE_SECRET", "secret"),
        ])
        .err()
        .unwrap();
        assert!(!error.0.contains("password"));
    }
}
