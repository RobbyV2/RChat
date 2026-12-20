//! The byte formats of identities, group bindings and the records an account or device signs.

use crate::Error;
use rchat_crypto::Suite;
use rchat_crypto::sig::{Signature, VerifyingKey};
use sha2::{Digest, Sha256};
use tls_codec::{Deserialize as _, Serialize as _, VLBytes};

/// Appends `x` behind its length as two big-endian bytes.
pub fn lp(out: &mut Vec<u8>, x: &[u8]) -> Result<(), Error> {
    let len = u16::try_from(x.len()).map_err(|_| Error::TooLong)?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(x);
    Ok(())
}

/// Lowercase hex of `bytes`.
pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(DIGITS[usize::from(b >> 4)] as char);
        out.push(DIGITS[usize::from(b & 15)] as char);
    }
    out
}

/// The bytes lowercase hex stands for; `None` for anything else.
pub fn unhex(s: &str) -> Option<Vec<u8>> {
    let s = s.as_bytes();
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    s.chunks(2)
        .map(|pair| Some(digit(pair[0])? << 4 | digit(pair[1])?))
        .collect()
}

/// Base64url without padding.
pub fn b64u(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The bytes of canonical base64url without padding; `None` for anything else.
pub fn unb64u(text: &str) -> Option<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(text)
        .ok()
}

/// Who holds a leaf: an account's device, a guest, or the compliance member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Device,
    Guest,
    Compliance,
}

impl Kind {
    /// The letter in credential identity bytes.
    pub fn letter(self) -> u8 {
        match self {
            Kind::Device => b'd',
            Kind::Guest => b'g',
            Kind::Compliance => b'c',
        }
    }

    /// The byte in certificate bytes.
    pub fn byte(self) -> u8 {
        match self {
            Kind::Device => 1,
            Kind::Guest => 2,
            Kind::Compliance => 3,
        }
    }
}

/// The identity a credential names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub kind: Kind,
    pub username: String,
    pub device_id: String,
}

const IDENTITY_TAG: &[u8] = b"rchat1";
/// The username of guests and of the compliance member.
pub const NO_USERNAME: &str = "-";

pub(crate) fn device_id_ok(id: &[u8]) -> bool {
    id.len() == 32 && id.iter().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
}

fn username_ok(kind: Kind, name: &[u8]) -> bool {
    let shaped = !name.is_empty()
        && name
            .iter()
            .all(|c| c.is_ascii_graphic() && !c.is_ascii_uppercase() && *c != b'|');
    match kind {
        Kind::Device => shaped && name != NO_USERNAME.as_bytes(),
        Kind::Guest | Kind::Compliance => name == NO_USERNAME.as_bytes(),
    }
}

impl Identity {
    /// Reads `rchat1|<kind>|<username>|<device id>`.
    pub fn parse(b: &[u8]) -> Result<Identity, Error> {
        let mut parts = b.split(|c| *c == b'|');
        let (Some(tag), Some(kind), Some(username), Some(device_id), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return Err(Error::Identity);
        };
        let kind = match kind {
            b"d" => Kind::Device,
            b"g" => Kind::Guest,
            b"c" => Kind::Compliance,
            _ => return Err(Error::Identity),
        };
        if tag != IDENTITY_TAG || !username_ok(kind, username) || !device_id_ok(device_id) {
            return Err(Error::Identity);
        }
        let text = |x: &[u8]| String::from_utf8(x.to_vec()).map_err(|_| Error::Identity);
        Ok(Identity {
            kind,
            username: text(username)?,
            device_id: text(device_id)?,
        })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = IDENTITY_TAG.to_vec();
        out.push(b'|');
        out.push(self.kind.letter());
        out.push(b'|');
        out.extend_from_slice(self.username.as_bytes());
        out.push(b'|');
        out.extend_from_slice(self.device_id.as_bytes());
        out
    }
}

/// Who a group is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Audience {
    Dm = 1,
    Everyone = 2,
    Viewset = 3,
}

/// What a group is bound to, carried in its context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RChatGroup {
    /// The instance host: ASCII, lowercase, punycode for international names.
    pub instance: String,
    pub audience: Audience,
    pub space_id: [u8; 16],
    pub generation: u32,
    pub compliance: bool,
    pub public: bool,
    /// The instance compliance key its creator saw, with its suite id; empty without
    /// compliance.
    pub compliance_key: Vec<u8>,
}

const GROUP_VERSION: u8 = 1;

fn flag(b: u8) -> Result<bool, Error> {
    match b {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Error::Group),
    }
}

// A byte string behind its variable-size length.
pub(crate) fn opaque(out: &mut Vec<u8>, x: &[u8]) {
    // Writing to a vector does not fail.
    let _ = VLBytes::new(x.to_vec()).tls_serialize(out);
}

impl RChatGroup {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![GROUP_VERSION];
        opaque(&mut out, self.instance.as_bytes());
        out.push(self.audience as u8);
        opaque(&mut out, &self.space_id);
        out.extend_from_slice(&self.generation.to_be_bytes());
        out.push(u8::from(self.compliance));
        out.push(u8::from(self.public));
        opaque(&mut out, &self.compliance_key);
        out
    }

    pub fn decode(b: &[u8]) -> Result<RChatGroup, Error> {
        let mut rest = b;
        let byte = |rest: &mut &[u8]| {
            let (first, tail) = rest.split_first().ok_or(Error::Group)?;
            *rest = tail;
            Ok::<u8, Error>(*first)
        };
        let read = |rest: &mut &[u8]| {
            VLBytes::tls_deserialize(rest)
                .map(|v| v.as_slice().to_vec())
                .map_err(|_| Error::Group)
        };
        if byte(&mut rest)? != GROUP_VERSION {
            return Err(Error::Group);
        }
        let instance = String::from_utf8(read(&mut rest)?).map_err(|_| Error::Group)?;
        let host = !instance.is_empty()
            && instance
                .bytes()
                .all(|c| c.is_ascii_graphic() && !c.is_ascii_uppercase());
        if !host {
            return Err(Error::Group);
        }
        let audience = match byte(&mut rest)? {
            1 => Audience::Dm,
            2 => Audience::Everyone,
            3 => Audience::Viewset,
            _ => return Err(Error::Group),
        };
        let space_id: [u8; 16] = read(&mut rest)?.try_into().map_err(|_| Error::Group)?;
        let (generation, tail) = rest.split_first_chunk::<4>().ok_or(Error::Group)?;
        let generation = u32::from_be_bytes(*generation);
        rest = tail;
        let compliance = flag(byte(&mut rest)?)?;
        let public = flag(byte(&mut rest)?)?;
        let compliance_key = read(&mut rest)?;
        let keyed = if compliance {
            crate::profile::key_shaped(&compliance_key)
        } else {
            compliance_key.is_empty()
        };
        if !rest.is_empty() || !keyed {
            return Err(Error::Group);
        }
        Ok(RChatGroup {
            instance,
            audience,
            space_id,
            generation,
            compliance,
            public,
            compliance_key,
        })
    }
}

fn labelled(label: &str) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, label.as_bytes())?;
    Ok(out)
}

/// The hash naming a set of usernames, given sorted and lowercase.
pub fn viewset_hash(sorted_lowercase: &[&str]) -> Result<String, Error> {
    let mut input = labelled("rchat viewset v1")?;
    for name in sorted_lowercase {
        lp(&mut input, name.as_bytes())?;
    }
    Ok(hex(&Sha256::digest(&input)))
}

/// What an account identity key signs to certify a device's keys, each with its suite id.
pub fn cert_bytes(
    kind: Kind,
    username: &str,
    device_id: &str,
    signature_pub: &[u8],
    history_pub: &[u8],
    issued_at: u64,
    identity_seq: u32,
) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat device cert v2")?;
    out.push(kind.byte());
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, device_id.as_bytes())?;
    lp(&mut out, signature_pub)?;
    lp(&mut out, history_pub)?;
    out.extend_from_slice(&issued_at.to_be_bytes());
    out.extend_from_slice(&identity_seq.to_be_bytes());
    Ok(out)
}

/// What an account identity key signs as the account's record.
pub fn account_bytes(username: &str, approved_only: bool, at: u64) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat account v1")?;
    lp(&mut out, username.as_bytes())?;
    out.push(u8::from(approved_only));
    out.extend_from_slice(&at.to_be_bytes());
    Ok(out)
}

/// What an account identity key signs to revoke a device.
pub fn revoke_bytes(username: &str, device_id: &str, at: u64) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat device revoke v1")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, device_id.as_bytes())?;
    out.extend_from_slice(&at.to_be_bytes());
    Ok(out)
}

/// What the old account identity key signs to hand over to a new one.
pub fn rotate_bytes(
    username: &str,
    old_pub: &[u8],
    new_pub: &[u8],
    new_seq: u32,
) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat identity rotate v2")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, old_pub)?;
    lp(&mut out, new_pub)?;
    out.extend_from_slice(&new_seq.to_be_bytes());
    Ok(out)
}

/// What a device signs to bind a session to itself.
pub fn bind_bytes(username: &str, device_id: &str, nonce: &str) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat device bind v1")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, device_id.as_bytes())?;
    lp(&mut out, nonce.as_bytes())?;
    Ok(out)
}

/// What a device signs to name the device that replaces it.
pub fn replace_bytes(username: &str, old_id: &str, new_id: &str) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat device replace v1")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, old_id.as_bytes())?;
    lp(&mut out, new_id.as_bytes())?;
    Ok(out)
}

/// What an account identity key signs to name the key its backup header is sealed to.
pub fn backup_pubs_bytes(
    username: &str,
    version: u32,
    phrase_pub: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat backup pubs v2")?;
    lp(&mut out, username.as_bytes())?;
    out.extend_from_slice(&version.to_be_bytes());
    lp(&mut out, phrase_pub)?;
    Ok(out)
}

/// What the recovery key signs to vouch for the account identity key.
pub fn aek_bytes(username: &str, identity_pub: &[u8], identity_seq: u32) -> Result<Vec<u8>, Error> {
    let mut out = labelled("rchat e2ee aek v2")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, identity_pub)?;
    out.extend_from_slice(&identity_seq.to_be_bytes());
    Ok(out)
}

/// Whether `sig` verifies over `msg` under a device signature key as the directory keeps it:
/// a key of the profile's suite with its id, or the bare Ed25519 key of a device made before
/// it, whose signatures are bare too. Only a device naming the device that replaces it is
/// checked this way; everything else takes the profile's suite alone.
pub fn verify_stored(public: &[u8], msg: &[u8], sig: &[u8]) -> bool {
    if public.len() != 32 {
        return crate::profile::verify(public, msg, sig);
    }
    let key = VerifyingKey::from_raw(Suite::C1, public);
    let sig = Signature::from_raw(Suite::C1, sig);
    matches!((key, sig), (Ok(key), Ok(sig)) if key.verify(msg, &sig).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "000102030405060708090a0b0c0d0e0f";

    #[test]
    fn lp_refuses_what_two_bytes_cannot_count() {
        let mut out = Vec::new();
        lp(&mut out, b"ab").unwrap();
        assert_eq!(out, [0, 2, b'a', b'b']);
        assert_eq!(lp(&mut out, &vec![0; 65_536]), Err(Error::TooLong));
        assert!(lp(&mut Vec::new(), &vec![0; 65_535]).is_ok());
    }

    #[test]
    fn backup_records_lay_out_their_fields() {
        let mut pubs = vec![0, 20];
        pubs.extend_from_slice(b"rchat backup pubs v2");
        pubs.extend_from_slice(&[0, 2, b'a', b'l', 0, 0, 0, 3, 0, 3]);
        pubs.extend_from_slice(&[7; 3]);
        assert_eq!(backup_pubs_bytes("al", 3, &[7; 3]).unwrap(), pubs);
        let mut aek = vec![0, 17];
        aek.extend_from_slice(b"rchat e2ee aek v2");
        aek.extend_from_slice(&[0, 2, b'a', b'l', 0, 2]);
        aek.extend_from_slice(&[9; 2]);
        aek.extend_from_slice(&[0, 0, 0, 2]);
        assert_eq!(aek_bytes("al", &[9; 2], 2).unwrap(), aek);
    }

    #[test]
    fn stored_device_keys_verify_at_their_own_suite() {
        let seed = [5; 32];
        let msg = replace_bytes("al", ID, ID).unwrap();
        let hybrid = rchat_crypto::sig::SigningKey::from_seed(Suite::H1, &seed);
        let hybrid_pub = hybrid.verifying_key().encode();
        let hybrid_sig = hybrid.sign(&msg).encode();
        assert!(verify_stored(&hybrid_pub, &msg, &hybrid_sig));
        let classical = rchat_crypto::sig::SigningKey::from_seed(Suite::C1, &seed);
        let bare_pub = classical.verifying_key().raw();
        let bare_sig = classical.sign(&msg).raw().to_vec();
        assert!(verify_stored(&bare_pub, &msg, &bare_sig));
        assert!(!verify_stored(&bare_pub, b"other", &bare_sig));
        assert!(!verify_stored(&bare_pub, &msg, &hybrid_sig));
        assert!(!crate::profile::verify(&bare_pub, &msg, &bare_sig));
        let tagged = classical.verifying_key().encode();
        let tagged_sig = classical.sign(&msg).encode();
        assert!(!crate::profile::verify(&tagged, &msg, &tagged_sig));
        assert!(!verify_stored(&tagged, &msg, &tagged_sig));
    }

    #[test]
    fn identity_parse_rejects_bad_credentials() {
        let good = format!("rchat1|d|alice|{ID}");
        let id = Identity::parse(good.as_bytes()).unwrap();
        assert_eq!((id.kind, id.username.as_str()), (Kind::Device, "alice"));
        assert_eq!(id.to_bytes(), good.as_bytes());
        assert!(Identity::parse(format!("rchat1|g|-|{ID}").as_bytes()).is_ok());
        assert!(Identity::parse(format!("rchat1|c|-|{ID}").as_bytes()).is_ok());
        for bad in [
            format!("rchat1|d|Alice|{ID}"),
            format!("rchat1|x|alice|{ID}"),
            format!("rchat1|d|alice|{}", &ID[1..]),
            format!("rchat1|d|{ID}"),
            format!("rchat1|g|alice|{ID}"),
            format!("rchat1|c|alice|{ID}"),
            format!("rchat1|d|-|{ID}"),
            format!("rchat2|d|alice|{ID}"),
            format!("rchat1|d|alice|{ID}|more"),
            format!("rchat1|d|alice|{}", ID.to_uppercase()),
        ] {
            assert_eq!(
                Identity::parse(bad.as_bytes()),
                Err(Error::Identity),
                "{bad}"
            );
        }
    }

    fn group() -> RChatGroup {
        RChatGroup {
            instance: "chat.example".into(),
            audience: Audience::Viewset,
            space_id: [7; 16],
            generation: 3,
            compliance: true,
            public: false,
            compliance_key: crate::profile::SignatureKeys::from_seed(&[9; 32])
                .public()
                .to_vec(),
        }
    }

    #[test]
    fn rchat_group_round_trips() {
        let g = group();
        let bytes = g.encode();
        assert_eq!(RChatGroup::decode(&bytes), Ok(g));
        let mut other = bytes.clone();
        other[0] = 2;
        assert_eq!(RChatGroup::decode(&other), Err(Error::Group));
        let mut long = bytes.clone();
        long.push(0);
        assert_eq!(RChatGroup::decode(&long), Err(Error::Group));
        assert_eq!(
            RChatGroup::decode(&bytes[..bytes.len() - 1]),
            Err(Error::Group)
        );
        // A length written in more bytes than it needs.
        let mut wide = vec![1, 0x40, 12];
        wide.extend_from_slice(&bytes[2..]);
        assert_eq!(RChatGroup::decode(&wide), Err(Error::Group));
        let keyless = RChatGroup {
            compliance_key: Vec::new(),
            ..group()
        };
        assert_eq!(RChatGroup::decode(&keyless.encode()), Err(Error::Group));
    }

    #[test]
    fn base64url_reads_only_its_canonical_form() {
        assert_eq!(b64u(&[0xfb, 0xff]), "-_8");
        assert_eq!(unb64u("-_8"), Some(vec![0xfb, 0xff]));
        for bad in ["-_9", "-_8=", "a", "+/8", "ab cd"] {
            assert_eq!(unb64u(bad), None, "{bad}");
        }
        assert_eq!(unb64u(""), Some(Vec::new()));
    }

    #[test]
    fn hex_round_trips_and_refuses_other_text() {
        assert_eq!(hex(&[0, 171, 255]), "00abff");
        assert_eq!(unhex("00abff"), Some(vec![0, 171, 255]));
        assert_eq!(unhex("00AB"), None);
        assert_eq!(unhex("0"), None);
    }
}
