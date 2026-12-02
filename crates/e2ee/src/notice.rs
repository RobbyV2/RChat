//! Signed notices: what a manager's device signs when a server's encryption turns on or off, or
//! its settings change.

use crate::Error;
use crate::codec::{hex, lp};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// Most managers a notice names.
pub const MANAGERS_MAX: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoticeKind {
    On,
    Off,
    Settings,
}

/// How much messages are padded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Pad {
    Standard,
    Large,
    Off,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SpaceSettings {
    pub public: bool,
    pub compliance: bool,
    pub history_share: bool,
    pub link_previews: bool,
    pub webhooks_plain: bool,
    pub require_e2ee_calls: bool,
    pub disappear_secs: u32,
    pub rotate_secs: u32,
    pub pad: Pad,
    /// The accounts whose later notices are accepted without a warning.
    pub managers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Notice {
    pub kind: NoticeKind,
    pub space: String,
    pub generation: u32,
    pub settings: SpaceSettings,
    pub actor: String,
    pub device: String,
    /// When it was signed, in milliseconds.
    pub ts: u64,
    /// The hash of the space's previous notice, empty for its first.
    pub prev: String,
}

#[derive(Deserialize)]
struct Versioned {
    v: u64,
    #[serde(flatten)]
    notice: Notice,
}

/// Reads a notice body. Fields it does not know are ignored.
pub fn parse_notice(body: &[u8]) -> Result<Notice, Error> {
    let Versioned { v, notice } = serde_json::from_slice(body).map_err(|_| Error::Notice)?;
    if v != 1 || notice.settings.managers.len() > MANAGERS_MAX {
        return Err(Error::Notice);
    }
    Ok(notice)
}

/// The hash a later notice names this one by: over the stored bytes.
pub fn notice_hash(body: &[u8]) -> String {
    hex(&Sha256::digest(body))
}

/// What the actor's device signs.
pub fn notice_sig_input(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 17);
    // The label is shorter than a length can count.
    let _ = lp(&mut out, b"rchat notice v1");
    out.extend_from_slice(body);
    out
}

/// Whether `body` is a notice that follows the one hashed as `prev_hash` (empty: the first).
pub fn chain_ok(prev_hash: &str, body: &[u8]) -> bool {
    parse_notice(body).is_ok_and(|n| n.prev == prev_hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(v: u32, managers: usize, prev: &str, extra: &str) -> Vec<u8> {
        let names: Vec<String> = (0..managers).map(|i| format!("\"m{i}\"")).collect();
        format!(
            r#"{{"v":{v},"kind":"settings","space":"aa","generation":2,"settings":{{"public":false,"compliance":false,"history_share":true,"link_previews":false,"webhooks_plain":false,"require_e2ee_calls":true,"disappear_secs":0,"rotate_secs":604800,"pad":"large","managers":[{}]{extra}}},"actor":"alice","device":"000102030405060708090a0b0c0d0e0f","ts":1700000000000,"prev":"{prev}"{extra}}}"#,
            names.join(",")
        )
        .into_bytes()
    }

    #[test]
    fn notice_parse_ignores_unknown_fields() {
        let plain = parse_notice(&body(1, 2, "", "")).unwrap();
        assert_eq!(plain.kind, NoticeKind::Settings);
        assert_eq!(plain.settings.pad, Pad::Large);
        assert_eq!(plain.settings.managers, ["m0", "m1"]);
        assert_eq!(plain.ts, 1_700_000_000_000);
        assert_eq!(
            parse_notice(&body(1, 2, "", r#","later":{"x":1}"#)),
            Ok(plain)
        );
    }

    #[test]
    fn notice_parse_refuses_other_versions_and_long_lists() {
        assert_eq!(parse_notice(&body(2, 1, "", "")), Err(Error::Notice));
        assert!(parse_notice(&body(1, 50, "", "")).is_ok());
        assert_eq!(parse_notice(&body(1, 51, "", "")), Err(Error::Notice));
        assert_eq!(parse_notice(b"{}"), Err(Error::Notice));
        assert_eq!(parse_notice(b"not json"), Err(Error::Notice));
    }

    #[test]
    fn notice_chain_detects_wrong_prev() {
        let first = body(1, 1, "", "");
        let hash = notice_hash(&first);
        assert_eq!(hash.len(), 64);
        assert!(chain_ok("", &first));
        assert!(chain_ok(&hash, &body(1, 1, &hash, "")));
        assert!(!chain_ok(&hash, &first));
        assert!(!chain_ok("", &body(1, 1, &hash, "")));
    }

    #[test]
    fn the_signed_input_is_the_label_then_the_body() {
        let input = notice_sig_input(b"{}");
        assert_eq!(&input[..2], [0, 15]);
        assert_eq!(&input[2..17], b"rchat notice v1");
        assert_eq!(&input[17..], b"{}");
    }
}
