//! Durable calls share pacing and health. Store the job with the local change,
//! claim it under a write lock and compare the lease on completion. Time is
//! database Unix seconds. The call signature and jti are new on each retry.

use std::collections::BTreeMap;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use prost::Message;
use rchat_crypto::random;

use crate::call::{Call, Origin, Ports, Signed, Signer, sign_call};
use crate::health::{Gate, Why};
use crate::levels::Service;
use crate::limits::{abuse, ranges};
use crate::outcomes::{Answer, Code, Job, Refusal, outcome};
use crate::pb::{
    self, ForwardResponse, LeaveRequest, LeaveResponse, NoticeKind, NoticeRequest, NoticeResponse,
    PingDetail, Ranged, ReportReason,
};
use crate::policy::Policy;
use crate::registry::{Fleet, WarmthStore};
use crate::servers::{LEAVE, NOTICE};

pub const FORWARD: &str = "/rchat.fed.v1.ReportsService/Forward";
const DAY: i64 = 86_400;
const LEASE: i64 = 30;
const ACK_MAX: usize = 4096;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Forward {
    #[default]
    LocalOnly,
    Reported,
    WithEarlier,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Note<'a> {
    #[default]
    Omit,
    Include(&'a str),
}

/// Rows visible to the reporter in one letter. Only ids of the subject's own
/// messages are ever sent. Content and the reporter's name have no wire fields.
pub struct Evidence<'a> {
    pub letter: &'a str,
    pub id: &'a str,
    pub author: &'a str,
    pub order: i64,
}

pub enum Notice {
    Removed,
    Banned,
    HostBanned,
    Unbanned,
    ServerDeleted,
    Ping { channel: i64, message: i64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Invalid,
    Random,
    Stale,
    Exhausted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Forward,
    Leave,
    Notice,
}

impl Method {
    fn path(self) -> &'static str {
        match self {
            Self::Forward => FORWARD,
            Self::Leave => LEAVE,
            Self::Notice => NOTICE,
        }
    }

    fn ack(self, body: &[u8]) -> bool {
        match self {
            Self::Forward => pb::decode::<ForwardResponse>(body, ACK_MAX).is_ok_and(|r| r.received),
            Self::Leave => pb::decode::<LeaveResponse>(body, ACK_MAX).is_ok(),
            Self::Notice => pb::decode::<NoticeResponse>(body, ACK_MAX).is_ok(),
        }
    }
}

pub struct Request {
    host: Origin,
    method: Method,
    body: Arc<[u8]>,
    reference: Option<[u8; ranges::REF_BYTES]>,
}

impl Request {
    fn server<M: Message + Ranged>(host: Origin, method: Method, body: M) -> Result<Self, Error> {
        if !body.in_range() {
            return Err(Error::Invalid);
        }
        Ok(Self {
            host,
            method,
            body: body.encode_to_vec().into(),
            reference: None,
        })
    }

    pub fn leave(
        host: Origin,
        server: String,
        username: String,
        deleted: bool,
    ) -> Result<Self, Error> {
        Self::server(
            host,
            Method::Leave,
            LeaveRequest {
                server,
                username,
                deleted,
            },
        )
    }

    pub fn notice(
        host: Origin,
        server: String,
        username: String,
        notice: Notice,
    ) -> Result<Self, Error> {
        let (kind, detail) = match notice {
            Notice::Removed => (NoticeKind::Removed, Vec::new()),
            Notice::Banned => (NoticeKind::Banned, Vec::new()),
            Notice::HostBanned => (NoticeKind::HostBanned, Vec::new()),
            Notice::Unbanned => (NoticeKind::Unbanned, Vec::new()),
            Notice::ServerDeleted => (NoticeKind::ServerDeleted, Vec::new()),
            Notice::Ping { channel, message } => {
                let detail = PingDetail { channel, message };
                if !detail.in_range() {
                    return Err(Error::Invalid);
                }
                (NoticeKind::Ping, detail.encode_to_vec())
            }
        };
        Self::server(
            host,
            Method::Notice,
            NoticeRequest {
                server,
                username,
                kind: kind as i32,
                detail,
            },
        )
    }

    pub fn letter_report(
        host: Origin,
        reason: ReportReason,
        reported: &Evidence<'_>,
        earlier: &[Evidence<'_>],
        scope: Forward,
        note: Note<'_>,
    ) -> Result<Option<Self>, Error> {
        if scope == Forward::LocalOnly {
            return Ok(None);
        }
        let (user, domain) = reported.author.split_once('@').ok_or(Error::Invalid)?;
        if domain != host.authority()
            || !pb::relay::username(user)
            || reason == ReportReason::Unspecified
            || reported.letter.is_empty()
        {
            return Err(Error::Invalid);
        }
        let note = match note {
            Note::Omit => None,
            Note::Include(value) => Some(value),
        };
        let mut ids = vec![reported.id];
        if scope == Forward::WithEarlier {
            for row in earlier {
                if row.author == reported.author
                    && row.letter == reported.letter
                    && row.order < reported.order
                    && !ids.contains(&row.id)
                {
                    ids.push(row.id);
                    if ids.len() == ranges::REPORT_IDS_MAX {
                        break;
                    }
                }
            }
        }
        if ids.iter().any(|id| {
            id.len() != 43
                || !URL_SAFE_NO_PAD
                    .decode(id)
                    .is_ok_and(|bytes| bytes.len() == ranges::SHA256_BYTES)
        }) {
            return Err(Error::Invalid);
        }
        let reference: [u8; ranges::REF_BYTES] = random::array().map_err(|_| Error::Random)?;
        let request = crate::reports::letter_forward(
            reported.author,
            reason,
            ids.into_iter(),
            note,
            &reference,
        );
        Ok(Some(Self {
            host,
            method: Method::Forward,
            body: request.encode_to_vec().into(),
            reference: Some(reference),
        }))
    }

    pub fn reference(&self) -> Option<[u8; ranges::REF_BYTES]> {
        self.reference
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wait {
    Gate(Gate),
    Capacity,
    Budget,
    Until(i64),
    Refresh { stamp: bool },
    Finished(Final),
    Identity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Final {
    Delivered,
    Refused,
    Unsupported,
    Expired,
    Invalid,
}

/// Credits in sixtieths of a call. A full bucket holds at most one second's
/// burst (one call for small budgets). A changing budget never refills it.
struct Bucket {
    credits: u64,
    rate: u32,
    at: i64,
}

impl Bucket {
    fn take(&mut self, now: i64, rate: u32) -> bool {
        let elapsed = now.saturating_sub(self.at).max(0) as u64;
        self.at = self.at.max(now);
        let added = elapsed.saturating_mul(u64::from(self.rate.min(rate)));
        self.rate = rate;
        let capacity = u64::from(rate).div_ceil(60) * 60;
        self.credits = self.credits.saturating_add(added).min(capacity);
        if self.credits < 60 {
            return false;
        }
        self.credits -= 60;
        true
    }
}

type Token = [u8; 16];

struct Active {
    host: Origin,
    until: i64,
}

/// A single writer for the no-Redis case. Share it between workers, including
/// interactive and stream calls. Losing a worker releases its slot at the deadline.
pub struct Pacer {
    per_host: usize,
    total: usize,
    active: BTreeMap<Token, Active>,
    buckets: BTreeMap<(Origin, Service), Bucket>,
    swept: Option<i64>,
}

impl Default for Pacer {
    fn default() -> Self {
        Self {
            per_host: 2,
            total: 32,
            active: BTreeMap::new(),
            buckets: BTreeMap::new(),
            swept: None,
        }
    }
}

impl Pacer {
    pub fn new(per_host: usize, total: usize) -> Option<Self> {
        if !(1..=16).contains(&per_host) || !(4..=1024).contains(&total) {
            return None;
        }
        Some(Self {
            per_host,
            total,
            ..Default::default()
        })
    }

    fn take(
        &mut self,
        host: &Origin,
        svc: Service,
        rate: u32,
        now: i64,
        token: Token,
    ) -> Result<(), Wait> {
        self.active.retain(|_, slot| slot.until > now);
        if self.swept.is_none_or(|at| now.saturating_sub(at) >= 60) {
            self.swept = Some(now);
            self.buckets.retain(|_, b| now.saturating_sub(b.at) < 60);
        }
        if self.active.len() >= self.total
            || self.active.contains_key(&token)
            || self
                .active
                .values()
                .filter(|slot| &slot.host == host)
                .count()
                >= self.per_host
        {
            return Err(Wait::Capacity);
        }
        if rate == 0 {
            return Err(Wait::Budget);
        }
        let bucket = self.buckets.entry((host.clone(), svc)).or_insert(Bucket {
            credits: u64::from(rate).div_ceil(60) * 60,
            rate,
            at: now,
        });
        if !bucket.take(now, rate) {
            return Err(Wait::Budget);
        }
        self.active.insert(
            token,
            Active {
                host: host.clone(),
                until: now.saturating_add(LEASE),
            },
        );
        Ok(())
    }
}

pub struct Outbound<'a, W: WarmthStore> {
    pub fleet: &'a mut Fleet<W>,
    pub policy: &'a Policy,
    pub ports: &'a Ports,
    pub pacer: &'a mut Pacer,
}

pub(crate) struct Prepared {
    pub token: Token,
    pub signed: Signed,
}

pub(crate) enum StartError {
    Invalid,
    Random,
    Wait(Wait),
}

impl<W: WarmthStore> Outbound<'_, W> {
    pub(crate) fn prepare(
        &mut self,
        peer: &Origin,
        method: &str,
        body: &[u8],
        signer: &Signer,
        now: i64,
    ) -> Result<Prepared, StartError> {
        if !crate::call::bare_origin(&signer.origin)
            || signer.origin == peer.as_str()
            || signer.instance_id.len() > crate::limits::hello::TEXT_MAX
            || signer.key.suite() != crate::keys::SUITE
            || signer.kid != crate::keys::thumbprint(signer.key.verifying_key())
        {
            return Err(StartError::Invalid);
        }
        let token = random::array().map_err(|_| StartError::Random)?;
        let jti = random::array().map_err(|_| StartError::Random)?;
        let skew = self
            .start(peer, method, now, token)
            .map_err(StartError::Wait)?;
        let Some(iat) = now
            .checked_add(skew)
            .filter(|iat| iat.checked_add(crate::limits::call::LIFE_MAX).is_some())
        else {
            self.release(token);
            return Err(StartError::Invalid);
        };
        let signed = sign_call(
            signer,
            &Call {
                aud: peer.as_str(),
                method,
                body,
                now: iat,
                jti,
                stamp: &[],
            },
        );
        Ok(Prepared { token, signed })
    }

    fn start(&mut self, peer: &Origin, method: &str, now: i64, token: Token) -> Result<i64, Wait> {
        let gate = self
            .policy
            .outbound(self.fleet, self.ports, peer, method, now);
        if !gate.go() {
            return Err(Wait::Gate(gate));
        }
        let service = Service::of_method(method).ok_or(Wait::Budget)?;
        let host = self.fleet.host(peer.authority()).ok_or(Wait::Budget)?;
        let rate = host.budgets.get(&service).copied().ok_or(Wait::Budget)?;
        self.pacer.take(peer, service, rate, now, token)?;
        Ok(host.skew)
    }

    pub(crate) fn release(&mut self, token: Token) {
        self.pacer.active.remove(&token);
    }
}

#[derive(Clone, Copy)]
enum State {
    Pending(i64),
    Refresh { after: i64, stamp: bool },
    Leased { token: Token, until: i64 },
    Identity,
    Finished { result: Final, at: i64 },
}

pub struct Queued {
    request: Request,
    expires: i64,
    attempts: u32,
    state: State,
    saw_unimplemented: bool,
}

/// Contains only a fixed service path, the chosen host and the exact stored
/// payload, with a fresh authorization bound to all three.
pub struct Dispatch {
    host: Origin,
    method: Method,
    token: Token,
    signed: Signed,
    body: Arc<[u8]>,
    deadline: i64,
}

impl Dispatch {
    pub fn host(&self) -> &Origin {
        &self.host
    }

    pub fn method(&self) -> &'static str {
        self.method.path()
    }

    pub fn authorization(&self) -> &str {
        &self.signed.authorization
    }

    pub fn body(&self) -> &[u8] {
        &self.body
    }

    pub fn deadline(&self) -> i64 {
        self.deadline
    }
}

pub enum Lease {
    Send(Dispatch),
    Wait(Wait),
}

impl Queued {
    pub fn new(request: Request, now: i64, days: u32) -> Result<Self, Error> {
        if !(1..=30).contains(&days) {
            return Err(Error::Invalid);
        }
        let expires = now
            .checked_add(i64::from(days) * DAY)
            .ok_or(Error::Invalid)?;
        Ok(Self {
            request,
            expires,
            attempts: 0,
            state: State::Pending(now),
            saw_unimplemented: false,
        })
    }

    pub fn host(&self) -> &Origin {
        &self.request.host
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }

    pub fn expires(&self) -> i64 {
        self.expires
    }

    pub fn finished(&self) -> Option<Final> {
        match self.state {
            State::Finished { result, .. } => Some(result),
            _ => None,
        }
    }

    pub fn removable(&self, now: i64) -> bool {
        matches!(self.state, State::Finished { at, .. } if now.saturating_sub(at) >= 7 * DAY)
    }

    fn complete(&mut self, result: Final, now: i64) {
        self.state = State::Finished { result, at: now };
        self.request.body = Arc::from([]);
    }

    pub fn lease<W: WarmthStore>(
        &mut self,
        out: &mut Outbound<'_, W>,
        signer: &Signer,
        now: i64,
    ) -> Result<Lease, Error> {
        let wait = |why| Ok(Lease::Wait(why));
        if let Some(result) = self.finished() {
            return wait(Wait::Finished(result));
        }
        if now >= self.expires {
            if let State::Leased { token, .. } = self.state {
                out.release(token);
            }
            self.complete(Final::Expired, now);
            return wait(Wait::Finished(Final::Expired));
        }
        match self.state {
            State::Pending(at) if now < at => return wait(Wait::Until(at)),
            State::Leased { until, .. } if now < until => return wait(Wait::Until(until)),
            State::Identity => return wait(Wait::Identity),
            State::Refresh { after, stamp } => {
                let fresh = out
                    .fleet
                    .host(self.host().authority())
                    .and_then(|h| h.hello_at)
                    .is_some_and(|at| at > after);
                if !fresh {
                    let gate = out.policy.outbound(
                        out.fleet,
                        out.ports,
                        self.host(),
                        self.request.method.path(),
                        now,
                    );
                    if let Gate::No { why, .. } = gate
                        && !matches!(why, Why::Hello | Why::Version)
                    {
                        return wait(Wait::Gate(gate));
                    }
                    return wait(Wait::Refresh { stamp });
                }
            }
            _ => {}
        }
        let attempts = self.attempts.checked_add(1).ok_or(Error::Exhausted)?;
        let method = self.request.method;
        let Prepared { token, signed } =
            match out.prepare(self.host(), method.path(), &self.request.body, signer, now) {
                Ok(call) => call,
                Err(StartError::Invalid) => return Err(Error::Invalid),
                Err(StartError::Random) => return Err(Error::Random),
                Err(StartError::Wait(reason)) => return wait(reason),
            };
        let deadline = now.saturating_add(LEASE).min(self.expires);
        self.state = State::Leased {
            token,
            until: deadline,
        };
        self.attempts = attempts;
        Ok(Lease::Send(Dispatch {
            host: self.host().clone(),
            method,
            token,
            signed,
            body: self.request.body.clone(),
            deadline,
        }))
    }

    /// Pass a successful HTTP body as Ok. A protocol error cannot be turned
    /// into success by supplying only the status code.
    pub fn settle<W: WarmthStore>(
        &mut self,
        out: &mut Outbound<'_, W>,
        now: i64,
        dispatch: Dispatch,
        result: Result<&[u8], Answer>,
    ) -> Result<Job, Error> {
        let State::Leased { token, until } = self.state else {
            return Err(Error::Stale);
        };
        if dispatch.token != token
            || now >= until
            || dispatch.host != self.request.host
            || dispatch.method != self.request.method
            || dispatch.deadline != until
        {
            return Err(Error::Stale);
        }
        out.release(token);
        let answer = match result {
            Ok(bytes) => Answer {
                code: if dispatch.method.ack(bytes) {
                    Code::Ok
                } else {
                    Code::BadReply
                },
                now: Some(now),
                their_now: None,
                until: None,
                retry_after: None,
                refusal: None,
            },
            Err(answer) => Answer {
                code: if answer.code == Code::Ok {
                    Code::BadReply
                } else {
                    answer.code
                },
                now: Some(now),
                ..answer
            },
        };
        let svc = Service::of_method(dispatch.method()).ok_or(Error::Invalid)?;
        let decision = outcome(svc, &answer);
        if let Some(event) = decision.event {
            out.fleet.step(self.host().authority(), &event, now);
        }
        let mut job = decision.job;
        match job {
            Job::Done => self.complete(Final::Delivered, now),
            Job::Fail => {
                let result = if answer.code == Code::InvalidArgument {
                    Final::Invalid
                } else {
                    Final::Refused
                };
                self.complete(result, now);
            }
            Job::Hold if answer.refusal == Some(Refusal::Identity) => self.state = State::Identity,
            Job::Hold => {
                let until = answer
                    .until
                    .filter(|until| *until > now)
                    .unwrap_or_else(|| now.saturating_add(decision.wait.unwrap_or(60)));
                self.state = State::Pending(until.min(now.saturating_add(abuse::COOLDOWN_MAX)));
            }
            Job::HelloThenRetry | Job::StampThenHello => {
                if answer.code == Code::Unimplemented && self.saw_unimplemented {
                    self.complete(Final::Unsupported, now);
                    job = Job::Fail;
                } else {
                    self.saw_unimplemented |= answer.code == Code::Unimplemented;
                    self.state = State::Refresh {
                        after: now,
                        stamp: job == Job::StampThenHello,
                    };
                }
            }
            Job::Retry => {
                let backoff = (5_i64 << self.attempts.saturating_sub(1).min(10)).min(3600);
                let wait = decision.wait.unwrap_or(backoff).clamp(1, 3600);
                self.state = State::Pending(now.saturating_add(wait));
            }
        }
        Ok(job)
    }
}
