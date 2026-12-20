//! Signaling for direct calls and voice channels. Keep only understood fields
//! before passing a negotiation to WebRTC. Unknown operations cost no strike.
use crate::{
    bytes::bytes_of,
    canonical::int_at_least,
    content::{is_call_id, is_event_id, is_short_id},
    keys::is_key_id,
    parse::{Parsed, Read, Strike},
    registers::is_guest_id,
};
use serde_json::{Value, json};

pub const CALL_OPS: &[&str] = &["ring", "accept", "decline", "end", "busy", "taken"];
pub const SDP_MAX: usize = 100_000;
pub const CANDIDATE_MAX: usize = 2048;

// Relay hosts a hoster or caller declares for one file or call, so the other side can ask its
// user before connecting through a relay it doesn't know. Only the host goes here, never a
// port, a username or a credential.
pub const RELAY_HOSTS_MAX: usize = 4;
const RELAY_HOST_MAX: usize = 253;

// A DNS name in ASCII (IDN names in punycode), an IPv4 address or a bracketed IPv6 address,
// lowercased. A name whose last label is all digits must be a dotted-quad IPv4 address, as in
// the client's check.
pub fn relay_host(host: &str) -> Option<String> {
    let host = host.to_ascii_lowercase();
    if host.is_empty() || host.len() > RELAY_HOST_MAX {
        return None;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        return inner.parse::<std::net::Ipv6Addr>().is_ok().then_some(host);
    }
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    };
    if !host.split('.').all(label) {
        return None;
    }
    let numeric = host
        .rsplit('.')
        .next()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()));
    let quad = host.split('.').count() == 4 && host.parse::<std::net::Ipv4Addr>().is_ok();
    (!numeric || quad).then_some(host)
}

// Up to RELAY_HOSTS_MAX distinct valid hosts; anything else is refused.
pub fn relay_hosts(hosts: Vec<String>) -> Result<Vec<String>, String> {
    if hosts.len() > RELAY_HOSTS_MAX {
        return Err("Too many relays".to_string());
    }
    let mut out: Vec<String> = Vec::new();
    for host in hosts {
        let host = relay_host(&host).ok_or_else(|| "Invalid relay host".to_string())?;
        if !out.contains(&host) {
            out.push(host);
        }
    }
    Ok(out)
}

fn pick(x: &Value, fields: &[&str]) -> Value {
    Value::Object(
        fields
            .iter()
            .filter_map(|&k| x.get(k).map(|v| (k.to_owned(), v.clone())))
            .collect(),
    )
}

fn hex(x: &Value, min: usize, max: usize) -> bool {
    x.as_str().is_some_and(|s| {
        (min..=max).contains(&s.len())
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

fn short(x: &Value, max: usize) -> bool {
    x.as_str().is_some_and(|s| s.encode_utf16().count() <= max)
}

fn key_number(x: &Value) -> bool {
    int_at_least(x, 0).is_some_and(|n| n < (1 << 30))
}

fn valid_sig(x: &Value) -> bool {
    x.as_str().and_then(bytes_of::<64>).is_some()
}

/// Signaling accepts only bounded descriptions, candidates, session IDs and
/// source names. A missing source is distinct from an explicitly idle one.
pub fn payload(x: &Value) -> Option<Value> {
    x.as_object()?;
    let flags = ["muted", "cam", "screen", "restart"];
    if flags
        .iter()
        .any(|&k| x.get(k).is_some_and(|v| !v.is_boolean()))
    {
        return None;
    }
    let mut out = pick(x, &flags);
    if let Some(d) = x.get("description") {
        if !matches!(
            d["type"].as_str()?,
            "offer" | "answer" | "pranswer" | "rollback"
        ) || d.get("sdp").is_some_and(|v| !short(v, SDP_MAX))
        {
            return None;
        }
        out["description"] = pick(d, &["type", "sdp"]);
    }
    if let Some(c) = x.get("candidate") {
        if !short(&c["candidate"], CANDIDATE_MAX)
            || !c["sdpMid"].is_null() && !short(&c["sdpMid"], 64)
            || !c["usernameFragment"].is_null() && !short(&c["usernameFragment"], 256)
            || !c["sdpMLineIndex"].is_null() && int_at_least(&c["sdpMLineIndex"], 0)? >= 64
        {
            return None;
        }
        out["candidate"] = pick(
            c,
            &["candidate", "sdpMid", "sdpMLineIndex", "usernameFragment"],
        );
    }
    for (key, min, max) in [("sid", 1, 32), ("rsid", 1, 32), ("preview", 16, 16)] {
        if let Some(id) = x.get(key) {
            if !hex(id, min, max) {
                return None;
            }
            out[key] = id.clone();
        }
    }
    for key in ["sources", "watch"] {
        if let Some(sources) = x.get(key) {
            for name in ["camera", "screen"] {
                let id = sources.get(name)?;
                if !id.is_null() && !hex(id, 16, 16) {
                    return None;
                }
            }
            out[key] = pick(sources, &["camera", "screen"]);
        }
    }
    if let Some(fk) = x.get("fk") {
        let k = fk["k"].as_str()?;
        if !key_number(&fk["id"])
            || k.len() != 43
            || !k
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return None;
        }
        out["fk"] = pick(fk, &["id", "k"]);
    }
    Some(out)
}

fn require(ok: bool, field: &'static str) -> Result<(), Strike> {
    ok.then_some(()).ok_or_else(|| Strike::malformed(field))
}

fn relays(x: &Value) -> Result<Vec<String>, Strike> {
    if x.is_null() {
        return Ok(vec![]);
    }
    let malformed = || Strike::malformed("relays");
    let values = x.as_array().ok_or_else(malformed)?;
    if values.len() > RELAY_HOSTS_MAX {
        return Err(malformed());
    }
    let mut out = Vec::new();
    for v in values {
        let host = relay_host(v.as_str().ok_or_else(malformed)?).ok_or_else(malformed)?;
        // Match the browser's URL hostname spelling, also for mapped IPv4.
        let host = if host.starts_with('[') {
            url::Host::parse(&host)
                .map_err(|_| malformed())?
                .to_string()
        } else {
            host
        };
        if !out.contains(&host) {
            out.push(host);
        }
    }
    Ok(out)
}

fn call(x: &Value) -> Parsed<Value> {
    require(is_call_id(&x["id"]), "id")?;
    require(is_event_id(&x["room"]), "room")?;
    require(short(&x["op"], 32), "op")?;
    let op = x["op"].as_str().unwrap_or_default();
    if !CALL_OPS.contains(&op) {
        return Ok(Read::Newer);
    }
    let mut out = pick(x, &["t", "op", "id", "room"]);
    if op == "ring" {
        require(x["video"].is_boolean(), "video")?;
        out["video"] = x["video"].clone();
    }
    if matches!(op, "ring" | "accept")
        && let Some(v) = x.get("relays")
    {
        out["relays"] = json!(relays(v)?);
    }
    Ok(Read::Known(out))
}

fn rtc(x: &Value, direct: bool) -> Parsed<Value> {
    require(is_key_id(&x["to"]), "to")?;
    let target = &x["target"];
    require(is_event_id(&target["p2pRoom"]), "target")?;
    let mut out = pick(x, &["t", "to"]);
    out["target"] = pick(target, &["p2pRoom"]);
    if direct {
        require(is_call_id(&x["call"]), "call")?;
        out["call"] = x["call"].clone();
    } else {
        require(is_short_id(&target["ch"]), "target")?;
        out["target"]["ch"] = target["ch"].clone();
    }
    out["payload"] = payload(&x["payload"]).ok_or_else(|| Strike::malformed("payload"))?;
    Ok(Read::Known(out))
}

/// These extensions have their own signatures. A malformed extension is
/// absent. A well-formed one is still authenticated before it can affect a seat.
pub fn signed_part(kind: &str, x: &Value) -> Option<Value> {
    if !valid_sig(&x["sig"]) {
        return None;
    }
    let mut out = pick(x, &["sig"]);
    match kind {
        "aud" | "vid" => {
            let fields = if kind == "aud" {
                ["m", "d"]
            } else {
                ["c", "s"]
            };
            for key in fields {
                if let Some(value) = x.get(key)
                    && value.as_bool()?
                {
                    out[key] = true.into();
                }
            }
        }
        "sfu" => {
            let host = x["host"].as_str()?;
            if !(1..=255).contains(&host.len())
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b".:[]-".contains(&b))
            {
                return None;
            }
            if x.get("rid").is_some_and(|id| !is_event_id(id))
                || x.get("sid")
                    .is_some_and(|sid| int_at_least(sid, 1).is_none())
            {
                return None;
            }
            out = pick(x, &["sig", "host", "sid", "rid"]);
        }
        _ => return None,
    }
    Some(out)
}

fn voice(x: &Value, mut out: Value) -> Parsed<Value> {
    let on = x["on"] == true;
    if let Some(video) = x.get("video") {
        require(video.is_boolean(), "video")?;
        if video == true {
            out["video"] = true.into();
        }
    }
    let hosts = relays(&x["relays"])?;
    if !hosts.is_empty() {
        out["relays"] = json!(hosts);
    }
    if let Some(ik) = x.get("ik") {
        require(is_key_id(ik), "ik")?;
        out["ik"] = ik.clone();
    }
    require(is_key_id(&x["dk"]), "dk")?;
    require(valid_sig(&x["sig"]), "sig")?;
    out["dk"] = x["dk"].clone();
    out["sig"] = x["sig"].clone();
    for key in ["aud", "vid", "sfu"] {
        if (on || key == "aud")
            && let Some(part) = signed_part(key, &x[key])
        {
            out[key] = part;
        }
    }
    let seat = &x["seat"];
    if on
        && valid_sig(&seat["sig"])
        && let Some(joined) = int_at_least(&seat["joined"], 0)
        && Some(joined) <= int_at_least(&x["n"], 0)
    {
        out["seat"] = pick(seat, &["joined", "sig"]);
    }
    Ok(Read::Known(out))
}

/// The expected frame type comes from the session's dispatch table. RTC
/// guest routing is checked separately by the member or bridge that owns it.
pub fn read(kind: &'static str, x: &Value) -> Parsed<Value> {
    require(x.is_object(), kind)?;
    require(x["t"] == kind, "t")?;
    match kind {
        "call" => return call(x),
        "rtc" | "gvrtc" => return rtc(x, kind == "rtc"),
        "gvoice" | "gvkey" | "gvguest" | "gvrefuse" => {}
        _ => return Ok(Read::Newer),
    }
    require(is_event_id(&x["room"]), "room")?;
    require(is_short_id(&x["ch"]), "ch")?;
    let mut out = pick(x, &["t", "room", "ch"]);
    match kind {
        "gvkey" => {
            require(key_number(&x["id"]), "id")?;
            require(is_event_id(&x["k"]), "k")?;
            out["id"] = x["id"].clone();
            out["k"] = x["k"].clone();
        }
        "gvrefuse" => {
            require(x["relays"].is_array(), "relays")?;
            out["relays"] = json!(relays(&x["relays"])?);
        }
        _ => {
            if kind == "gvguest" {
                require(is_guest_id(x.get("g")), "g")?;
                out["g"] = x["g"].clone();
            }
            require(x["on"].is_boolean(), "on")?;
            require(int_at_least(&x["n"], 0).is_some(), "n")?;
            out["on"] = x["on"].clone();
            out["n"] = x["n"].clone();
            if kind == "gvoice" {
                return voice(x, out);
            }
            if let Some(h) = x.get("h") {
                require(h.is_boolean(), "h")?;
                if h == true {
                    out["h"] = true.into();
                }
            }
        }
    }
    Ok(Read::Known(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bytes::b64u;

    #[test]
    fn recorded_session_signals_and_field_names() {
        let fixture: Value =
            serde_json::from_str(include_str!("../../../assets/p2p/signal.json")).unwrap();
        assert_eq!(fixture["ops"], json!(CALL_OPS));
        assert_eq!(fixture["sdp_max"], SDP_MAX);
        assert_eq!(fixture["candidate_max"], CANDIDATE_MAX);
        for case in fixture["payloads"].as_array().unwrap() {
            let x = match case["name"].as_str().unwrap() {
                "sdp at its limit" => {
                    json!({"description":{"type":"offer","sdp":"x".repeat(SDP_MAX)}})
                }
                "sdp past its limit" => {
                    json!({"description":{"type":"offer","sdp":"x".repeat(SDP_MAX+1)}})
                }
                "a candidate past its limit" => {
                    json!({"candidate":{"candidate":"x".repeat(CANDIDATE_MAX+1)}})
                }
                _ => case["x"].clone(),
            };
            let expected = if case["read"] == "taken" {
                x.clone()
            } else {
                case["read"].clone()
            };
            assert_eq!(
                payload(&x).unwrap_or(Value::Null),
                expected,
                "{}",
                case["name"]
            );
        }
        for key in ["call", "rtc"] {
            for case in fixture[key].as_array().unwrap() {
                let actual = match read(key, &case["x"]) {
                    Ok(Read::Known(value)) => json!({"v":value}),
                    Ok(Read::Newer) => json!({"unknown":true}),
                    Err(s) => json!({"strike":{"kind":s.kind().name(),"what":s.what()}}),
                };
                assert_eq!(actual, case["read"], "{}", case["name"]);
            }
        }
    }

    #[test]
    fn malformed_separately_signed_voice_parts_do_not_dismiss_the_seat() {
        let sig = b64u(&[0; 64]);
        let mut voice = json!({"t":"gvoice","room":b64u(&[3;32]),"ch":b64u(&[4;8]),
           "dk":crate::keys::KeyPair::from_seed([1;32]).id(),"on":true,"n":42,"sig":sig,
           "aud":{"m":true,"d":false,"sig":sig},"seat":{"joined":43,"sig":sig},
           "vid":{"s":5,"sig":sig},"sfu":{"host":"bad host","sig":sig},
           "relays":["[2001:db8:0::1]","[2001:db8::1]"]});
        let parsed = read("gvoice", &voice).unwrap().known().unwrap();
        for key in ["seat", "vid", "sfu"] {
            assert!(parsed.get(key).is_none());
        }
        assert_eq!(parsed["aud"], json!({"m":true,"sig":sig}));
        assert_eq!(parsed["relays"], json!(["[2001:db8::1]"]));
        voice["seat"]["joined"] = 42.into();
        assert_eq!(
            read("gvoice", &voice).unwrap().known().unwrap()["seat"],
            voice["seat"]
        );
        voice["on"] = false.into();
        assert!(
            read("gvoice", &voice)
                .unwrap()
                .known()
                .unwrap()
                .get("seat")
                .is_none()
        );
        voice["n"] = (-1).into();
        assert_eq!(read("gvoice", &voice), Err(Strike::malformed("n")));
    }
}
