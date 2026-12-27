//! Registration codes and the one-writer state transition used at sign-up.
//! Keep the sign-in proof and strict request bucket outside this module.
//! Run key derivation under the password work permit, off the async executor.

mod throttle;

use crate::admins::{CreatedBy, grants_admin};
use crate::catalog::Registration;
use crate::resolve::Servers;
use rchat_crypto::{Error, hash, kdf};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;
use std::sync::LazyLock;
use zeroize::Zeroizing;

pub use throttle::Throttle;

static WORDS: LazyLock<BTreeSet<&'static str>> = LazyLock::new(|| {
    memorable_wordlist::WORDS
        .iter()
        .copied()
        .filter(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase()))
        .collect()
});

pub struct Code(Zeroizing<String>);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Lookup([u8; 32]);

impl Code {
    /// Use the same normalizer when issuing a code and on explicit submit.
    pub fn parse(input: &str) -> Option<Self> {
        if input.len() > 1024 {
            return None;
        }
        let normalized = Zeroizing::new(input.trim().to_lowercase());
        let size = normalized.encode_utf16().count();
        if size > 200 || normalized.chars().any(|c| c < ' ') {
            return None;
        }
        if size < 12
            && (normalized.split('-').count() != 4
                || !normalized.split('-').all(|word| WORDS.contains(word)))
        {
            return None;
        }
        Some(Self(normalized))
    }

    /// Four distinct words, sampled without modulo bias. Keep the text only
    /// for the issuing response. The row holds its derived lookup instead.
    pub fn generate() -> Result<Self, Error> {
        let mut picked = Vec::with_capacity(4);
        let bound = (1usize << 16) / WORDS.len() * WORDS.len();
        for _ in 0..128 {
            let draw = usize::from(u16::from_be_bytes(rchat_crypto::random::array()?));
            if draw < bound {
                let word = *WORDS.iter().nth(draw % WORDS.len()).ok_or(Error::Length)?;
                if !picked.contains(&word) {
                    picked.push(word);
                }
                if picked.len() == 4 {
                    return Ok(Self(Zeroizing::new(picked.join("-"))));
                }
            }
        }
        Err(Error::Random)
    }

    pub fn into_secret(self) -> Zeroizing<String> {
        self.0
    }

    pub fn lookup(&self, pepper: &[u8]) -> Result<Lookup, Error> {
        let salt = Zeroizing::new(hash::hmac(
            hash::Hash::Sha256,
            pepper,
            &[b"rchat-registration-code-v1\0"],
        ));
        let digest = Zeroizing::new(kdf::argon2id(
            self.0.as_bytes(),
            &salt[..16],
            19_456,
            2,
            1,
            32,
        )?);
        Ok(Lookup(
            digest.as_slice().try_into().map_err(|_| Error::Length)?,
        ))
    }
}

impl Lookup {
    pub fn stored(&self) -> &[u8; 32] {
        &self.0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rejection {
    Closed,
    CodeRequired,
    InvalidCode,
    Wait(u64),
    PasswordOff,
    Retry,
}

pub struct Attempt {
    peer: throttle::Peer,
    code: Code,
}

/// When a registration lands, and how many accounts exist just before it.
#[derive(Clone, Copy)]
pub struct Moment {
    pub now: u64,
    pub accounts_before: u64,
}

pub struct Submitted {
    peer: throttle::Peer,
    lookup: Lookup,
}

impl Submitted {
    /// Only the derived lookup belongs in a durable code row.
    pub fn stored(&self) -> &[u8; 32] {
        self.lookup.stored()
    }

    /// Charge a failed lookup to its originating peer.
    pub fn fail(&self, throttle: &mut Throttle, now: u64) {
        throttle.fail(self.peer, now);
    }

    /// Refund the allowance after a successful registration transaction.
    pub fn registered(&self, throttle: &mut Throttle, now: u64) {
        throttle.registered(self.peer, now);
    }
}

impl Attempt {
    pub fn start(
        throttle: &mut Throttle,
        mode: Registration,
        code: Option<&str>,
        address: IpAddr,
        now: u64,
    ) -> Result<Option<Self>, Rejection> {
        if !matches!(mode, Registration::Open | Registration::Codes) {
            return Err(Rejection::Closed);
        }
        let Some(input) = code else {
            return if mode == Registration::Codes {
                Err(Rejection::CodeRequired)
            } else {
                Ok(None)
            };
        };
        let code = Code::parse(input).ok_or(Rejection::InvalidCode)?;
        let peer = throttle.admit(address, now).map_err(Rejection::Wait)?;
        Ok(Some(Self { peer, code }))
    }

    pub fn derive(self, pepper: &[u8]) -> Result<Submitted, Error> {
        Ok(Submitted {
            peer: self.peer,
            lookup: self.code.lookup(pepper)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Site,
    File,
    Console,
    ConsoleAdmin,
}

#[derive(Clone)]
pub struct Terms {
    pub source: Source,
    pub label: Option<String>,
    pub profile: Option<i64>,
    pub uses: Option<u64>,
    pub expires: Option<u64>,
    pub servers: Servers,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IssueError {
    Invalid,
    Locked,
    Spent,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Revoked,
    UsedUp,
    Expired,
    Live,
}

struct Row {
    id: u64,
    terms: Terms,
    uses: u64,
    revoked: bool,
}

impl Row {
    fn status(&self, now: u64) -> Status {
        if self.revoked {
            Status::Revoked
        } else if self.terms.uses.is_some_and(|max| self.uses >= max) {
            Status::UsedUp
        } else if self.terms.expires.is_some_and(|end| end <= now) {
            Status::Expired
        } else {
            Status::Live
        }
    }
}

pub struct Book {
    rows: BTreeMap<Lookup, Row>,
    max_live: usize,
    next_id: u64,
}

pub struct Issued {
    pub id: u64,
    pub revived: bool,
    pub status: Status,
}

/// Administrative use metadata. Never return to an unauthenticated caller.
pub struct Assignment<'a> {
    pub code_id: u64,
    pub profile: Option<i64>,
    pub servers: &'a Servers,
    pub site_admin: bool,
    pub uses_after: u64,
}

/// The only fields returned by a successful public code check. The label
/// and display names come from the profile's public presentation.
pub struct Preview {
    pub label: Option<String>,
    pub servers: Vec<String>,
    pub expires: Option<u64>,
}

impl Book {
    pub fn new(max_live: usize) -> Result<Self, IssueError> {
        if !(1..=100_000).contains(&max_live) {
            return Err(IssueError::Invalid);
        }
        Ok(Self {
            rows: BTreeMap::new(),
            max_live,
            next_id: 1,
        })
    }

    pub fn issue(
        &mut self,
        mode: Registration,
        lookup: Lookup,
        mut terms: Terms,
        now: u64,
        profile_allows: impl FnOnce(Option<i64>, &Servers) -> bool,
    ) -> Result<Issued, IssueError> {
        if terms.uses == Some(0)
            || terms.profile.is_some_and(|p| p <= 0)
            || terms.servers.len() > 20
            || terms
                .label
                .as_ref()
                .is_some_and(|s| s.chars().count() > 100 || s.chars().any(char::is_control))
            || !profile_allows(terms.profile, &terms.servers)
        {
            return Err(IssueError::Invalid);
        }
        if terms.source == Source::ConsoleAdmin {
            if !matches!(mode, Registration::Open | Registration::Codes) {
                return Err(IssueError::Invalid);
            }
            terms.uses = Some(1);
            terms.expires.get_or_insert(now.saturating_add(86_400));
        }
        let old = self.rows.get(&lookup);
        if let Some(row) = old
            && row.terms.source != terms.source
            && (row.terms.source != Source::Site || terms.source != Source::File)
        {
            return Err(IssueError::Locked);
        }
        let row = Row {
            id: old.map_or(self.next_id, |r| r.id),
            terms,
            uses: old.map_or(0, |r| r.uses),
            revoked: false,
        };
        let status = row.status(now);
        if status == Status::UsedUp && row.terms.source != Source::File {
            return Err(IssueError::Spent);
        }
        if status == Status::Live
            && !old.is_some_and(|r| r.status(now) == Status::Live)
            && self
                .rows
                .values()
                .filter(|r| r.status(now) == Status::Live)
                .take(self.max_live)
                .count()
                >= self.max_live
        {
            return Err(IssueError::Full);
        }
        if old.is_none() {
            self.next_id = self.next_id.checked_add(1).ok_or(IssueError::Full)?;
        }
        let issued = Issued {
            id: row.id,
            revived: old.is_some_and(|r| r.status(now) != Status::Live),
            status,
        };
        self.rows.insert(lookup, row);
        Ok(issued)
    }

    pub fn revoke(&mut self, id: u64, via: Source) -> Result<(), IssueError> {
        let row = self
            .rows
            .values_mut()
            .find(|r| r.id == id)
            .ok_or(IssueError::Invalid)?;
        if row.terms.source == Source::File && via != Source::File {
            return Err(IssueError::Locked);
        }
        row.revoked = true;
        Ok(())
    }

    fn live(
        &self,
        mode: Registration,
        code: &Submitted,
        now: u64,
        throttle: &mut Throttle,
    ) -> Result<&Row, Rejection> {
        if !matches!(mode, Registration::Open | Registration::Codes) {
            return Err(Rejection::Closed);
        }
        match self.rows.get(&code.lookup) {
            Some(r) if r.status(now) == Status::Live => Ok(r),
            _ => {
                code.fail(throttle, now);
                Err(Rejection::InvalidCode)
            }
        }
    }

    /// This cannot be reused as an authorization to register. A separate
    /// submission reads the current row inside the spend transaction.
    pub fn preview(
        &self,
        mode: Registration,
        code: Submitted,
        now: u64,
        throttle: &mut Throttle,
        visible: impl FnOnce(Option<i64>, &Servers) -> Option<(Option<String>, Vec<String>)>,
    ) -> Result<Preview, Rejection> {
        let row = self.live(mode, &code, now, throttle)?;
        let (label, mut servers) =
            visible(row.terms.profile, &row.terms.servers).ok_or(Rejection::PasswordOff)?;
        servers.truncate(20);
        Ok(Preview {
            label,
            servers,
            expires: row.terms.expires,
        })
    }

    /// Serialized transition. A durable adapter must commit the conditional
    /// spend and the callback's account, uid, audit and apply job together.
    /// Refusing the current profile or aborting the write costs no use.
    pub fn register(
        &mut self,
        mode: Registration,
        code: Submitted,
        Moment {
            now,
            accounts_before,
        }: Moment,
        throttle: &mut Throttle,
        password_enabled: impl FnOnce(Option<i64>) -> bool,
        insert: impl FnOnce(Assignment<'_>) -> Result<(), Rejection>,
    ) -> Result<(), Rejection> {
        let row = self.live(mode, &code, now, throttle)?;
        if !password_enabled(row.terms.profile) {
            return Err(Rejection::PasswordOff);
        }
        let uses_after = row.uses.checked_add(1).ok_or(Rejection::Retry)?;
        let path = if row.terms.source == Source::ConsoleAdmin {
            CreatedBy::ConsoleAdminCode
        } else {
            CreatedBy::RegisterCode
        };
        insert(Assignment {
            code_id: row.id,
            profile: row.terms.profile,
            servers: &row.terms.servers,
            site_admin: grants_admin(mode, path, accounts_before),
            uses_after,
        })?;
        self.rows
            .get_mut(&code.lookup)
            .expect("serialized spend")
            .uses = uses_after;
        code.registered(throttle, now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(now: u64, accounts_before: u64) -> Moment {
        Moment {
            now,
            accounts_before,
        }
    }

    fn terms(source: Source, profile: i64) -> Terms {
        Terms {
            source,
            profile: Some(profile),
            label: None,
            uses: Some(1),
            expires: None,
            servers: Servers::new(),
        }
    }

    fn submitted(t: &mut Throttle, lookup: &Lookup) -> Submitted {
        let peer = t.admit(IpAddr::from([192, 0, 2, 1]), 1).ok().unwrap();
        Submitted {
            peer,
            lookup: lookup.clone(),
        }
    }

    #[test]
    fn the_short_word_code_dictionary_matches_the_browser() {
        let words_source = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../apps/web/app/lib/code_words.json"),
        )
        .unwrap();
        let words: Vec<&str> = serde_json::from_str(&words_source).unwrap();
        // Four words and three separators leave five letters at most for any
        // one word when a generated code is shorter than twelve characters.
        assert!(WORDS.iter().copied().filter(|w| w.len() <= 5).eq(words));
    }

    #[test]
    fn generation_and_entry_use_the_same_rule() {
        assert_eq!(WORDS.len(), 16_380);
        for text in [
            "spring-term-class",
            "neighborhood",
            "  NEIGHBORHOOD ",
            "cedar-moon-paper-fox",
        ] {
            assert!(Code::parse(text).is_some());
        }
        assert!(Code::parse("short-code").is_none());
        assert!(Code::parse("broken\0custom-code").is_none());
        let generated = Code::generate().unwrap().into_secret();
        assert!(Code::parse(&generated).is_some());
        assert_eq!(generated.split('-').collect::<BTreeSet<_>>().len(), 4);
        assert!(
            Code::parse(" Neighborhood ")
                .unwrap()
                .lookup(&[3; 32])
                .unwrap()
                == Code::parse("neighborhood")
                    .unwrap()
                    .lookup(&[3; 32])
                    .unwrap()
        );
    }

    #[test]
    fn invalid_input_is_not_admitted_to_the_password_queue() {
        let mut t = Throttle::new().unwrap();
        let ip = IpAddr::from([192, 0, 2, 1]);
        for _ in 0..200 {
            assert!(matches!(
                Attempt::start(&mut t, Registration::Codes, Some("x"), ip, 1),
                Err(Rejection::InvalidCode)
            ));
        }
        assert!(
            Attempt::start(&mut t, Registration::Open, None, ip, 1)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            Attempt::start(&mut t, Registration::Codes, None, ip, 1),
            Err(Rejection::CodeRequired)
        ));
        assert!(matches!(
            Attempt::start(&mut t, Registration::Sso, Some("neighborhood"), ip, 1),
            Err(Rejection::Closed)
        ));
        assert!(Attempt::start(&mut t, Registration::Codes, Some("neighborhood"), ip, 1).is_ok());
    }

    #[test]
    fn registration_uses_the_current_profile_and_never_refunds_a_preview() {
        let mut t = Throttle::new().unwrap();
        let mut book = Book::new(1).unwrap();
        let mode = Registration::Codes;
        let lookup = Lookup([1; 32]);
        let issued = book
            .issue(mode, lookup.clone(), terms(Source::Site, 1), 1, |_, _| true)
            .unwrap();
        let check = submitted(&mut t, &lookup);
        book.preview(mode, check, 1, &mut t, |profile, _| {
            assert_eq!(profile, Some(1));
            Some((None, vec![]))
        })
        .unwrap();
        let submitted_early = submitted(&mut t, &lookup);
        book.revoke(issued.id, Source::Site).unwrap();
        let revived = book
            .issue(mode, lookup.clone(), terms(Source::Site, 2), 2, |_, _| true)
            .unwrap();
        assert!(revived.revived);
        assert_eq!(revived.id, issued.id);
        let first = submitted(&mut t, &lookup);
        assert_eq!(
            book.register(mode, first, at(2, 0), &mut t, |_| false, |_| unreachable!()),
            Err(Rejection::PasswordOff)
        );
        let second = submitted(&mut t, &lookup);
        assert_eq!(
            book.register(
                mode,
                second,
                at(2, 0),
                &mut t,
                |_| true,
                |_| Err(Rejection::Retry)
            ),
            Err(Rejection::Retry)
        );
        book.register(
            mode,
            submitted_early,
            at(2, 0),
            &mut t,
            |_| true,
            |assignment| {
                assert_eq!(assignment.profile, Some(2));
                assert!(!assignment.site_admin);
                assert_eq!(assignment.uses_after, 1);
                Ok(())
            },
        )
        .unwrap();
        let last = submitted(&mut t, &lookup);
        assert_eq!(
            book.register(mode, last, at(3, 1), &mut t, |_| true, |_| unreachable!()),
            Err(Rejection::InvalidCode)
        );
        assert!(matches!(
            book.issue(mode, lookup, terms(Source::Site, 1), 3, |_, _| true),
            Err(IssueError::Spent)
        ));
    }

    #[test]
    fn a_console_grant_cannot_be_revived_as_a_site_code() {
        let mut book = Book::new(10).unwrap();
        let lookup = Lookup([2; 32]);
        let mut admin = terms(Source::ConsoleAdmin, 1);
        admin.uses = None;
        let issued = book
            .issue(Registration::Codes, lookup.clone(), admin, 1, |_, _| true)
            .unwrap();
        assert_eq!(book.rows[&lookup].terms.uses, Some(1));
        assert_eq!(book.rows[&lookup].status(86_401), Status::Expired);
        book.revoke(issued.id, Source::Site).unwrap();
        assert!(matches!(
            book.issue(
                Registration::Open,
                lookup,
                terms(Source::Site, 1),
                2,
                |_, _| true
            ),
            Err(IssueError::Locked)
        ));
    }
}
