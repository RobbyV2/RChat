//! Only the compact ActivityStreams fields used here have meaning. Never
//! resolve a JSON-LD context or follow a link supplied by an activity.
use super::*;
use serde::de::{MapAccess, SeqAccess, Visitor};

// serde_json::Value normally keeps the last occurrence of a key. An
// ambiguous actor, audience or sensitive flag must invalidate the whole
// document, including when it occurs inside an embedded activity.
struct Unique(Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Document;
        impl<'de> Visitor<'de> for Document {
            type Value = Unique;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an unambiguous ActivityStreams value")
            }
            fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Unique, M::Error> {
                let mut fields = serde_json::Map::new();
                while let Some(key) = map.next_key::<String>()? {
                    if fields.contains_key(&key) {
                        return Err(serde::de::Error::custom("Duplicate property"));
                    }
                    fields.insert(key, map.next_value::<Unique>()?.0);
                }
                Ok(Unique(Value::Object(fields)))
            }
            fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Unique, S::Error> {
                let mut values = Vec::new();
                while let Some(value) = seq.next_element::<Unique>()? {
                    values.push(value.0);
                }
                Ok(Unique(Value::Array(values)))
            }
            fn visit_unit<E>(self) -> Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_str<E>(self, v: &str) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_bool<E>(self, v: bool) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_i64<E>(self, v: i64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_u64<E>(self, v: u64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
            fn visit_f64<E>(self, v: f64) -> Result<Unique, E> {
                Ok(Unique(v.into()))
            }
        }
        d.deserialize_any(Document)
    }
}

pub(super) fn decode(body: &[u8]) -> Result<Value, ApiError> {
    serde_json::from_slice::<Unique>(body)
        .map(|v| v.0)
        .map_err(|_| invalid())
}

pub(super) struct Activity {
    pub id: String,
    pub actor: String,
    pub host: String,
    pub action: Action,
}

pub(super) enum Action {
    Follow,
    Answer {
        follow: String,
        accept: bool,
    },
    Undo {
        activity: String,
        embedded: Option<(String, String)>,
    },
    Post {
        note: Note,
        update: bool,
    },
    Delete(String),
    Reaction {
        target: Target,
        kind: &'static str,
    },
}

pub(super) struct Target {
    pub id: String,
    pub local: Option<i64>,
}

pub(super) struct Note {
    pub id: String,
    pub url: String,
    pub body: String,
    pub reply: Option<Target>,
    pub published: Option<i64>,
    pub updated: Option<i64>,
}

pub(super) fn iri(raw: &str) -> Result<Url, ApiError> {
    if raw.len() > 1024
        || raw.contains('\\')
        || raw.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || url.as_str() != raw
        || !url.username().is_empty()
        || url.password().is_some()
        || url
            .host_str()
            .and_then(rchat_netguard::Host::parse)
            .is_none_or(|h| h.blocked() || Some(h.as_str()) != url.host_str())
    {
        return Err(invalid());
    }
    Ok(url)
}

fn reference(value: &Value) -> Result<&str, ApiError> {
    let id = value
        .as_str()
        .or_else(|| value["id"].as_str())
        .ok_or_else(invalid)?;
    iri(id)?;
    Ok(id)
}

fn one(value: &Value) -> Result<&str, ApiError> {
    match value.as_array().map(Vec::as_slice) {
        Some([single]) => reference(single),
        None => reference(value),
        _ => Err(invalid()),
    }
}

fn same_site(id: &str, remote: &Url) -> Result<(), ApiError> {
    if iri(id)?.origin() != remote.origin() {
        return Err(invalid());
    }
    Ok(())
}

impl Target {
    fn parse(value: &Value, origin: &str) -> Result<Self, ApiError> {
        let id = reference(value)?;
        let local = if iri(id)?.origin().ascii_serialization() == origin {
            let n = id
                .rsplit_once('/')
                .and_then(|(_, s)| s.parse::<i64>().ok())
                .filter(|n| *n > 0 && object(origin, *n) == id)
                .ok_or_else(invalid)?;
            Some(n)
        } else {
            None
        };
        Ok(Self {
            id: id.to_owned(),
            local,
        })
    }
}

fn timestamp(value: &Value, now: i64) -> Result<Option<i64>, ApiError> {
    if value.is_null() {
        return Ok(None);
    }
    let at = crate::clock::rfc3339(value.as_str().ok_or_else(invalid)?)
        .map_err(|_| invalid())?
        .unix_timestamp();
    if at <= 0 || at > now.saturating_add(300) {
        return Err(invalid());
    }
    Ok(Some(at))
}

/// Public posts need an explicit Public recipient. Protocol handshakes
/// often carry only the target in object. If addressed, they must include
/// this actor or Public. Never accept lists of hidden recipients.
fn addressed(value: &Value, local: &str, public: bool) -> Result<(), ApiError> {
    for key in ["bto", "bcc"] {
        let v = &value[key];
        if !v.is_null() && !v.as_array().is_some_and(Vec::is_empty) {
            return Err(invalid());
        }
    }
    let mut matched = false;
    let mut has_address = false;
    for key in ["to", "cc"] {
        let Some(v) = value.get(key) else { continue };
        has_address = true;
        let recipients = v
            .as_array()
            .map_or_else(|| std::slice::from_ref(v), Vec::as_slice);
        if recipients.len() > 64 {
            return Err(invalid());
        }
        for address in recipients {
            let id = reference(address)?;
            matched |= id == PUBLIC || (!public && id == local);
        }
    }
    if !matched && (public || has_address) {
        return Err(invalid());
    }
    Ok(())
}

fn unwarned(value: &Value) -> bool {
    (value["sensitive"].is_null() || value["sensitive"] == false)
        && (value["summary"].is_null() || value["summary"] == "")
        && value["summaryMap"].is_null()
}

fn parse_note(
    activity: &Value,
    remote: &Url,
    origin: &str,
    local: &str,
    now: i64,
    update: bool,
) -> Result<Note, ApiError> {
    let note = &activity["object"];
    addressed(note, local, true)?;
    // The feed has no warning/reveal UI or private audience. Never
    // silently publish a sensitive body as an ordinary plain-text post.
    if note["type"] != "Note"
        || one(&note["attributedTo"])? != remote.as_str()
        || (!note["actor"].is_null() && one(&note["actor"])? != remote.as_str())
        || !unwarned(note)
    {
        return Err(invalid());
    }
    let id = reference(note)?;
    same_site(id, remote)?;
    if id == remote.as_str() || activity["id"] == id {
        return Err(invalid());
    }
    let url = if note["url"].is_null() {
        id
    } else {
        one(&note["url"])?
    };
    same_site(url, remote)?;
    let media = match note.get("mediaType") {
        None | Some(Value::Null) => "text/html",
        Some(m) => m
            .as_str()
            .ok_or_else(invalid)?
            .split(';')
            .next()
            .ok_or_else(invalid)?
            .trim(),
    };
    let body =
        text::plain(note["content"].as_str().ok_or_else(invalid)?, media).ok_or_else(invalid)?;
    let reply = if note["inReplyTo"].is_null() {
        None
    } else {
        let parent = Target::parse(&note["inReplyTo"], origin)?;
        if parent.id == id {
            return Err(invalid());
        }
        Some(parent)
    };
    let published = timestamp(&note["published"], now)?;
    let sent = timestamp(&activity["published"], now)?;
    let updated = timestamp(&note["updated"], now)?.or(if update { sent } else { None });
    if (update && updated.is_none()) || matches!((published,updated),(Some(p),Some(u)) if u<p) {
        return Err(invalid());
    }
    Ok(Note {
        id: id.to_owned(),
        url: url.to_owned(),
        body,
        reply,
        published: if update {
            published
        } else {
            published.or(sent)
        },
        updated,
    })
}

impl Activity {
    pub fn parse(value: &Value, origin: &str, local: &str, now: i64) -> Result<Self, ApiError> {
        let actor = one(&value["actor"])?;
        let remote = iri(actor)?;
        if remote.origin().ascii_serialization() == origin || remote.fragment().is_some() {
            return Err(invalid());
        }
        let id = reference(value)?;
        same_site(id, &remote)?;
        if id == actor {
            return Err(invalid());
        }
        let kind = value["type"].as_str().ok_or_else(invalid)?;
        let target = &value["object"];
        if matches!(kind, "Create" | "Update" | "Announce") && !unwarned(value) {
            return Err(invalid());
        }
        addressed(
            value,
            local,
            matches!(kind, "Create" | "Update" | "Announce"),
        )?;
        let action = match kind {
            "Follow" if reference(target)? == local => Action::Follow,
            "Accept" | "Reject" => {
                let follow = reference(target)?;
                if !follow.starts_with(&format!("{local}/activities/"))
                    || (target.is_object()
                        && (target["type"] != "Follow"
                            || one(&target["actor"])? != local
                            || reference(&target["object"])? != actor))
                {
                    return Err(invalid());
                }
                Action::Answer {
                    follow: follow.to_owned(),
                    accept: kind == "Accept",
                }
            }
            "Undo" => {
                let prior = reference(target)?;
                same_site(prior, &remote)?;
                if prior == id {
                    return Err(invalid());
                }
                let embedded = if target.is_object() {
                    if one(&target["actor"])? != actor {
                        return Err(invalid());
                    }
                    let action = target["type"].as_str().ok_or_else(invalid)?;
                    let object = reference(&target["object"])?;
                    if !matches!(action, "Follow" | "Like" | "Announce")
                        || (action == "Follow" && object != local)
                    {
                        return Err(invalid());
                    }
                    Some((action.to_owned(), object.to_owned()))
                } else {
                    None
                };
                Action::Undo {
                    activity: prior.to_owned(),
                    embedded,
                }
            }
            "Create" | "Update" => Action::Post {
                note: parse_note(value, &remote, origin, local, now, kind == "Update")?,
                update: kind == "Update",
            },
            "Delete" => {
                let object = reference(target)?;
                same_site(object, &remote)?;
                if object == actor
                    || object == id
                    || (target.is_object()
                        && (!matches!(target["type"].as_str(), Some("Tombstone" | "Note"))
                            || (!target["formerType"].is_null() && target["formerType"] != "Note")
                            || (!target["attributedTo"].is_null()
                                && one(&target["attributedTo"])? != actor)))
                {
                    return Err(invalid());
                }
                Action::Delete(object.to_owned())
            }
            "Like" | "Announce" => {
                // Only an existing, independently verified Note is eligible.
                // The announcing actor cannot establish its authorship.
                if target.is_object()
                    && (!matches!(target["type"].as_str(), None | Some("Note"))
                        || (kind == "Announce" && !unwarned(target)))
                {
                    return Err(invalid());
                }
                let target = Target::parse(target, origin)?;
                if kind == "Like" && target.local.is_none() {
                    return Err(invalid());
                }
                Action::Reaction {
                    target,
                    kind: if kind == "Like" { "Like" } else { "Announce" },
                }
            }
            _ => return Err(invalid()),
        };
        Ok(Self {
            id: id.into(),
            actor: actor.into(),
            host: remote.authority().to_owned(),
            action,
        })
    }
}
