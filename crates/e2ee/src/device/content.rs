//! Content in its envelope as a device seals and opens it: the place it is bound to, the checks
//! an opened envelope passes, and the items a key backup is made of.

use aes_gcm::aead::{Aead as _, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use serde::Deserialize;

use crate::codec::{self, lp};
use crate::envelope::{self, Aad, Envelope, Row};
use crate::notice::Pad;

/// The place a ciphertext is bound to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Fields {
    /// The group id, hex.
    pub group: String,
    pub epoch: u64,
    pub leaf: u32,
    /// 0, or a disappearing timer in seconds.
    pub timer: u32,
    /// The timer's window the content was sealed in; 0 without a timer.
    pub window: u32,
    pub row: u8,
    /// `c:<channel id>` or `d:<dm id>`.
    pub scope: String,
    #[serde(rename = "threadRoot")]
    pub thread_root: u64,
    pub target: u64,
}

impl Fields {
    fn aad(&self) -> Option<Vec<u8>> {
        let group = codec::unhex(&self.group)?;
        Some(
            Aad {
                group_id: &group,
                epoch: self.epoch,
                sender_leaf: self.leaf,
                timer: self.timer,
                window: self.window,
                row: Row::from_byte(self.row)?,
                scope: &self.scope,
                thread_root: self.thread_root,
                target: self.target,
            }
            .encode(),
        )
    }

    fn key(&self, root: &[u8; 32]) -> Option<[u8; 32]> {
        let secret = envelope::scope_secret(root, &self.scope).ok()?;
        envelope::content_key(&secret, self.leaf).ok()
    }
}

/// The fields every inner payload has; the others ride along in its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InnerHead {
    pub kind: String,
    pub id: String,
    /// When the sender made it, in milliseconds.
    pub ts: u64,
    pub from_username: String,
    pub from_device: String,
    pub exp: u32,
    /// The franking key, base64url.
    pub fk: String,
}

fn whole(v: &serde_json::Value, max: f64) -> Option<u64> {
    let n = v.as_f64()?;
    (n >= 0.0 && n <= max && n.fract() == 0.0).then_some(n as u64)
}

/// The inner payload's fields, from its bytes as signed; `None` for bytes that are not one.
pub fn parse_inner(bytes: &[u8]) -> Option<InnerHead> {
    let text = std::str::from_utf8(bytes).ok()?;
    let v: serde_json::Value = serde_json::from_str(text).ok()?;
    let text_of = |k: &str| v.get(k)?.as_str().map(str::to_owned);
    let from = v.get("from")?;
    if v.get("v")?.as_f64()? != 1.0 || !from.is_object() {
        return None;
    }
    Some(InnerHead {
        kind: text_of("k")?,
        id: text_of("id")?,
        ts: whole(v.get("ts")?, 9_007_199_254_740_991.0)?,
        from_username: from.get("u")?.as_str()?.to_owned(),
        from_device: from.get("d")?.as_str()?.to_owned(),
        exp: u32::try_from(whole(v.get("exp")?, f64::from(u32::MAX))?).ok()?,
        fk: text_of("fk")?,
    })
}

/// Whether an inner payload of `len` bytes and its signature fit an envelope.
pub fn fits(len: usize, pad: Pad) -> bool {
    envelope::bucket(pad, envelope::plain_len(len, envelope::SIG_LEN)).is_some()
}

/// What a sealed message carries: the envelope (base64url) and its franking commitment (hex).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sealed {
    pub env: String,
    pub frank: String,
}

/// Seals `inner` (its JSON bytes) in the place `f` under `root`, the epoch's content secret or a
/// timer window key, signed by `sign`. `None` when the content does not fit an envelope or its
/// franking key or timer is not the place's.
pub fn seal(
    root: &[u8; 32],
    f: &Fields,
    inner: &[u8],
    sign: impl FnOnce(&[u8]) -> Vec<u8>,
    pad: Pad,
    nonce: [u8; 12],
) -> Option<Sealed> {
    let head = parse_inner(inner)?;
    let fk: [u8; 32] = codec::unb64u(&head.fk)?.try_into().ok()?;
    if head.exp != f.timer || !fits(inner.len(), pad) {
        return None;
    }
    let aad = f.aad()?;
    let sig = sign(&envelope::sig_input(&aad, inner));
    if sig.len() != envelope::SIG_LEN {
        return None;
    }
    let key = f.key(root)?;
    let ciphertext = envelope::seal(&key, nonce, &aad, inner, &sig, pad).ok()?;
    let env = Envelope {
        group_id: codec::unhex(&f.group)?,
        epoch: f.epoch,
        sender_leaf: f.leaf,
        timer: f.timer,
        window: f.window,
        nonce,
        ciphertext,
    };
    Some(Sealed {
        env: codec::b64u(&env.encode()),
        frank: envelope::frank(&fk, &aad, inner),
    })
}

/// Why an envelope did not open as the place and its sender say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    Group,
    Epoch,
    Decrypt,
    Signature,
    Frank,
    Timer,
}

impl Refused {
    pub const fn name(self) -> &'static str {
        match self {
            Refused::Group => "group",
            Refused::Epoch => "epoch",
            Refused::Decrypt => "decrypt",
            Refused::Signature => "signature",
            Refused::Frank => "frank",
            Refused::Timer => "timer",
        }
    }
}

/// What an envelope opened to: the inner payload as signed, the signature and the associated
/// data it was signed with (a forward carries them, a report reveals them).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedInner {
    pub head: InnerHead,
    pub raw: Vec<u8>,
    pub sig: Vec<u8>,
    pub aad: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opened {
    Ok(SignedInner),
    /// Signed by the signer, but naming another account or device as its sender.
    Sender(SignedInner),
    Refused(Refused),
}

/// The device that holds the sending leaf: its key (with its suite id, or a bare Ed25519 key of
/// a device made before the profile's suite), its account and its id.
pub struct Signer<'a> {
    pub public: &'a [u8],
    pub username: &'a str,
    pub device: &'a str,
}

/// Opens an envelope stored in the place `f`, checking it against the device that holds its
/// leaf.
pub fn open(root: &[u8; 32], env: &str, f: &Fields, frank: &str, signer: &Signer<'_>) -> Opened {
    let refused = Opened::Refused;
    let header = codec::unb64u(env).and_then(|b| Envelope::decode(&b).ok());
    let Some(header) = header.filter(|h| codec::hex(&h.group_id) == f.group) else {
        return refused(Refused::Group);
    };
    if header.epoch != f.epoch {
        return refused(Refused::Epoch);
    }
    if header.sender_leaf != f.leaf || header.timer != f.timer || header.window != f.window {
        return refused(Refused::Decrypt);
    }
    let (Some(aad), Some(key)) = (f.aad(), f.key(root)) else {
        return refused(Refused::Decrypt);
    };
    let sig_len = envelope::sig_len(signer.public);
    let Ok((raw, sig)) = envelope::open(&key, &header.nonce, &aad, &header.ciphertext, sig_len)
    else {
        return refused(Refused::Decrypt);
    };
    let Some(head) = parse_inner(&raw) else {
        return refused(Refused::Decrypt);
    };
    if !codec::verify_stored(signer.public, &envelope::sig_input(&aad, &raw), &sig) {
        return refused(Refused::Signature);
    }
    let fk: Option<[u8; 32]> = codec::unb64u(&head.fk).and_then(|k| k.try_into().ok());
    if !fk.is_some_and(|fk| envelope::matches_frank(frank, &fk, &aad, &raw)) {
        return refused(Refused::Frank);
    }
    if head.exp != header.timer {
        return refused(Refused::Timer);
    }
    let sender = head.from_username == signer.username && head.from_device == signer.device;
    let signed = SignedInner {
        head,
        raw,
        sig,
        aad,
    };
    match sender {
        true => Opened::Ok(signed),
        false => Opened::Sender(signed),
    }
}

fn label(text: &str) -> Vec<u8> {
    let mut out = Vec::new();
    // Labels are short constants.
    let _ = lp(&mut out, text.as_bytes());
    out
}

/// The HPKE info a backup header is sealed under: `lp("rchat e2ee header v1") || lp(username)
/// || u32 version`.
pub fn header_info(username: &str, version: u32) -> Option<Vec<u8>> {
    let mut out = label("rchat e2ee header v1");
    lp(&mut out, username.as_bytes()).ok()?;
    out.extend_from_slice(&version.to_be_bytes());
    Some(out)
}

/// The key of one backup item: HKDF-Expand(items key, lp("rchat e2ee item v1") || lp(username)
/// || lp(kind) || lp(item) || u32 version, 32).
pub fn item_key(
    items_key: &[u8],
    username: &str,
    kind: &str,
    item: &str,
    version: u32,
) -> Option<[u8; 32]> {
    let mut info = label("rchat e2ee item v1");
    for part in [username, kind, item] {
        lp(&mut info, part.as_bytes()).ok()?;
    }
    info.extend_from_slice(&version.to_be_bytes());
    let mut out = [0u8; 32];
    hkdf::Hkdf::<sha2::Sha256>::from_prk(items_key)
        .ok()?
        .expand(&info, &mut out)
        .ok()?;
    Some(out)
}

/// The 12-byte nonce, then `plain` under AES-256-GCM.
pub fn seal_item(key: &[u8; 32], plain: &[u8], nonce: [u8; 12]) -> Option<Vec<u8>> {
    let sealed = Aes256Gcm::new(key.into())
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plain,
                aad: &[],
            },
        )
        .ok()?;
    Some([&nonce[..], &sealed].concat())
}

/// What `seal_item` sealed; `None` when it doesn't open under `key`.
pub fn open_item(key: &[u8; 32], sealed: &[u8]) -> Option<Vec<u8>> {
    if sealed.len() < 28 {
        return None;
    }
    let (nonce, ct) = sealed.split_at(12);
    Aes256Gcm::new(key.into())
        .decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: &[] })
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::SignatureKeys;

    fn fields(timer: u32) -> Fields {
        Fields {
            group: "ab".repeat(16),
            epoch: 4,
            leaf: 2,
            timer,
            window: 0,
            row: 1,
            scope: "d:7".into(),
            thread_root: 0,
            target: 0,
        }
    }

    fn inner(exp: u32, from: &str) -> Vec<u8> {
        format!(
            r#"{{"v":1,"k":"text","id":"m1","ts":5,"from":{{"u":"{from}","d":"dev"}},"exp":{exp},"fk":"{}","body":{{"text":"hi"}}}}"#,
            codec::b64u(&[9; 32])
        )
        .into_bytes()
    }

    #[test]
    fn content_opens_only_as_its_place_and_sender_say() {
        let keys = SignatureKeys::from_seed(&[5; 32]);
        let root = [1; 32];
        let f = fields(0);
        let sealed = seal(
            &root,
            &f,
            &inner(0, "al"),
            |m| keys.sign_bytes(m),
            Pad::Standard,
            [3; 12],
        )
        .expect("seals");
        assert_eq!(sealed.frank.len(), 128);
        let signer = Signer {
            public: keys.public(),
            username: "al",
            device: "dev",
        };
        let Opened::Ok(signed) = open(&root, &sealed.env, &f, &sealed.frank, &signer) else {
            panic!("opens");
        };
        assert_eq!(signed.head.kind, "text");
        assert_eq!(signed.raw, inner(0, "al"));
        let other = Signer {
            username: "bo",
            ..signer
        };
        assert!(matches!(
            open(&root, &sealed.env, &f, &sealed.frank, &other),
            Opened::Sender(_)
        ));
        let wrong = |f: Fields| open(&root, &sealed.env, &f, &sealed.frank, &signer);
        assert_eq!(
            wrong(Fields {
                epoch: 5,
                ..f.clone()
            }),
            Opened::Refused(Refused::Epoch)
        );
        assert_eq!(
            wrong(Fields {
                group: "cd".repeat(16),
                ..f.clone()
            }),
            Opened::Refused(Refused::Group)
        );
        assert_eq!(
            wrong(Fields {
                leaf: 3,
                ..f.clone()
            }),
            Opened::Refused(Refused::Decrypt)
        );
        assert_eq!(
            wrong(Fields {
                target: 1,
                ..f.clone()
            }),
            Opened::Refused(Refused::Decrypt)
        );
        assert_eq!(
            open(&root, &sealed.env, &f, &"0".repeat(128), &signer),
            Opened::Refused(Refused::Frank)
        );
        let stranger = SignatureKeys::from_seed(&[6; 32]);
        let forged = Signer {
            public: stranger.public(),
            ..signer
        };
        assert_eq!(
            open(&root, &sealed.env, &f, &sealed.frank, &forged),
            Opened::Refused(Refused::Signature)
        );
        assert!(
            seal(
                &root,
                &fields(300),
                &inner(0, "al"),
                |m| keys.sign_bytes(m),
                Pad::Standard,
                [3; 12]
            )
            .is_none()
        );
        assert!(!fits(70_000, Pad::Standard));
    }

    #[test]
    fn inner_payloads_read_only_their_shape() {
        assert!(parse_inner(&inner(300, "al")).is_some());
        for bad in [
            &br#"{"v":2,"k":"t","id":"i","ts":1,"from":{"u":"a","d":"b"},"exp":0,"fk":"x"}"#[..],
            br#"{"v":1,"k":"t","id":"i","ts":-1,"from":{"u":"a","d":"b"},"exp":0,"fk":"x"}"#,
            br#"{"v":1,"k":"t","id":"i","ts":1.5,"from":{"u":"a","d":"b"},"exp":0,"fk":"x"}"#,
            br#"{"v":1,"k":"t","id":"i","ts":1,"from":"a","exp":0,"fk":"x"}"#,
            br#"{"v":1,"k":"t","id":"i","ts":1,"from":{"u":"a","d":"b"},"exp":4294967296,"fk":"x"}"#,
            b"\xff",
        ] {
            assert_eq!(parse_inner(bad), None);
        }
    }

    #[test]
    fn backup_items_open_under_their_own_key() {
        let key = item_key(&[7; 32], "al", "epochs", "g:0", 3).expect("key");
        assert_ne!(Some(key), item_key(&[7; 32], "al", "trust", "g:0", 3));
        let sealed = seal_item(&key, b"plain", [1; 12]).expect("seals");
        assert_eq!(open_item(&key, &sealed).as_deref(), Some(&b"plain"[..]));
        assert_eq!(open_item(&[0; 32], &sealed), None);
        assert_eq!(open_item(&key, &sealed[..27]), None);
        let info = header_info("al", 2).expect("info");
        assert_eq!(&info[info.len() - 4..], &[0, 0, 0, 2]);
    }
}
