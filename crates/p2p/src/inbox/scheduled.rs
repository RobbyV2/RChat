//! Device schedule. Rows can be sealed, but the next wakeup and claim remain indexable.
use crate::proto::{
    bytes::{bytes_of, trim},
    content::{self, is_attachment, is_event_id},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct Target<'a> {
    room: &'a str,
    ch: Option<&'a str>,
    thread: Option<&'a str>,
}

pub fn target(key: &str) -> Option<Target<'_>> {
    fn part(s: &str) -> bool {
        !s.is_empty()
            && !s
                .chars()
                .any(|c| matches!(c, '#' | '/') || trim(c.encode_utf8(&mut [0; 4])).is_empty())
    }
    let (place, thread) = key
        .split_once('#')
        .map_or((key, None), |(p, t)| (p, Some(t)));
    let (room, ch) = place
        .split_once('/')
        .map_or((place, None), |(r, c)| (r, Some(c)));
    (part(room) && ch.is_none_or(part) && thread.is_none_or(part)).then_some(Target {
        room,
        ch,
        thread,
    })
}

fn valid_body(body: &str) -> bool {
    body.chars().count() <= content::BODY
        && content::size_of(&json!({"body":body})).is_some_and(|size| size <= content::CONTENT)
}

fn has_content(row: &Value) -> bool {
    ["att", "emb"]
        .iter()
        .any(|key| row[*key].as_array().is_some_and(|list| !list.is_empty()))
}

/// The host parses rich embeds with the composer codec before the schedule sees them.
/// A malformed or partial attachment list must never be silently sent as text.
pub fn read(raw: &Value) -> Option<Value> {
    let id = raw["id"].as_str()?;
    bytes_of::<16>(id)?;
    let key = raw["key"].as_str()?;
    target(key)?;
    let body = raw["body"].as_str()?;
    if !valid_body(body) || (trim(body).is_empty() && !has_content(raw)) {
        return None;
    }
    let state = raw["state"].as_str()?;
    if !matches!(state, "waiting" | "sending" | "failed" | "missed") {
        return None;
    }
    let mut row = json!({"id":id,"key":key,"body":body,"state":state});
    for field in ["at", "next", "created"] {
        raw[field].as_f64()?;
        row[field] = raw[field].clone();
    }
    for field in ["claim", "error", "claimedAt"] {
        if let Some(v) = raw.get(field) {
            if field == "claimedAt" {
                v.as_f64()?;
            } else {
                v.as_str()?;
            }
            row[field] = v.clone()
        }
    }
    if let Some(reply) = raw.get("reply") {
        if !is_event_id(reply) {
            return None;
        }
        row["reply"] = reply.clone();
        if raw["quiet"] == true {
            row["quiet"] = true.into()
        }
    }
    if let Some(att) = raw.get("att") {
        let files = att.as_array()?;
        if files.len() > content::ATT || !files.iter().all(is_attachment) {
            return None;
        }
        if !files.is_empty() {
            row["att"] = att.clone()
        }
    }
    if let Some(emb) = raw.get("emb")
        && !emb.as_array()?.is_empty()
    {
        row["emb"] = emb.clone()
    }
    Some(row)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase", tag = "op")]
pub enum Action {
    Edit {
        body: String,
    },
    RemoveReply,
    Reschedule {
        at: f64,
    },
    Missed,
    Claim {
        claim: String,
        now: f64,
        forced: bool,
    },
    Refused {
        forced: bool,
        now: f64,
        error: String,
        wait_ms: Option<f64>,
        max_ms: f64,
        note: String,
        slow_error: String,
    },
}

fn clear_claim(row: &mut Value) {
    if let Some(item) = row.as_object_mut() {
        item.remove("claim");
        item.remove("claimedAt");
    }
}

/// Refusal receives the row before claiming so a failed "Send now" keeps the original
/// retry time. Recovery after an interrupted send always leaves a manual decision.
pub fn change(mut row: Value, action: Action) -> Option<Value> {
    if row["state"] == "sending" && !matches!(action, Action::Missed) {
        return None;
    }
    match action {
        Action::Edit { body } => {
            if !valid_body(&body) || (trim(&body).is_empty() && !has_content(&row)) {
                return None;
            }
            row["body"] = body.into();
        }
        Action::RemoveReply => {
            let obj = row.as_object_mut()?;
            obj.remove("reply");
            obj.remove("quiet");
        }
        Action::Reschedule { at } => {
            clear_claim(&mut row);
            row.as_object_mut()?.remove("error");
            row["at"] = at.into();
            row["next"] = at.into();
            row["state"] = "waiting".into();
        }
        Action::Missed => {
            clear_claim(&mut row);
            row["state"] = "missed".into()
        }
        Action::Claim { claim, now, forced } => {
            if !forced && (row["state"] != "waiting" || row["next"].as_f64()? > now) {
                return None;
            }
            row["state"] = "sending".into();
            row["claim"] = claim.into();
            row["claimedAt"] = now.into();
        }
        Action::Refused {
            forced,
            now,
            error,
            wait_ms,
            max_ms,
            note,
            slow_error,
        } => {
            clear_claim(&mut row);
            if forced && row["state"] == "waiting" {
                return Some(row);
            }
            if let Some(wait) = wait_ms
                && now + wait <= row["at"].as_f64()? + max_ms
            {
                row["state"] = "waiting".into();
                row["next"] = (now + wait).into();
                row["error"] = note.into();
            } else {
                row["state"] = "failed".into();
                row["error"] = if wait_ms.is_some() { slow_error } else { error }.into()
            }
        }
    }
    Some(row)
}

pub fn wake(rows: &[(String, f64)], now: f64) -> Option<f64> {
    rows.iter()
        .filter_map(|(state, time)| (state == "waiting").then_some(*time))
        .min_by(f64::total_cmp)
        .map(|at| (at - now).clamp(0., i32::MAX as f64))
}

pub fn due(state: &str, next: f64, now: f64, max_late: f64) -> Option<&'static str> {
    if state != "waiting" || next > now {
        return None;
    }
    Some(if next < now - max_late {
        "missed"
    } else {
        "send"
    })
}

pub fn split(mut row: Value) -> Option<(Value, Value)> {
    let mut payload = json!({});
    for key in ["body", "reply", "quiet", "att", "emb"] {
        if let Some(v) = row.as_object_mut()?.remove(key) {
            payload[key] = v
        }
    }
    Some((row, payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encrypted_rows_keep_the_index_and_claim_but_no_text_or_reply() {
        assert!(target("room/ch#thread").is_some());
        assert!(target("room/ch#root/extra").is_none());
        assert!(target("room\u{feff}/ch").is_none());
        let row = json!({"state":"waiting","next":10,"body":"secret","reply":"ref","quiet":true});
        let sending = change(
            row,
            Action::Claim {
                now: 12.,
                claim: "token".into(),
                forced: false,
            },
        )
        .unwrap();
        let (metadata, inner) = split(sending.clone()).unwrap();
        assert_eq!(metadata["claim"], "token");
        assert!(metadata.get("body").is_none());
        assert_eq!(inner, json!({"body":"secret","reply":"ref","quiet":true}));
        assert!(change(sending.clone(), Action::RemoveReply).is_none());
        assert!(
            change(sending, Action::Missed)
                .unwrap()
                .get("claim")
                .is_none()
        );
        assert_eq!(due("waiting", 10., 20., 10.), Some("send"));
        assert_eq!(due("waiting", 10., 21., 10.), Some("missed"));
    }
}
