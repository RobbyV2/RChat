//! What a client does with trust tokens, for every client: when a token is renewed, how the
//! server's clock is learned, what a refused request does next, and what the realtime socket
//! sends and hears. Pure rules: the caller does the requests, the solving, the storage and the
//! waiting.

/// The close code of a socket the server ends for want of a token (and for too many connects).
pub const CLOSE_TRUST: u16 = 4029;
/// The waits before the second, third and fourth new token for one request, after the server
/// refused the one it carried.
pub const RESOLVE_BACKOFF_MS: [u64; 3] = [2_000, 4_000, 8_000];
/// How long a refused request waits when the server names no wait.
pub const NO_TOKEN_WAIT_SECS: u64 = 300;
/// How many clock samples the offset is the median of.
pub const CLOCK_SAMPLES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    General,
    Signin,
}

impl Kind {
    pub fn parse(word: &str) -> Option<Kind> {
        match word {
            "general" => Some(Kind::General),
            "signin" => Some(Kind::Signin),
            _ => None,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::General => "general",
            Kind::Signin => "signin",
        }
    }
}

/// Whether an instance with proof of work `pow`, Who solves `who` (`both`, `guests`, `accounts`
/// or `none`; anything else reads as `both`) and the sign-in check `signin` wants a token of
/// `kind` from a caller signed in or not.
pub fn wants(pow: bool, who: &str, signin: bool, kind: Kind, signed_in: bool) -> bool {
    match (pow, kind, who) {
        (false, _, _) => false,
        (true, Kind::Signin, _) => signin,
        (true, Kind::General, "none") => false,
        (true, Kind::General, "guests") => !signed_in,
        (true, Kind::General, "accounts") => signed_in,
        (true, Kind::General, _) => true,
    }
}

/// A token's life as the client keeps it: times in Unix seconds as the API gives them, units of
/// its budget. Every comparison takes the server's time in milliseconds, so a wrong device clock
/// can't make a dead token look fresh.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Life {
    pub expires_at: u64,
    pub renew_at: u64,
    pub budget: u64,
    pub remaining: u64,
}

impl Life {
    pub fn expired(&self, server_ms: i64) -> bool {
        server_ms >= secs_ms(self.expires_at)
    }

    pub fn usable(&self, server_ms: i64) -> bool {
        !self.expired(server_ms) && self.remaining > 0
    }

    /// At 80% of its life (the server's `renew_at`), or with a fifth of its budget or less left.
    pub fn renew_due(&self, server_ms: i64) -> bool {
        server_ms >= secs_ms(self.renew_at) || self.remaining.saturating_mul(5) <= self.budget
    }

    /// Milliseconds until the renewal is due by time; 0 when it is due now.
    pub fn renew_in_ms(&self, server_ms: i64) -> u64 {
        if self.renew_due(server_ms) {
            return 0;
        }
        u64::try_from(secs_ms(self.renew_at).saturating_sub(server_ms)).unwrap_or(0)
    }

    /// What an answer paid with the token says: `X-Trust-Remaining` (never above the budget),
    /// and `X-Trust-Renew: 1`, which makes the renewal due now.
    pub fn answered(self, remaining: Option<&str>, renew: Option<&str>) -> Life {
        let left = remaining
            .filter(|r| !r.is_empty() && r.len() <= 15 && r.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|r| r.parse::<u64>().ok())
            .map(|r| r.min(self.budget));
        Life {
            remaining: left.unwrap_or(self.remaining),
            renew_at: if renew == Some("1") { 0 } else { self.renew_at },
            ..self
        }
    }
}

fn secs_ms(secs: u64) -> i64 {
    i64::try_from(secs)
        .unwrap_or(i64::MAX / 1000)
        .saturating_mul(1000)
}

/// Milliseconds since 1970 of an HTTP date (`Wed, 16 Dec 2026 15:27:07 GMT`).
pub fn http_date_ms(header: &str) -> Option<i64> {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = header.trim().split(' ');
    let (Some(_day), Some(date), Some(month), Some(year), Some(time), Some("GMT"), None) = (
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
        parts.next(),
    ) else {
        return None;
    };
    let num = |s: &str, len: usize| {
        (s.len() == len && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<i64>().ok())
            .flatten()
    };
    let date = num(date, 2).filter(|d| (1..=31).contains(d))?;
    let month = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    let year = num(year, 4)?;
    let mut hms = time.split(':');
    let (Some(h), Some(m), Some(s), None) = (hms.next(), hms.next(), hms.next(), hms.next()) else {
        return None;
    };
    let (h, m, s) = (
        num(h, 2).filter(|h| *h < 24)?,
        num(m, 2).filter(|m| *m < 60)?,
        num(s, 2).filter(|s| *s < 61)?,
    );
    Some((days_from_civil(year, month, date) * 86_400 + h * 3_600 + m * 60 + s) * 1000)
}

// Days since 1970-01-01 of a date in the proleptic Gregorian calendar.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// How far the server's clock is ahead of this device, from one answer's `Date` header read at
/// the device's `now_ms`.
pub fn clock_sample(date: &str, now_ms: i64) -> Option<i64> {
    http_date_ms(date).map(|at| at - now_ms)
}

/// The samples kept after a new one: the last `CLOCK_SAMPLES`.
pub fn keep_sample(samples: &[i64], sample: i64) -> Vec<i64> {
    let from = (samples.len() + 1).saturating_sub(CLOCK_SAMPLES);
    samples.iter().copied().chain([sample]).skip(from).collect()
}

/// The server's offset: the median of the samples kept, 0 before the first.
pub fn clock_offset(samples: &[i64]) -> i64 {
    let mut sorted = samples.to_vec();
    sorted.sort_unstable();
    match sorted.len() {
        0 => 0,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2,
    }
}

/// `X-Trust-Required`: the kind of token the route takes and, with `level=<n>`, the least work
/// the next solve must ask for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Required {
    pub kind: Kind,
    pub min_work: Option<u64>,
}

pub fn required(header: &str) -> Option<Required> {
    let mut parts = header.split(';').map(|p| p.trim().to_ascii_lowercase());
    let kind = Kind::parse(&parts.next()?)?;
    let min_work = parts.find_map(|p| {
        let n = p.strip_prefix("level=")?;
        (!n.is_empty() && n.len() <= 15 && n.bytes().all(|b| b.is_ascii_digit()))
            .then(|| n.parse().ok())
            .flatten()
    });
    Some(Required { kind, min_work })
}

/// Where one request stands with trust: the token kind it sends, whether the instance wants one
/// from it, the least work asked, and what was tried. A request starts with `Retry::new`, sends
/// as `Retry::send` says, and after each answer asks `Retry::answered` what comes next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Retry {
    pub kind: Kind,
    pub wanted: bool,
    pub min_work: Option<u64>,
    renewed: u8,
    bare: bool,
    switched: bool,
    declined: bool,
}

/// What comes after an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    /// Hand the answer to the caller. For a refusal for want of a token, `wait_secs` is how long
    /// before the next try.
    Answer { wait_secs: Option<u64> },
    /// Send again with a token of `Retry::kind`, solving one first when none is held, after
    /// waiting `after_ms`.
    Send { after_ms: u64 },
}

/// The step after an answer, and whether the token the request carried is dropped (the server
/// refused it: a rotated key, an expired or spent token, another address).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Step {
    pub next: Next,
    pub drop_token: bool,
}

impl Retry {
    pub fn new(kind: Kind, wanted: bool) -> Retry {
        Retry {
            kind,
            wanted,
            min_work: None,
            renewed: 0,
            bare: false,
            switched: false,
            declined: false,
        }
    }

    /// The client got no token when it tried (the solve was cancelled, declined or failed): the
    /// request goes without one, and its refusal goes to the caller.
    pub fn declined(self) -> Retry {
        Retry {
            declined: true,
            ..self
        }
    }

    pub fn was_declined(&self) -> bool {
        self.declined
    }

    /// The state as one number (and the least work beside it), for a caller that keeps it
    /// outside Rust between answers.
    pub fn bits(&self) -> u32 {
        u32::from(self.kind == Kind::Signin)
            | u32::from(self.wanted) << 1
            | u32::from(self.bare) << 2
            | u32::from(self.switched) << 3
            | u32::from(self.declined) << 4
            | u32::from(self.renewed.min(7)) << 5
    }

    pub fn from_bits(bits: u32, min_work: Option<u64>) -> Retry {
        let on = |at: u32| bits >> at & 1 == 1;
        Retry {
            kind: if on(0) { Kind::Signin } else { Kind::General },
            wanted: on(1),
            min_work,
            renewed: (bits >> 5 & 7) as u8,
            bare: on(2),
            switched: on(3),
            declined: on(4),
        }
    }

    /// After an answer with `status`, its `X-Trust-Required` and `Retry-After`, to a request that
    /// carried a token or not.
    pub fn answered(
        self,
        status: u16,
        required_header: Option<&str>,
        retry_after: Option<&str>,
        carried: bool,
    ) -> (Retry, Step) {
        let answer = |drop_token| Step {
            next: Next::Answer {
                wait_secs: Some(
                    retry_after
                        .and_then(|r| r.trim().parse::<u64>().ok())
                        .unwrap_or(NO_TOKEN_WAIT_SECS),
                ),
            },
            drop_token,
        };
        let send = |after_ms, drop_token| Step {
            next: Next::Send { after_ms },
            drop_token,
        };
        let Some(asked) = (status == 429)
            .then(|| required_header.and_then(required))
            .flatten()
        else {
            return (
                self,
                Step {
                    next: Next::Answer { wait_secs: None },
                    drop_token: false,
                },
            );
        };
        if self.declined {
            return (self, answer(false));
        }
        let mut next = Retry {
            wanted: true,
            min_work: asked.min_work.or(self.min_work),
            ..self
        };
        if asked.kind != self.kind {
            if self.switched {
                return (next, answer(false));
            }
            next.switched = true;
            next.kind = asked.kind;
            return (next, send(0, false));
        }
        if !carried {
            next.bare = true;
            return (next, send(0, false));
        }
        let renewed = usize::from(self.renewed);
        if self.bare || renewed > RESOLVE_BACKOFF_MS.len() {
            return (next, answer(true));
        }
        let after = renewed
            .checked_sub(1)
            .map_or(0, |at| RESOLVE_BACKOFF_MS[at]);
        next.renewed = self.renewed + 1;
        (next, send(after, true))
    }
}

/// The frame that moves an open socket to a new token.
pub fn trust_frame(token: &str) -> String {
    let mut out = String::from(r#"{"type":"trust","trust":""#);
    for c in token.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push_str("\"}");
    out
}

/// What a socket does after it closed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopen {
    /// The server refused its token: drop it, solve, then connect at the usual pace.
    Solve,
    /// Closed for too many connects or a token that ran out: connect again slowly, with a usable
    /// token.
    Slowly,
    /// Anything else: the usual reconnect.
    Usual,
}

/// `refused` is whether the server said `trust_required` on the socket before it closed.
pub fn reopen(code: u16, refused: bool) -> Reopen {
    match (code, refused) {
        (CLOSE_TRUST, true) => Reopen::Solve,
        (CLOSE_TRUST, false) => Reopen::Slowly,
        _ => Reopen::Usual,
    }
}

/// What a server frame asks of the socket's token: `trust_low` asks for a new one now.
pub fn renews_on(frame_type: &str) -> bool {
    frame_type == "trust_low"
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIFE: Life = Life {
        expires_at: 1_000,
        renew_at: 800,
        budget: 100,
        remaining: 100,
    };

    #[test]
    fn a_token_is_renewed_at_four_fifths_of_its_life_or_budget() {
        assert!(!LIFE.renew_due(799_999));
        assert!(LIFE.renew_due(800_000));
        assert_eq!(LIFE.renew_in_ms(700_000), 100_000);
        assert_eq!(LIFE.renew_in_ms(900_000), 0);
        let spent = Life {
            remaining: 20,
            ..LIFE
        };
        assert!(spent.renew_due(0));
        assert!(
            !Life {
                remaining: 21,
                ..LIFE
            }
            .renew_due(0)
        );
    }

    #[test]
    fn a_token_is_dead_at_its_end_or_when_spent() {
        assert!(LIFE.usable(999_999));
        assert!(!LIFE.usable(1_000_000));
        assert!(LIFE.expired(1_000_000));
        assert!(
            !Life {
                remaining: 0,
                ..LIFE
            }
            .usable(0)
        );
    }

    #[test]
    fn answers_say_what_is_left_and_when_to_renew() {
        assert_eq!(LIFE.answered(Some("40"), None).remaining, 40);
        assert_eq!(LIFE.answered(Some("400"), None).remaining, 100);
        for bad in ["", "-1", "4e1", " 4", "1234567890123456"] {
            assert_eq!(LIFE.answered(Some(bad), None), LIFE, "{bad:?}");
        }
        let renew = LIFE.answered(None, Some("1"));
        assert!(renew.renew_due(0));
        assert_eq!(LIFE.answered(None, Some("0")), LIFE);
    }

    #[test]
    fn the_clock_offset_is_the_median_of_the_last_five_samples() {
        assert_eq!(clock_offset(&[]), 0);
        let mut kept = Vec::new();
        for s in [9_000, 1, 2, 3, 4, 5] {
            kept = keep_sample(&kept, s);
        }
        assert_eq!(kept, vec![1, 2, 3, 4, 5]);
        assert_eq!(clock_offset(&kept), 3);
        assert_eq!(clock_offset(&[10, 20]), 15);
    }

    #[test]
    fn a_device_two_hours_fast_sees_an_expired_token_as_expired() {
        let server = http_date_ms("Thu, 01 Jan 1970 00:16:40 GMT").unwrap();
        assert_eq!(server, 1_000_000);
        let device = server + 2 * 3_600_000;
        let offset =
            clock_offset(&[clock_sample("Thu, 01 Jan 1970 00:16:40 GMT", device).unwrap()]);
        assert_eq!(offset, -2 * 3_600_000);
        assert!(LIFE.expired(device + offset));
        assert!(!LIFE.expired(device + offset - 1));
    }

    #[test]
    fn http_dates_read_as_the_web_reads_them() {
        assert_eq!(
            http_date_ms("Wed, 16 Dec 2026 15:27:07 GMT"),
            Some(1_797_434_827_000)
        );
        assert_eq!(
            http_date_ms("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777_000)
        );
        assert_eq!(
            http_date_ms("Tue, 29 Feb 2028 00:00:00 GMT"),
            Some(1_835_395_200_000)
        );
        for bad in [
            "",
            "yesterday",
            "Wed, 16 Dec 2026 15:27:07 UTC",
            "Wed, 16 Foo 2026 15:27:07 GMT",
            "Wed, 16 Dec 2026 25:27:07 GMT",
            "Wed, 6 Dec 2026 15:27:07 GMT",
            "Wed, 16 Dec 2026 15:27:07 GMT extra",
        ] {
            assert_eq!(http_date_ms(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_required_header_names_the_kind_and_the_least_work() {
        assert_eq!(
            required("general"),
            Some(Required {
                kind: Kind::General,
                min_work: None
            })
        );
        assert_eq!(
            required(" SignIn ; level=1048576"),
            Some(Required {
                kind: Kind::Signin,
                min_work: Some(1_048_576)
            })
        );
        assert_eq!(required("general; level=x").unwrap().min_work, None);
        assert_eq!(
            required("general; level=1234567890123456")
                .unwrap()
                .min_work,
            None
        );
        assert_eq!(required("page"), None);
        assert_eq!(required(""), None);
    }

    fn refused(r: Retry, carried: bool) -> (Retry, Step) {
        r.answered(429, Some("general"), Some("300"), carried)
    }

    #[test]
    fn an_answer_that_is_no_trust_refusal_goes_to_the_caller() {
        let r = Retry::new(Kind::General, true);
        for (status, header) in [
            (200, None),
            (429, None),
            (429, Some("page")),
            (403, Some("general")),
        ] {
            assert_eq!(
                r.answered(status, header, Some("3"), true).1,
                Step {
                    next: Next::Answer { wait_secs: None },
                    drop_token: false
                }
            );
        }
    }

    #[test]
    fn a_request_without_a_token_solves_once_and_sends_again() {
        let r = Retry::new(Kind::General, false);
        let (r, step) = refused(r, false);
        assert!(r.wanted);
        assert_eq!(step.next, Next::Send { after_ms: 0 });
        assert!(!step.drop_token);
        let (_, step) = refused(r, true);
        assert_eq!(
            step,
            Step {
                next: Next::Answer {
                    wait_secs: Some(300)
                },
                drop_token: true
            }
        );
    }

    #[test]
    fn a_refused_token_is_dropped_and_solved_again_after_two_four_and_eight_seconds() {
        let mut r = Retry::new(Kind::General, true);
        let mut waits = Vec::new();
        loop {
            let (next, step) = refused(r, true);
            assert!(step.drop_token);
            r = next;
            match step.next {
                Next::Send { after_ms } => waits.push(after_ms),
                Next::Answer { wait_secs } => {
                    assert_eq!(wait_secs, Some(300));
                    break;
                }
            }
        }
        assert_eq!(waits, vec![0, 2_000, 4_000, 8_000]);
    }

    #[test]
    fn a_refusal_without_a_wait_waits_five_minutes() {
        let r = Retry::new(Kind::General, true).declined();
        assert_eq!(
            r.answered(429, Some("general"), None, false).1.next,
            Next::Answer {
                wait_secs: Some(NO_TOKEN_WAIT_SECS)
            }
        );
    }

    #[test]
    fn a_declined_solve_hands_the_refusal_over() {
        let r = Retry::new(Kind::General, true).declined();
        assert!(r.was_declined());
        assert!(matches!(refused(r, false).1.next, Next::Answer { .. }));
    }

    #[test]
    fn a_level_hint_becomes_the_least_work_and_a_kind_hint_switches_once() {
        let r = Retry::new(Kind::General, true);
        let (r, step) = r.answered(429, Some("general; level=4096"), None, true);
        assert_eq!(r.min_work, Some(4_096));
        assert_eq!(step.next, Next::Send { after_ms: 0 });
        let (r, step) = r.answered(429, Some("signin"), None, true);
        assert_eq!(r.kind, Kind::Signin);
        assert_eq!(r.min_work, Some(4_096));
        assert_eq!(
            step,
            Step {
                next: Next::Send { after_ms: 0 },
                drop_token: false
            }
        );
        let (_, step) = r.answered(429, Some("general"), None, true);
        assert!(matches!(step.next, Next::Answer { .. }));
    }

    #[test]
    fn the_state_survives_its_number() {
        let mut r = Retry::new(Kind::Signin, false);
        for _ in 0..3 {
            r = refused(Retry::from_bits(r.bits(), r.min_work), true).0;
            assert_eq!(Retry::from_bits(r.bits(), r.min_work), r);
        }
        let r = r.declined();
        assert_eq!(
            Retry::from_bits(r.bits(), Some(9)),
            Retry {
                min_work: Some(9),
                ..r
            }
        );
    }

    #[test]
    fn who_solves_decides_for_general_tokens_and_the_sign_in_switch_for_sign_ins() {
        for (who, guest, account) in [
            ("both", true, true),
            ("guests", true, false),
            ("accounts", false, true),
            ("none", false, false),
            ("newer", true, true),
        ] {
            assert_eq!(wants(true, who, true, Kind::General, false), guest, "{who}");
            assert_eq!(
                wants(true, who, true, Kind::General, true),
                account,
                "{who}"
            );
            assert!(wants(true, who, true, Kind::Signin, false));
            assert!(!wants(true, who, false, Kind::Signin, true));
            assert!(!wants(false, who, true, Kind::General, false));
            assert!(!wants(false, who, true, Kind::Signin, false));
        }
    }

    #[test]
    fn the_trust_frame_is_json() {
        assert_eq!(
            trust_frame("t1.a.b"),
            r#"{"type":"trust","trust":"t1.a.b"}"#
        );
        assert_eq!(
            trust_frame("a\"\\\n"),
            r#"{"type":"trust","trust":"a\"\\\u000a"}"#
        );
    }

    #[test]
    fn a_socket_closed_for_its_token_solves_before_it_connects_again() {
        assert_eq!(reopen(CLOSE_TRUST, true), Reopen::Solve);
        assert_eq!(reopen(CLOSE_TRUST, false), Reopen::Slowly);
        assert_eq!(reopen(1006, true), Reopen::Usual);
        assert!(renews_on("trust_low"));
        assert!(!renews_on("reconnect"));
    }
}
