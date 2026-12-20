use std::sync::OnceLock;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub mod security;

static KEY: OnceLock<Vec<u8>> = OnceLock::new();

/// Sets the key that names people in this instance's logs, once at startup. Without it a key
/// of this process is used.
pub fn set_key(secret: &crate::secret::Secret) {
    let _ = KEY.set(secret.expose().as_bytes().to_vec());
}

fn key() -> &'static [u8] {
    KEY.get_or_init(|| crate::identity::random_id().into_bytes())
}

/// A person's name as a log line shows it: `user#` and 8 hex digits of a keyed hash, the same
/// for the same name on this instance and different on another. The name itself is never
/// written.
pub struct Personal<'a>(pub &'a str);

impl std::fmt::Display for Personal<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut mac = Hmac::<Sha256>::new_from_slice(key()).expect("HMAC accepts any key");
        mac.update(self.0.as_bytes());
        let tag = mac.finalize().into_bytes();
        write!(f, "user#{}", hex::encode(&tag[..4]))
    }
}

#[cfg(test)]
mod tests {
    use super::Personal;

    #[test]
    fn a_name_is_logged_as_a_stable_tag() {
        let a = Personal("alice").to_string();
        assert!(a.starts_with("user#") && a.len() == 13, "{a}");
        assert!(!a.contains("alice"));
        assert_eq!(a, Personal("alice").to_string());
        assert_ne!(a, Personal("bob").to_string());
    }
}
