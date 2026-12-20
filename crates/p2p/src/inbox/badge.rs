//! Account badge state after the host verifies a binding with the issuer.
use crate::proto::keys::is_key_id;
use serde::{Deserialize, Serialize};
use serde_json::{Value, from_value};

#[derive(Serialize, Deserialize)]
pub struct Binding {
    pub token: String,
    pub sub: String,
    pub iss: String,
    pub iat: i64,
    pub exp: i64,
    pub checked: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tried: Option<i64>,
}

#[derive(Serialize, Deserialize)]
pub struct Waiting {
    pub token: String,
    pub tried: i64,
}

#[derive(Serialize, Deserialize)]
pub struct Slot {
    pub ik: String,
    pub ok: Option<Binding>,
    pub todo: Option<Waiting>,
}

#[derive(Deserialize)]
pub struct Claims {
    pub sub: String,
    pub iss: String,
    pub iat: i64,
    pub exp: i64,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Verdict {
    Ok { claims: Claims },
    Unreachable,
    Expired,
    Bad,
}

impl Slot {
    /// Open each half independently. A broken newer token does not discard valid proof.
    pub fn parse(mut raw: Value) -> Option<Self> {
        if !is_key_id(&raw["ik"]) {
            return None;
        }
        let ik = raw["ik"].as_str()?.to_owned();
        let ok = from_value(raw["ok"].take()).ok();
        let todo = from_value(raw["todo"].take()).ok();
        (ok.is_some() || todo.is_some()).then_some(Self { ik, ok, todo })
    }

    pub fn apply(mut self, token: String, v: Verdict, now: i64) -> Self {
        let held = self.ok.as_ref().is_some_and(|b| b.token == token);
        if self.todo.as_ref().is_some_and(|t| t.token == token) {
            self.todo = None
        }
        match v {
            Verdict::Ok { claims } => {
                if held || self.ok.as_ref().is_none_or(|b| b.iat <= claims.iat) {
                    self.ok = Some(Binding {
                        token,
                        sub: claims.sub,
                        iss: claims.iss,
                        iat: claims.iat,
                        exp: claims.exp,
                        checked: now,
                        tried: None,
                    });
                }
            }
            Verdict::Unreachable => {
                if let Some(b) = self.ok.as_mut().filter(|_| held) {
                    b.tried = Some(now)
                } else {
                    self.todo = Some(Waiting { token, tried: now })
                }
            }
            Verdict::Bad if held => self.ok = None,
            Verdict::Bad | Verdict::Expired => {}
        }
        self
    }
}

pub fn state(exp: Option<f64>, waiting: bool, now: f64) -> Option<&'static str> {
    if exp.is_some_and(|t| t * 1000. > now) {
        Some("confirmed")
    } else if waiting {
        Some("unchecked")
    } else {
        exp.map(|_| "expired")
    }
}

#[derive(Deserialize)]
pub struct Contact {
    ik: String,
    state: String,
    #[serde(default)]
    ignored: bool,
    added: i64,
    sub: Option<String>,
}

pub fn twin<'a>(contacts: &'a [Contact], ik: &str, sub: &str) -> Option<&'a str> {
    let me = contacts.iter().find(|c| c.ik == ik)?;
    let sub = sub.to_lowercase();
    contacts
        .iter()
        .find(|c| {
            c.ik != ik
                && c.state != "blocked"
                && !c.ignored
                && (c.added, &c.ik) < (me.added, &me.ik)
                && c.sub.as_ref().is_some_and(|s| s.to_lowercase() == sub)
        })
        .map(|c| c.ik.as_str())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Policy {
    stale_ms: f64,
    retry_ms: f64,
    keep_expired_ms: f64,
}

impl Policy {
    fn stale(&self, b: &Binding, now: f64) -> bool {
        b.exp as f64 * 1000. > now
            && now - b.checked as f64 > self.stale_ms
            && now - b.tried.unwrap_or_default() as f64 > self.retry_ms
    }

    /// An offered token or a periodic refresh may trigger a check, warning or expiry.
    pub fn action(&self, slot: &Slot, now: f64, offer: Option<&str>) -> Option<&'static str> {
        if let Some(token) = offer {
            if slot
                .ok
                .as_ref()
                .is_some_and(|b| b.token == token && !self.stale(b, now))
            {
                return Some("warn");
            }
            if slot
                .todo
                .as_ref()
                .is_some_and(|t| t.token == token && now - (t.tried as f64) < self.retry_ms)
            {
                return None;
            }
            return Some("check");
        }
        if slot
            .todo
            .as_ref()
            .is_some_and(|t| now - t.tried as f64 >= self.retry_ms)
        {
            return Some("todo");
        }
        let b = slot.ok.as_ref()?;
        if self.stale(b, now) {
            return Some("recheck");
        }
        (slot.todo.is_none() && now - b.exp as f64 * 1000. > self.keep_expired_ms)
            .then_some("forget")
    }
}

pub fn own_action(
    b: &Value,
    ik: &str,
    sub: Option<&str>,
    now: f64,
    refresh_ms: f64,
) -> Option<&'static str> {
    if b["on"] != true {
        return None;
    }
    if let Some(s) = sub.filter(|s| !s.is_empty())
        && b["sub"]
            .as_str()
            .is_none_or(|name| name.to_lowercase() != s.to_lowercase())
    {
        return Some("disable");
    }
    (b["token"].is_null()
        || b["ik"] != ik
        || now - b["at"].as_f64().unwrap_or_default() >= refresh_ms
        || b["exp"].as_f64().unwrap_or_default() * 1000. <= now)
        .then_some("refresh")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn older_issuer_responses_and_failed_fetches_keep_the_current_binding() {
        let slot = Slot {
            ik: "a".into(),
            ok: None,
            todo: None,
        };
        let success = |iat| Verdict::Ok {
            claims: Claims {
                iat,
                exp: 100,
                iss: "a".into(),
                sub: "user".into(),
            },
        };
        let slot = slot
            .apply("new".into(), success(10), 11)
            .apply("old".into(), success(1), 12)
            .apply("new".into(), Verdict::Unreachable, 14);
        let b = slot.ok.unwrap();
        assert_eq!(
            (b.token.as_str(), b.checked, b.tried),
            ("new", 11, Some(14))
        );
        assert_eq!(
            own_action(
                &json!({"on":true,"sub":"User"}),
                "a",
                Some("other"),
                0.,
                10.
            ),
            Some("disable")
        );
    }
}
