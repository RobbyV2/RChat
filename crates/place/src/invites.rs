//! Invite links of a server or a room: how long they last and how often they work, which of
//! your links the invite dialog reuses, when a link stops with its maker, pauses, custom codes
//! and where a link lands.

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Hosted,
    P2p,
}

/// A lifetime the dialog offers; `secs` `None` never ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lifetime {
    pub label: &'static str,
    pub secs: Option<u64>,
}

const HOUR: u64 = 3600;
const DAY: u64 = 24 * HOUR;

const fn life(label: &'static str, secs: Option<u64>) -> Lifetime {
    Lifetime { label, secs }
}

const HOSTED: [Lifetime; 7] = [
    life("30 minutes", Some(HOUR / 2)),
    life("1 hour", Some(HOUR)),
    life("6 hours", Some(6 * HOUR)),
    life("12 hours", Some(12 * HOUR)),
    life("1 day", Some(DAY)),
    life("7 days", Some(7 * DAY)),
    life("Never", None),
];

// A P2P code needs a member online for every join, so it lasts at most 30 days.
const P2P: [Lifetime; 7] = [
    life("30 minutes", Some(HOUR / 2)),
    life("1 hour", Some(HOUR)),
    life("6 hours", Some(6 * HOUR)),
    life("12 hours", Some(12 * HOUR)),
    life("1 day", Some(DAY)),
    life("7 days", Some(7 * DAY)),
    life("30 days", Some(30 * DAY)),
];

pub fn lifetimes(side: Side) -> &'static [Lifetime] {
    match side {
        Side::Hosted => &HOSTED,
        Side::P2p => &P2P,
    }
}

/// The lifetime a new link takes: 7 days.
pub const DEFAULT_LIFETIME: usize = 5;

/// How often a link works; `None` has no limit.
pub const USES: [Option<u32>; 7] = [
    None,
    Some(1),
    Some(5),
    Some(10),
    Some(25),
    Some(50),
    Some(100),
];

/// Where a link's maker stands in the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MakerState {
    Member {
        may_invite: bool,
    },
    Gone,
    /// The server link, and links made by staff or by an account no longer known.
    NotNamed,
}

/// Why a link doesn't work for now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    MakerLeft,
    MakerCantInvite,
}

pub fn stopped(m: MakerState) -> Option<Stop> {
    match m {
        MakerState::Member { may_invite: true } | MakerState::NotNamed => None,
        MakerState::Member { may_invite: false } => Some(Stop::MakerCantInvite),
        MakerState::Gone => Some(Stop::MakerLeft),
    }
}

/// One of your links, as the dialog weighs it. `channel` is the landing's id as text (a hosted
/// channel number or a P2P channel id).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Own {
    pub id: i64,
    pub expires_at: Option<i64>,
    pub max_uses: Option<i64>,
    pub uses: i64,
    pub channel: Option<String>,
    #[serde(default)]
    pub guests_only: bool,
    pub live: bool,
}

/// The link the dialog shows again instead of making one: the newest live link of yours for the
/// same landing, not for guests only, without a use limit, and with at least an hour left or no
/// end. `now` and the ends are in seconds.
pub fn reusable<'a>(rows: &'a [Own], channel: Option<&str>, now: i64) -> Option<&'a Own> {
    rows.iter()
        .filter(|r| {
            r.live
                && !r.guests_only
                && r.max_uses.is_none()
                && r.channel.as_deref() == channel
                && r.expires_at.is_none_or(|e| e - now >= HOUR as i64)
        })
        .max_by_key(|r| r.id)
}

/// How long managers pause invites: 1, 6 or 24 hours, or until they resume them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PauseFor {
    Hours(u8),
    UntilResumed,
}

pub const PAUSE_HOURS: [u8; 3] = [1, 6, 24];

/// Hours that are not one of `PAUSE_HOURS`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoChoice;

/// When a pause asked for at `now` ends, in seconds; `None` lasts until resumed.
pub fn pause_until(p: PauseFor, now: i64) -> Result<Option<i64>, NoChoice> {
    match p {
        PauseFor::UntilResumed => Ok(None),
        PauseFor::Hours(h) if PAUSE_HOURS.contains(&h) => Ok(Some(now + i64::from(h) * 3600)),
        PauseFor::Hours(_) => Err(NoChoice),
    }
}

/// Whether invites are paused at `now`.
pub fn paused(at: Option<i64>, until: Option<i64>, now: i64) -> bool {
    at.is_some() && until.is_none_or(|u| now < u)
}

/// Why a custom code is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeWhy {
    Short,
    Long,
    Chars,
    Dashes,
    Reserved,
}

impl CodeWhy {
    pub fn as_str(self) -> &'static str {
        match self {
            CodeWhy::Short => "short",
            CodeWhy::Long => "long",
            CodeWhy::Chars => "chars",
            CodeWhy::Dashes => "dashes",
            CodeWhy::Reserved => "reserved",
        }
    }

    /// The refusal as plain ASCII.
    pub fn text(self) -> &'static str {
        match self {
            CodeWhy::Short => "A custom code takes at least 3 characters",
            CodeWhy::Long => "A custom code takes at most 32 characters",
            CodeWhy::Chars => "Use only letters, digits and dashes",
            CodeWhy::Dashes => "Dashes go only between letters or digits",
            CodeWhy::Reserved => "That code is reserved",
        }
    }
}

pub const CODE_MIN: usize = 3;
pub const CODE_MAX: usize = 32;

/// Words no server takes as its code.
pub const RESERVED: [&str; 13] = [
    "admin", "api", "docs", "help", "i", "invite", "invites", "login", "p", "rchat", "s",
    "settings", "support",
];

/// A custom code as servers keep it: trimmed and lowercase, 3 to 32 of a-z, 0-9 and `-`, with
/// no dash at either end or two in a row, and no reserved word.
pub fn custom_code(raw: &str) -> Result<String, CodeWhy> {
    let code = raw.trim().to_lowercase();
    let n = code.chars().count();
    if !code
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(CodeWhy::Chars);
    }
    if n < CODE_MIN {
        return Err(CodeWhy::Short);
    }
    if n > CODE_MAX {
        return Err(CodeWhy::Long);
    }
    if code.starts_with('-') || code.ends_with('-') || code.contains("--") {
        return Err(CodeWhy::Dashes);
    }
    if RESERVED.contains(&code.as_str()) {
        return Err(CodeWhy::Reserved);
    }
    Ok(code)
}

/// Where a link opens after joining.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Landing<'a> {
    Channel(&'a str),
    Default,
}

/// The link's channel when a new member sees it, else the server's default landing.
pub fn landing(link_channel: Option<&str>, viewable_by_new_member: bool) -> Landing<'_> {
    match link_channel {
        Some(ch) if viewable_by_new_member => Landing::Channel(ch),
        _ => Landing::Default,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CASES: &str = include_str!("../../../assets/invite_cases.json");

    fn side(v: &serde_json::Value) -> Side {
        match v.as_str().expect("side") {
            "hosted" => Side::Hosted,
            "p2p" => Side::P2p,
            other => panic!("side {other}"),
        }
    }

    fn opt(v: &serde_json::Value) -> Option<i64> {
        v.as_i64()
    }

    #[test]
    fn the_cases_hold() {
        let c: serde_json::Value = serde_json::from_str(CASES).expect("cases");
        for l in c["lifetimes"].as_array().expect("lifetimes") {
            let got: Vec<(String, Option<u64>)> = lifetimes(side(&l["side"]))
                .iter()
                .map(|x| (x.label.to_string(), x.secs))
                .collect();
            let want: Vec<(String, Option<u64>)> = l["choices"]
                .as_array()
                .expect("choices")
                .iter()
                .map(|x| {
                    (
                        x["label"].as_str().expect("label").to_string(),
                        x["secs"].as_u64(),
                    )
                })
                .collect();
            assert_eq!(got, want, "{l}");
        }
        assert_eq!(
            c["default_lifetime"].as_u64(),
            Some(DEFAULT_LIFETIME as u64)
        );
        let uses: Vec<Option<u32>> = c["uses"]
            .as_array()
            .expect("uses")
            .iter()
            .map(|u| u.as_u64().map(|n| n as u32))
            .collect();
        assert_eq!(uses, USES.to_vec());
        for s in c["stopped"].as_array().expect("stopped") {
            let m = match s["maker"].as_str().expect("maker") {
                "member" => MakerState::Member {
                    may_invite: s["may_invite"].as_bool().expect("may_invite"),
                },
                "gone" => MakerState::Gone,
                "not_named" => MakerState::NotNamed,
                other => panic!("maker {other}"),
            };
            let want = match s["stop"].as_str() {
                Some("maker_left") => Some(Stop::MakerLeft),
                Some("maker_cant_invite") => Some(Stop::MakerCantInvite),
                None => None,
                Some(other) => panic!("stop {other}"),
            };
            assert_eq!(stopped(m), want, "{s}");
        }
        for r in c["reusable"].as_array().expect("reusable") {
            let rows: Vec<Own> = serde_json::from_value(r["rows"].clone()).expect("rows");
            let got = reusable(
                &rows,
                r["channel"].as_str(),
                r["now"].as_i64().expect("now"),
            );
            assert_eq!(got.map(|o| o.id), opt(&r["id"]), "{r}");
        }
        for p in c["pause_until"].as_array().expect("pause_until") {
            let for_ = match p["hours"].as_u64() {
                Some(h) => PauseFor::Hours(h as u8),
                None => PauseFor::UntilResumed,
            };
            let got = pause_until(for_, p["now"].as_i64().expect("now"));
            match p.get("refused") {
                Some(_) => assert!(got.is_err(), "{p}"),
                None => assert_eq!(got, Ok(opt(&p["until"])), "{p}"),
            }
        }
        for p in c["paused"].as_array().expect("paused") {
            assert_eq!(
                paused(
                    opt(&p["at"]),
                    opt(&p["until"]),
                    p["now"].as_i64().expect("now")
                ),
                p["paused"].as_bool().expect("paused"),
                "{p}"
            );
        }
        for k in c["custom_code"].as_array().expect("custom_code") {
            let got = custom_code(k["raw"].as_str().expect("raw"));
            match k["code"].as_str() {
                Some(code) => assert_eq!(got, Ok(code.to_string()), "{k}"),
                None => assert_eq!(
                    got.map_err(CodeWhy::as_str),
                    Err(k["why"].as_str().expect("why")),
                    "{k}"
                ),
            }
        }
        for l in c["landing"].as_array().expect("landing") {
            let got = landing(
                l["channel"].as_str(),
                l["viewable"].as_bool().expect("viewable"),
            );
            let want = match l["lands"].as_str() {
                Some(ch) => Landing::Channel(ch),
                None => Landing::Default,
            };
            assert_eq!(got, want, "{l}");
        }
    }
}
