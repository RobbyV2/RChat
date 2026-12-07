//! Pairing two devices of one person over a relay that sees only public values.
//!
//! The new device offers an X-Wing key and a commitment to a nonce. The old device answers with
//! a ciphertext and a nonce of its own, and the new device then reveals its nonce. Both hash the
//! exchange into a transcript and show digits from it: 6 when the old device scanned the new
//! one's code, which also pins the key, 8 when the code was typed. A relay in the middle changes
//! the transcript, so the digits differ. Once each person confirms the digits, each side proves it
//! holds the secret, and the pair is made.
//!
//! A pair outlives one connection: every connection (a link) mixes fresh nonces from both sides
//! into its keys, so counters can restart without a nonce ever repeating under one key.

use crate::aead::{self, Aead};
use crate::hash::{self, Hash};
use crate::kem::{DecapsulationKey, EncapsulationKey, SharedSecret};
use crate::sig::SigningKey;
use crate::{Error, Suite, kdf, random};
use subtle::ConstantTimeEq as _;
use zeroize::Zeroize;

pub const SUITE: Suite = Suite::H1;
pub const VERSION: u8 = 1;
pub const NONCE_LEN: usize = 32;
pub const COMMIT_LEN: usize = 64;
pub const TRANSCRIPT_LEN: usize = 64;
pub const FINGERPRINT_LEN: usize = 16;
pub const TAG_LEN: usize = 32;
pub const MAC_LEN: usize = 64;
const ROOT_LEN: usize = 32;
const EXPORT_LEN: usize = 2 + TRANSCRIPT_LEN + ROOT_LEN;

/// The first byte of every frame the pairing sends.
pub mod kind {
    pub const HELLO: u8 = 1;
    pub const REPLY: u8 = 2;
    pub const REVEAL: u8 = 3;
    pub const CONFIRM: u8 = 4;
    pub const LINK: u8 = 5;
    pub const SEALED: u8 = 6;
}

/// Which device a side is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The device that shows the code and receives.
    New,
    /// The device that has the data and joins.
    Old,
}

impl Role {
    pub const fn id(self) -> u8 {
        match self {
            Role::New => 1,
            Role::Old => 2,
        }
    }

    pub const fn from_id(id: u8) -> Option<Role> {
        match id {
            1 => Some(Role::New),
            2 => Some(Role::Old),
            _ => None,
        }
    }

    const fn other(self) -> Role {
        match self {
            Role::New => Role::Old,
            Role::Old => Role::New,
        }
    }
}

/// How the old device found the new one, which decides how many digits both show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    /// The old device scanned the code, which pins the new device's key.
    Scanned,
    /// The code was typed.
    Typed,
}

impl Check {
    pub const fn id(self) -> u8 {
        match self {
            Check::Scanned => 1,
            Check::Typed => 2,
        }
    }

    pub const fn from_id(id: u8) -> Option<Check> {
        match id {
            1 => Some(Check::Scanned),
            2 => Some(Check::Typed),
            _ => None,
        }
    }

    pub const fn digits(self) -> u32 {
        match self {
            Check::Scanned => 6,
            Check::Typed => 8,
        }
    }
}

fn lp(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(bytes);
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        match self.0.len() >= n {
            true => {
                let (head, rest) = self.0.split_at(n);
                self.0 = rest;
                Ok(head)
            }
            false => Err(Error::Malformed),
        }
    }

    fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        self.take(N)?.try_into().map_err(|_| Error::Malformed)
    }

    fn prefixed(&mut self) -> Result<&'a [u8], Error> {
        let len = u32::from_be_bytes(self.fixed::<4>()?) as usize;
        self.take(len)
    }
}

/// A known frame's body, after its kind byte; bytes after the known fields are ignored.
fn body(frame: &[u8], want: u8) -> Result<Reader<'_>, Error> {
    match frame.split_first() {
        Some((k, rest)) if *k == want => Ok(Reader(rest)),
        _ => Err(Error::Malformed),
    }
}

/// The commitment the new device sends before it sees the old device's nonce.
pub fn commitment(nonce: &[u8; NONCE_LEN]) -> [u8; COMMIT_LEN] {
    let mut c = [0u8; COMMIT_LEN];
    c.copy_from_slice(&hash::digest(Hash::Sha512, &[b"rchat move commit1", nonce]));
    c
}

/// What the new device's code pins: its key and its commitment.
pub fn fingerprint(key: &[u8], commit: &[u8; COMMIT_LEN]) -> [u8; FINGERPRINT_LEN] {
    let full = hash::digest(Hash::Sha512, &[b"rchat move fp1", key, commit]);
    let mut fp = [0u8; FINGERPRINT_LEN];
    fp.copy_from_slice(&full[..FINGERPRINT_LEN]);
    fp
}

/// Everything both sides saw, in one hash.
pub struct Exchange<'a> {
    pub origin: &'a str,
    pub slot: &'a str,
    pub check: Check,
    pub key: &'a [u8],
    pub commit: &'a [u8; COMMIT_LEN],
    pub ciphertext: &'a [u8],
    pub old_nonce: &'a [u8; NONCE_LEN],
    pub new_nonce: &'a [u8; NONCE_LEN],
}

impl Exchange<'_> {
    pub fn transcript(&self) -> [u8; TRANSCRIPT_LEN] {
        let Exchange {
            origin,
            slot,
            check,
            key,
            commit,
            ciphertext,
            old_nonce,
            new_nonce,
        } = self;
        let mut out = b"rchat move t1".to_vec();
        lp(&mut out, origin.as_bytes());
        lp(&mut out, slot.as_bytes());
        out.push(check.id());
        lp(&mut out, key);
        out.extend_from_slice(*commit);
        lp(&mut out, ciphertext);
        out.extend_from_slice(*old_nonce);
        out.extend_from_slice(*new_nonce);
        let mut t = [0u8; TRANSCRIPT_LEN];
        t.copy_from_slice(&hash::digest(Hash::Sha512, &[&out]));
        t
    }
}

fn derive(ikm: &[u8], salt: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    kdf::hkdf(Hash::Sha512, ikm, salt, info, len)
        .unwrap_or_else(|_| unreachable!("lengths are within the HKDF limit"))
}

fn derive32(ikm: &[u8], salt: &[u8], info: &[u8]) -> [u8; 32] {
    let mut v = derive(ikm, salt, info, 32);
    let mut out = [0u8; 32];
    out.copy_from_slice(&v);
    v.zeroize();
    out
}

/// The digits both people compare: uniform over `10^n`, by rejection over 32-bit draws.
pub fn digits(secret: &[u8], transcript: &[u8; TRANSCRIPT_LEN], check: Check) -> String {
    let n = check.digits();
    let modulus = 10u64.pow(n);
    let limit = (1u64 << 32) / modulus * modulus;
    let mut stream = derive(secret, transcript, b"rchat move sas1", 256);
    let found = stream
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u64::from(u32::from_be_bytes(*c)))
        .find(|v| *v < limit)
        .map(|v| v % modulus);
    stream.zeroize();
    // 64 draws all rejected has odds below 2^-300.
    let value = found.unwrap_or_else(|| unreachable!("a draw is accepted"));
    format!("{value:0width$}", width = n as usize)
}

/// The new device: its key for this pairing and the nonce it has committed to.
pub struct Offer {
    key: DecapsulationKey,
    nonce: [u8; NONCE_LEN],
    commit: [u8; COMMIT_LEN],
}

impl Drop for Offer {
    fn drop(&mut self) {
        self.nonce.zeroize();
    }
}

impl Offer {
    pub fn new() -> Result<Offer, Error> {
        let mut seed = random::array::<32>()?;
        let mut nonce = random::array::<NONCE_LEN>()?;
        let offer = Offer::from_parts(&seed, &nonce);
        seed.zeroize();
        nonce.zeroize();
        Ok(offer)
    }

    /// An offer from given randomness. Only for known-answer tests.
    #[doc(hidden)]
    pub fn from_parts(seed: &[u8; 32], nonce: &[u8; NONCE_LEN]) -> Offer {
        Offer {
            key: DecapsulationKey::from_seed(SUITE, seed),
            nonce: *nonce,
            commit: commitment(nonce),
        }
    }

    /// The first frame: the key and the commitment.
    pub fn hello(&self) -> Vec<u8> {
        let mut out = vec![kind::HELLO, VERSION];
        lp(&mut out, &self.key.encapsulation_key().encode());
        out.extend_from_slice(&self.commit);
        out
    }

    /// What the code pins, for the old device to check against the first frame.
    pub fn fingerprint(&self) -> [u8; FINGERPRINT_LEN] {
        fingerprint(&self.key.encapsulation_key().encode(), &self.commit)
    }

    /// Takes the old device's reply: the digits to show, and the nonce to reveal.
    pub fn answer(self, origin: &str, slot: &str, reply: &[u8]) -> Result<Checked, Error> {
        let mut r = body(reply, kind::REPLY)?;
        let check = Check::from_id(r.byte()?).ok_or(Error::Malformed)?;
        let ciphertext = r.prefixed()?;
        let old_nonce = r.fixed::<NONCE_LEN>()?;
        let secret = self.key.decapsulate_encoded(ciphertext)?;
        let key = self.key.encapsulation_key().encode();
        let transcript = Exchange {
            origin,
            slot,
            check,
            key: &key,
            commit: &self.commit,
            ciphertext,
            old_nonce: &old_nonce,
            new_nonce: &self.nonce,
        }
        .transcript();
        Ok(Checked::new(
            Role::New,
            secret,
            transcript,
            check,
            Some(self.nonce),
        ))
    }
}

/// The old device after the first frame: what it sent, and what it waits to check.
pub struct Join {
    key: Vec<u8>,
    commit: [u8; COMMIT_LEN],
    check: Check,
    ciphertext: Vec<u8>,
    secret: SharedSecret,
    nonce: [u8; NONCE_LEN],
}

impl Join {
    /// Answers the new device's first frame. `scanned` is the fingerprint from its code, when
    /// the code was scanned: a first frame that does not match it is refused.
    pub fn new(hello: &[u8], scanned: Option<&[u8]>) -> Result<Join, Error> {
        let mut randomness = random::array::<64>()?;
        let mut nonce = random::array::<NONCE_LEN>()?;
        let join = Join::with_parts(hello, scanned, &randomness, &nonce);
        randomness.zeroize();
        nonce.zeroize();
        join
    }

    /// A join from given randomness. Only for known-answer tests.
    #[doc(hidden)]
    pub fn with_parts(
        hello: &[u8],
        scanned: Option<&[u8]>,
        randomness: &[u8; 64],
        nonce: &[u8; NONCE_LEN],
    ) -> Result<Join, Error> {
        let mut r = body(hello, kind::HELLO)?;
        if r.byte()? != VERSION {
            return Err(Error::Unsupported);
        }
        let key = r.prefixed()?.to_vec();
        let commit = r.fixed::<COMMIT_LEN>()?;
        let check = match scanned {
            Some(fp) => match bool::from(fingerprint(&key, &commit).ct_eq(fp)) {
                true => Check::Scanned,
                false => return Err(Error::Invalid),
            },
            None => Check::Typed,
        };
        let public = EncapsulationKey::decode(&key)?;
        if public.suite() != SUITE {
            return Err(Error::Unsupported);
        }
        let sent = public.encapsulate_with(randomness)?;
        Ok(Join {
            ciphertext: sent.encode(),
            secret: sent.secret,
            key,
            commit,
            check,
            nonce: *nonce,
        })
    }

    /// The reply: how the code was found, the ciphertext and this side's nonce.
    pub fn reply(&self) -> Vec<u8> {
        let mut out = vec![kind::REPLY, self.check.id()];
        lp(&mut out, &self.ciphertext);
        out.extend_from_slice(&self.nonce);
        out
    }

    /// Takes the revealed nonce, refused unless it is the one committed to.
    pub fn reveal(self, origin: &str, slot: &str, reveal: &[u8]) -> Result<Checked, Error> {
        let new_nonce = body(reveal, kind::REVEAL)?.fixed::<NONCE_LEN>()?;
        if !bool::from(commitment(&new_nonce).ct_eq(&self.commit)) {
            return Err(Error::Invalid);
        }
        let transcript = Exchange {
            origin,
            slot,
            check: self.check,
            key: &self.key,
            commit: &self.commit,
            ciphertext: &self.ciphertext,
            old_nonce: &self.nonce,
            new_nonce: &new_nonce,
        }
        .transcript();
        Ok(Checked::new(
            Role::Old,
            self.secret.clone(),
            transcript,
            self.check,
            None,
        ))
    }
}

impl Drop for Join {
    fn drop(&mut self) {
        self.nonce.zeroize();
    }
}

/// Both sides after the exchange: the digits to compare, before anyone has confirmed them.
pub struct Checked {
    role: Role,
    secret: SharedSecret,
    transcript: [u8; TRANSCRIPT_LEN],
    digits: String,
    reveal: Option<[u8; NONCE_LEN]>,
}

impl Checked {
    fn new(
        role: Role,
        secret: SharedSecret,
        transcript: [u8; TRANSCRIPT_LEN],
        check: Check,
        reveal: Option<[u8; NONCE_LEN]>,
    ) -> Checked {
        Checked {
            digits: digits(secret.as_bytes(), &transcript, check),
            role,
            secret,
            transcript,
            reveal,
        }
    }

    pub fn role(&self) -> Role {
        self.role
    }

    pub fn digits(&self) -> &str {
        &self.digits
    }

    pub fn transcript(&self) -> &[u8; TRANSCRIPT_LEN] {
        &self.transcript
    }

    /// The new device's nonce, for it to send once it has the reply. Empty on the old device.
    pub fn reveal(&self) -> Vec<u8> {
        match &self.reveal {
            Some(nonce) => [&[kind::REVEAL][..], nonce].concat(),
            None => Vec::new(),
        }
    }

    fn mac(&self, role: Role) -> Vec<u8> {
        let mut keys = derive(
            self.secret.as_bytes(),
            &self.transcript,
            b"rchat move confirm1",
            2 * MAC_LEN,
        );
        let key = match role {
            Role::New => &keys[..MAC_LEN],
            Role::Old => &keys[MAC_LEN..],
        };
        let mac = hash::hmac(Hash::Sha512, key, &[b"confirm", &self.transcript]);
        keys.zeroize();
        mac
    }

    /// Sent once this side's person says the digits match: proof of the secret, bound to the
    /// transcript and to this side's role.
    pub fn confirm(&self) -> Vec<u8> {
        [&[kind::CONFIRM][..], &self.mac(self.role)].concat()
    }

    /// The pair, once the other side's confirmation checks.
    pub fn paired(self, theirs: &[u8]) -> Result<Paired, Error> {
        let mac = body(theirs, kind::CONFIRM)?.fixed::<MAC_LEN>()?;
        match bool::from(self.mac(self.role.other()).ct_eq(&mac)) {
            true => Ok(Paired {
                role: self.role,
                transcript: self.transcript,
                root: derive32(
                    self.secret.as_bytes(),
                    &self.transcript,
                    b"rchat move root1",
                ),
            }),
            false => Err(Error::Invalid),
        }
    }
}

/// Two devices that confirmed the same digits.
pub struct Paired {
    role: Role,
    transcript: [u8; TRANSCRIPT_LEN],
    root: [u8; ROOT_LEN],
}

impl Drop for Paired {
    fn drop(&mut self) {
        self.root.zeroize();
    }
}

fn for_account(label: &[u8], origin: &str, username: &str) -> Vec<u8> {
    let mut info = label.to_vec();
    lp(&mut info, origin.as_bytes());
    lp(&mut info, username.as_bytes());
    info
}

/// What the new device signs to redeem a sign-in grant, and what the site checks.
pub fn redeem_message(origin: &str, grant: &str, tag: &[u8]) -> Vec<u8> {
    let mut out = b"rchat move redeem1".to_vec();
    lp(&mut out, origin.as_bytes());
    lp(&mut out, grant.as_bytes());
    lp(&mut out, tag);
    out
}

impl Paired {
    pub fn role(&self) -> Role {
        self.role
    }

    pub fn transcript(&self) -> &[u8; TRANSCRIPT_LEN] {
        &self.transcript
    }

    /// The pair, to keep across a reload. Holds the root secret.
    pub fn export(&self) -> Vec<u8> {
        [&[VERSION, self.role.id()][..], &self.transcript, &self.root].concat()
    }

    pub fn restore(bytes: &[u8]) -> Result<Paired, Error> {
        if bytes.len() != EXPORT_LEN {
            return Err(Error::Malformed);
        }
        let mut r = Reader(bytes);
        if r.byte()? != VERSION {
            return Err(Error::Unsupported);
        }
        let role = Role::from_id(r.byte()?).ok_or(Error::Malformed)?;
        Ok(Paired {
            role,
            transcript: r.fixed()?,
            root: r.fixed()?,
        })
    }

    /// The tag a grant for one account is bound to. Only the two devices can compute it, and
    /// it differs for every account and every pairing.
    pub fn tag(&self, origin: &str, username: &str) -> [u8; TAG_LEN] {
        derive32(
            &self.root,
            &self.transcript,
            &for_account(b"rchat move pairing1", origin, username),
        )
    }

    /// The key that redeems the grant for one account, the same on both devices.
    pub fn redeem_key(&self, origin: &str, username: &str) -> SigningKey {
        let mut seed = derive32(
            &self.root,
            &self.transcript,
            &for_account(b"rchat move redeem1", origin, username),
        );
        let key = SigningKey::from_seed(SUITE, &seed);
        seed.zeroize();
        key
    }

    /// A 32-byte key for one purpose of this pair.
    pub fn secret_for(&self, label: &str) -> [u8; 32] {
        let mut info = b"rchat move key1".to_vec();
        lp(&mut info, label.as_bytes());
        derive32(&self.root, &self.transcript, &info)
    }

    /// Starts a link: one connection's keys, from a fresh nonce of each side.
    pub fn link(&self) -> Result<Linking, Error> {
        Ok(self.link_with(&random::array::<NONCE_LEN>()?))
    }

    /// A link from a given nonce. Only for known-answer tests.
    #[doc(hidden)]
    pub fn link_with(&self, nonce: &[u8; NONCE_LEN]) -> Linking {
        Linking {
            role: self.role,
            transcript: self.transcript,
            root: self.root,
            nonce: *nonce,
        }
    }
}

/// One side's half of a link, waiting for the other's.
pub struct Linking {
    role: Role,
    transcript: [u8; TRANSCRIPT_LEN],
    root: [u8; ROOT_LEN],
    nonce: [u8; NONCE_LEN],
}

impl Drop for Linking {
    fn drop(&mut self) {
        self.root.zeroize();
    }
}

impl Linking {
    pub fn frame(&self) -> Vec<u8> {
        [&[kind::LINK][..], &self.nonce].concat()
    }

    pub fn finish(self, theirs: &[u8]) -> Result<Link, Error> {
        let their_nonce = body(theirs, kind::LINK)?.fixed::<NONCE_LEN>()?;
        let (new_nonce, old_nonce) = match self.role {
            Role::New => (self.nonce, their_nonce),
            Role::Old => (their_nonce, self.nonce),
        };
        let mut info = b"rchat move link1".to_vec();
        info.extend_from_slice(&new_nonce);
        info.extend_from_slice(&old_nonce);
        let mut keys = derive(&self.root, &self.transcript, &info, 64);
        let mut to_old = [0u8; 32];
        let mut to_new = [0u8; 32];
        to_old.copy_from_slice(&keys[..32]);
        to_new.copy_from_slice(&keys[32..]);
        keys.zeroize();
        let (send, receive) = match self.role {
            Role::New => (to_old, to_new),
            Role::Old => (to_new, to_old),
        };
        to_old.zeroize();
        to_new.zeroize();
        Ok(Link {
            role: self.role,
            send,
            receive,
            sent: 0,
            received: 0,
            sent_last: false,
            got_last: false,
        })
    }
}

/// One connection's sealed frames, in order, each direction under its own key and counter.
pub struct Link {
    role: Role,
    send: [u8; 32],
    receive: [u8; 32],
    sent: u64,
    received: u64,
    sent_last: bool,
    got_last: bool,
}

impl Drop for Link {
    fn drop(&mut self) {
        self.send.zeroize();
        self.receive.zeroize();
    }
}

fn nonce_of(counter: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[4..].copy_from_slice(&counter.to_be_bytes());
    nonce
}

fn frame_aad(from: Role, counter: u64, last: bool) -> Vec<u8> {
    let mut aad = b"rchat move frame1".to_vec();
    aad.push(from.id());
    aad.extend_from_slice(&counter.to_be_bytes());
    aad.push(u8::from(last));
    aad
}

impl Link {
    /// Seals the next frame. `last` ends this direction: nothing can be sealed after it.
    pub fn seal(&mut self, plain: &[u8], last: bool) -> Result<Vec<u8>, Error> {
        if self.sent_last || self.sent == u64::MAX {
            return Err(Error::Unsupported);
        }
        let sealed = aead::seal(
            Aead::Aes256Gcm,
            &self.send,
            &nonce_of(self.sent),
            &frame_aad(self.role, self.sent, last),
            plain,
        )?;
        self.sent += 1;
        self.sent_last = last;
        Ok([&[kind::SEALED, u8::from(last)][..], &sealed].concat())
    }

    /// Opens the next frame from the other side. A frame out of order, from this side, or after
    /// the other side's last does not open.
    pub fn open(&mut self, frame: &[u8]) -> Result<Vec<u8>, Error> {
        if self.got_last {
            return Err(Error::Invalid);
        }
        let mut r = body(frame, kind::SEALED)?;
        let last = match r.byte()? {
            0 => false,
            1 => true,
            _ => return Err(Error::Malformed),
        };
        let plain = aead::open(
            Aead::Aes256Gcm,
            &self.receive,
            &nonce_of(self.received),
            &frame_aad(self.role.other(), self.received, last),
            r.0,
        )?;
        self.received += 1;
        self.got_last = last;
        Ok(plain)
    }

    /// Whether the other side sent its last frame.
    pub fn ended(&self) -> bool {
        self.got_last
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sig::Signature;

    const ORIGIN: &str = "https://chat.example.com";
    const SLOT: &str = "AAAAAAAAAAAAAAAAAAAAAA";

    fn pair(scanned: bool) -> (Checked, Checked) {
        let offer = Offer::new().expect("an offer");
        let hello = offer.hello();
        let fp = offer.fingerprint();
        let join = Join::new(&hello, scanned.then_some(&fp[..])).expect("joins");
        let new = offer.answer(ORIGIN, SLOT, &join.reply()).expect("answers");
        let old = join
            .reveal(ORIGIN, SLOT, &new.reveal())
            .expect("reveal checks");
        (new, old)
    }

    fn paired() -> (Paired, Paired) {
        let (new, old) = pair(true);
        let (to_old, to_new) = (new.confirm(), old.confirm());
        (
            new.paired(&to_new).expect("pairs"),
            old.paired(&to_old).expect("pairs"),
        )
    }

    fn linked(new: &Paired, old: &Paired) -> (Link, Link) {
        let (a, b) = (new.link().expect("link"), old.link().expect("link"));
        let (fa, fb) = (a.frame(), b.frame());
        (a.finish(&fb).expect("links"), b.finish(&fa).expect("links"))
    }

    #[test]
    fn both_sides_show_the_same_digits_six_when_scanned_eight_when_typed() {
        let (new, old) = pair(true);
        assert_eq!(new.digits(), old.digits());
        assert_eq!(new.digits().len(), 6);
        assert_eq!(new.transcript(), old.transcript());
        assert!(old.reveal().is_empty());
        let (new, old) = pair(false);
        assert_eq!(new.digits(), old.digits());
        assert_eq!(new.digits().len(), 8);
    }

    #[test]
    fn a_first_frame_that_is_not_the_scanned_code_is_refused() {
        let offer = Offer::new().expect("an offer");
        let other = Offer::new().expect("an offer");
        assert_eq!(
            Join::new(&offer.hello(), Some(&other.fingerprint())).err(),
            Some(Error::Invalid)
        );
    }

    #[test]
    fn a_revealed_nonce_that_was_not_committed_is_refused() {
        let offer = Offer::new().expect("an offer");
        let join = Join::new(&offer.hello(), None).expect("joins");
        let mut reveal = offer
            .answer(ORIGIN, SLOT, &join.reply())
            .expect("answers")
            .reveal();
        reveal[5] ^= 1;
        assert_eq!(
            join.reveal(ORIGIN, SLOT, &reveal).err(),
            Some(Error::Invalid)
        );
    }

    #[test]
    fn every_part_of_the_exchange_changes_the_transcript_and_the_digits() {
        let key = [1u8; 1217];
        let commit = [2u8; COMMIT_LEN];
        let ct = [3u8; 1121];
        let (n_o, n_n) = ([4u8; NONCE_LEN], [5u8; NONCE_LEN]);
        let base = Exchange {
            origin: ORIGIN,
            slot: SLOT,
            check: Check::Typed,
            key: &key,
            commit: &commit,
            ciphertext: &ct,
            old_nonce: &n_o,
            new_nonce: &n_n,
        };
        let t = base.transcript();
        let mut key2 = key;
        key2[9] ^= 1;
        let mut commit2 = commit;
        commit2[0] ^= 1;
        let mut ct2 = ct;
        ct2[100] ^= 1;
        let mut n_o2 = n_o;
        n_o2[31] ^= 1;
        let mut n_n2 = n_n;
        n_n2[0] ^= 1;
        let changed = [
            Exchange {
                origin: "https://chat.example.org",
                ..base
            },
            Exchange {
                slot: "AAAAAAAAAAAAAAAAAAAAAB",
                ..base
            },
            Exchange {
                check: Check::Scanned,
                ..base
            },
            Exchange { key: &key2, ..base },
            Exchange {
                commit: &commit2,
                ..base
            },
            Exchange {
                ciphertext: &ct2,
                ..base
            },
            Exchange {
                old_nonce: &n_o2,
                ..base
            },
            Exchange {
                new_nonce: &n_n2,
                ..base
            },
        ];
        let secret = [9u8; 32];
        for other in changed {
            let t2 = other.transcript();
            assert_ne!(t, t2);
            assert_ne!(
                digits(&secret, &t, Check::Typed),
                digits(&secret, &t2, Check::Typed)
            );
        }
    }

    #[test]
    fn a_relay_that_swaps_the_key_makes_the_digits_differ() {
        let offer = Offer::new().expect("an offer");
        let relay = Offer::new().expect("the relay's offer");
        let join = Join::new(&relay.hello(), None).expect("joins the relay");
        let relay_checked = relay.answer(ORIGIN, SLOT, &join.reply()).expect("answers");
        let old = join
            .reveal(ORIGIN, SLOT, &relay_checked.reveal())
            .expect("reveal");
        let relay_join = Join::new(&offer.hello(), None).expect("relay joins");
        let new = offer
            .answer(ORIGIN, SLOT, &relay_join.reply())
            .expect("answers");
        assert_ne!(new.transcript(), old.transcript());
        assert!(old.paired(&new.confirm()).is_err());
    }

    #[test]
    fn a_confirmation_pairs_only_from_the_other_side() {
        let (new, old) = pair(false);
        let mine = new.confirm();
        assert_eq!(new.paired(&mine).err(), Some(Error::Invalid));
        let (new, old2) = pair(false);
        assert_eq!(
            old.paired(&new.confirm()).err(),
            Some(Error::Invalid),
            "a confirmation from another pairing"
        );
        assert!(old2.paired(&new.confirm()).is_ok());
    }

    #[test]
    fn frames_open_in_order_once_each_and_only_in_their_direction() {
        let (new, old) = paired();
        let (mut a, mut b) = linked(&new, &old);
        let one = a.seal(b"one", false).expect("seals");
        let two = a.seal(b"two", false).expect("seals");
        assert!(b.open(&two).is_err(), "out of order");
        let (mut a, mut b) = linked(&new, &old);
        let one_again = a.seal(b"one", false).expect("seals");
        assert_ne!(one, one_again, "a new link has new keys");
        assert_eq!(b.open(&one_again).expect("opens"), b"one");
        assert!(b.open(&one_again).is_err(), "replayed");
        let back = b.seal(b"back", false).expect("seals");
        assert!(b.open(&back).is_err(), "own direction");
        assert_eq!(a.open(&back).expect("opens"), b"back");
        let mut flipped = a.seal(b"end", true).expect("seals");
        flipped[1] = 0;
        assert!(b.open(&flipped).is_err(), "last flag changed");
    }

    #[test]
    fn nothing_seals_after_the_last_frame_and_nothing_opens_after_it() {
        let (new, old) = paired();
        let (mut a, mut b) = linked(&new, &old);
        let last = a.seal(b"bye", true).expect("seals");
        assert_eq!(a.seal(b"more", false).err(), Some(Error::Unsupported));
        assert_eq!(b.open(&last).expect("opens"), b"bye");
        assert!(b.ended());
        assert!(b.open(&last).is_err());
    }

    #[test]
    fn a_restored_pair_links_with_the_other_side() {
        let (new, old) = paired();
        let new = Paired::restore(&new.export()).expect("restores");
        assert_eq!(new.role(), Role::New);
        let (mut a, mut b) = linked(&new, &old);
        assert_eq!(
            b.open(&a.seal(b"x", false).expect("seals")).expect("opens"),
            b"x"
        );
        let mut bad = new.export();
        bad[1] = 9;
        assert!(Paired::restore(&bad).is_err());
        assert!(Paired::restore(&bad[1..]).is_err());
    }

    #[test]
    fn the_grant_binding_agrees_on_both_sides_and_differs_per_account() {
        let (new, old) = paired();
        assert_eq!(new.tag(ORIGIN, "ana"), old.tag(ORIGIN, "ana"));
        assert_ne!(new.tag(ORIGIN, "ana"), new.tag(ORIGIN, "bo"));
        assert_ne!(new.tag(ORIGIN, "ana"), new.tag("https://b.example", "ana"));
        let (other, _) = paired();
        assert_ne!(new.tag(ORIGIN, "ana"), other.tag(ORIGIN, "ana"));
        let key = old.redeem_key(ORIGIN, "ana");
        let msg = redeem_message(ORIGIN, "g1", &old.tag(ORIGIN, "ana"));
        let sig = new.redeem_key(ORIGIN, "ana").sign(&msg);
        assert!(key.verifying_key().verify(&msg, &sig).is_ok());
        let wrong = redeem_message(ORIGIN, "g2", &old.tag(ORIGIN, "ana"));
        assert!(key.verifying_key().verify(&wrong, &sig).is_err());
        assert!(
            Signature::decode(&sig.encode()).is_ok(),
            "signatures travel with their suite"
        );
        assert_eq!(new.secret_for("files"), old.secret_for("files"));
        assert_ne!(new.secret_for("files"), old.secret_for("dump"));
    }

    #[test]
    fn digits_are_padded_and_within_range() {
        let t = [7u8; TRANSCRIPT_LEN];
        for i in 0..200u8 {
            let d = digits(&[i; 32], &t, Check::Typed);
            assert_eq!(d.len(), 8);
            assert!(d.bytes().all(|b| b.is_ascii_digit()));
        }
    }

    #[test]
    fn frames_of_another_kind_or_cut_short_are_malformed() {
        let offer = Offer::new().expect("an offer");
        let hello = offer.hello();
        assert_eq!(Join::new(&hello[..40], None).err(), Some(Error::Malformed));
        let mut wrong = hello.clone();
        wrong[0] = kind::REPLY;
        assert_eq!(Join::new(&wrong, None).err(), Some(Error::Malformed));
        let mut later = hello.clone();
        later[1] = 2;
        assert_eq!(Join::new(&later, None).err(), Some(Error::Unsupported));
        let mut extended = hello;
        extended.extend_from_slice(b"fields a later version adds");
        assert!(Join::new(&extended, None).is_ok());
    }
}
