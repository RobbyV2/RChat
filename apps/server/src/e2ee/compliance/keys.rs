//! The compliance service's keys: its device's signature key and the instance compliance key
//! that certifies it, kept together in one file that only the service reads.

use std::io::Write as _;
use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use rand::Rng;
use rchat_crypto::sig::SigningKey;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

const SETTING: &str = "E2EE_COMPLIANCE_KEY_FILE";

/// The service's two keys, each kept as its seed.
pub struct Keys {
    device: Zeroizing<[u8; 32]>,
    instance_seed: Zeroizing<[u8; 32]>,
    instance: SigningKey,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    v: u8,
    device_sk: String,
    instance_sk: String,
}

impl Keys {
    /// The seed the device's MLS signature key is made from.
    pub fn device_secret(&self) -> [u8; 32] {
        *self.device
    }

    /// The instance compliance key, with its suite id.
    pub fn instance_public(&self) -> Vec<u8> {
        self.instance.verifying_key().encode()
    }

    /// Signs `msg` with the instance compliance key; the signature starts with its suite id.
    pub fn sign(&self, msg: &[u8]) -> Vec<u8> {
        self.instance.sign(msg).encode()
    }

    fn of(device: Zeroizing<[u8; 32]>, instance_seed: Zeroizing<[u8; 32]>) -> Keys {
        let instance = SigningKey::from_seed(rchat_e2ee::profile::KEY_SUITE, &instance_seed);
        Keys {
            device,
            instance_seed,
            instance,
        }
    }

    /// The keys in `path`, or fresh ones written there (mode 0600) when it doesn't exist. A file
    /// that can't be read or doesn't hold the keys is an error naming the setting.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Keys> {
        let fail = |why: String| anyhow::anyhow!("{SETTING}: {}: {why}", path.display());
        match std::fs::read(path) {
            Ok(bytes) => {
                Keys::parse(&bytes).ok_or_else(|| fail("not a compliance key file".into()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let keys = Keys::fresh();
                keys.write(path).map_err(|e| fail(e.to_string()))?;
                Ok(keys)
            }
            Err(e) => Err(fail(e.to_string())),
        }
    }

    fn fresh() -> Keys {
        let mut rng = rand::rng();
        let mut device = Zeroizing::new([0u8; 32]);
        let mut instance = Zeroizing::new([0u8; 32]);
        rng.fill_bytes(device.as_mut());
        rng.fill_bytes(instance.as_mut());
        Keys::of(device, instance)
    }

    fn parse(bytes: &[u8]) -> Option<Keys> {
        let file: File = serde_json::from_slice(bytes).ok()?;
        let key = |text: &str| -> Option<Zeroizing<[u8; 32]>> {
            let raw = Zeroizing::new(URL_SAFE_NO_PAD.decode(text.trim()).ok()?);
            Some(Zeroizing::new(<[u8; 32]>::try_from(raw.as_slice()).ok()?))
        };
        if file.v != 1 {
            return None;
        }
        Some(Keys::of(key(&file.device_sk)?, key(&file.instance_sk)?))
    }

    fn write(&self, path: &Path) -> std::io::Result<()> {
        let text = Zeroizing::new(
            serde_json::to_string(&File {
                v: 1,
                device_sk: URL_SAFE_NO_PAD.encode(*self.device),
                instance_sk: URL_SAFE_NO_PAD.encode(*self.instance_seed),
            })
            .map_err(std::io::Error::other)?,
        );
        let mut file = private_file(path)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()
    }
}

/// A new file at `path` only the owner can read, refusing one that exists.
pub(super) fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_file_created_or_refused() {
        let dir =
            std::env::temp_dir().join(format!("rchat-compliance-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let path = dir.join("keys.json");
        let _ = std::fs::remove_file(&path);
        let made = Keys::load_or_create(&path).expect("made");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).expect("meta").permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let again = Keys::load_or_create(&path).expect("read");
        assert_eq!(made.device_secret(), again.device_secret());
        assert_eq!(made.instance_public(), again.instance_public());
        std::fs::write(&path, b"{\"v\":1}").expect("write");
        let err = Keys::load_or_create(&path)
            .err()
            .expect("refused")
            .to_string();
        assert!(err.starts_with("E2EE_COMPLIANCE_KEY_FILE: "), "{err}");
        std::fs::write(&path, b"{\"v\":2,\"device_sk\":\"\",\"instance_sk\":\"\"}").expect("write");
        assert!(Keys::load_or_create(&path).is_err());
        let unreadable = dir.join("missing-dir").join("keys.json");
        let err = Keys::load_or_create(&unreadable)
            .err()
            .expect("refused")
            .to_string();
        assert!(err.contains("E2EE_COMPLIANCE_KEY_FILE"), "{err}");
        std::fs::remove_dir_all(&dir).expect("cleanup");
    }
}
