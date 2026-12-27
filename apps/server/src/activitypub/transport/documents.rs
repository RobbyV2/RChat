//! Only the fields needed to address an actor and check its signatures cross
//! the discovery boundary. No JSON-LD context, image or key URL is fetched.
use super::*;

const URI_BYTES: usize = 2048;
const DISPLAY_CHARS: usize = 160;

/// Require a single canonical spelling for the identifier, request target,
/// policy lookup and cache key. DNS and address checks happen before dialing.
pub(super) fn endpoint(raw: &str) -> Result<Url, ApiError> {
    if raw.len() > URI_BYTES || !raw.starts_with("https://") || raw.contains(['\\', '#']) {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    let domain = url.domain().ok_or_else(invalid)?;
    if url.as_str() != raw
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port() == Some(0)
        || !domain.contains('.')
        || !rchat_fed::call::valid_host(domain)
        || domain.ends_with(".localhost")
        || domain.ends_with(".local")
        || percent_encoding::percent_decode_str(raw).any(|b| b.is_ascii_control())
    {
        return Err(invalid());
    }
    Ok(url)
}

fn username(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && !matches!(name, "." | "..")
        && name.chars().all(|c| {
            !api::names::hidden_char(c)
                && (c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '+'))
        })
}

pub(super) struct Handle {
    pub username: String,
    pub host: String,
}

impl Handle {
    pub fn parse(text: &str) -> Result<Self, ApiError> {
        let bad = || ApiError::invalid("Enter an address like @name@example.org.", "handle");
        let text = text.trim();
        let (name, host) = text
            .strip_prefix('@')
            .unwrap_or(text)
            .split_once('@')
            .ok_or_else(bad)?;
        if !username(name) || host.len() > 259 || host.contains(['/', '@', '?', '#', '%', '\\']) {
            return Err(bad());
        }
        let host = host.to_ascii_lowercase();
        let url = endpoint(&format!("https://{host}/")).map_err(|_| bad())?;
        if url.authority() != host {
            return Err(bad());
        }
        Ok(Self {
            username: name.to_owned(),
            host,
        })
    }

    fn resource(&self) -> String {
        format!("acct:{}@{}", self.username, self.host)
    }

    pub fn webfinger(&self) -> Result<Url, ApiError> {
        let mut url = endpoint(&format!("https://{}/.well-known/webfinger", self.host))?;
        url.query_pairs_mut()
            .append_pair("resource", &self.resource());
        Ok(url)
    }

    pub fn actor_url(&self, bytes: &[u8]) -> Result<Url, ApiError> {
        let doc: Resource = serde_json::from_slice(bytes).map_err(|_| invalid())?;
        if !doc.subject.eq_ignore_ascii_case(&self.resource()) || doc.links.len() > 64 {
            return Err(invalid());
        }
        let mut actor = None;
        for link in doc.links {
            if link.rel != "self" || !link.mime.as_deref().is_some_and(actor_type) {
                continue;
            }
            let url = endpoint(link.href.as_deref().ok_or_else(invalid)?)?;
            if url.authority() != self.host || actor.as_ref().is_some_and(|other| other != &url) {
                return Err(invalid());
            }
            actor = Some(url);
        }
        actor.ok_or_else(not_found)
    }
}

#[derive(Deserialize)]
struct Resource {
    subject: String,
    links: Vec<Link>,
}

#[derive(Deserialize)]
struct Link {
    rel: String,
    #[serde(rename = "type")]
    mime: Option<String>,
    href: Option<String>,
}

pub(super) fn actor_type(mime: &str) -> bool {
    let mut parts = mime.split(';').map(str::trim);
    let kind = parts.next().unwrap_or_default();
    if kind.eq_ignore_ascii_case("application/activity+json") {
        return true;
    }
    kind.eq_ignore_ascii_case("application/ld+json")
        && parts.any(|p| {
            p.split_once('=').is_some_and(|(key, value)| {
                key.trim().eq_ignore_ascii_case("profile")
                    && value
                        .trim()
                        .trim_matches('"')
                        .split_ascii_whitespace()
                        .any(|v| v == "https://www.w3.org/ns/activitystreams")
            })
        })
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Actor {
    id: String,
    #[serde(rename = "type")]
    kind: String,
    preferred_username: String,
    name: Option<String>,
    inbox: String,
    public_key: Keys,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Keys {
    One(Key),
    List(Vec<Key>),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Key {
    id: String,
    owner: String,
    public_key_pem: String,
}

fn display_name(name: Option<&str>, fallback: &str) -> String {
    let filtered: String = name
        .unwrap_or_default()
        .chars()
        .filter(|c| !api::names::hidden_char(*c))
        .take(DISPLAY_CHARS)
        .collect();
    match filtered.trim() {
        "" => fallback.to_owned(),
        value => value.to_owned(),
    }
}

/// The claimed activity actor, the document id and the key owner must be
/// identical. Never let a response choose a second authority for delivery.
pub(super) fn parse_actor(requested: &Url, body: &[u8]) -> Result<RemoteActor, ApiError> {
    let actor: Actor = serde_json::from_slice(body).map_err(|_| invalid())?;
    if actor.id != requested.as_str()
        || !matches!(
            actor.kind.as_str(),
            "Person" | "Service" | "Application" | "Group" | "Organization"
        )
    {
        return Err(invalid());
    }
    let key = match actor.public_key {
        Keys::One(key) => key,
        Keys::List(mut keys) if keys.len() == 1 => keys.pop().ok_or_else(invalid)?,
        Keys::List(_) => return Err(invalid()),
    };
    if key.owner != actor.id {
        return Err(invalid());
    }
    let row = RemoteActor {
        id: actor.id,
        host: requested.authority().to_owned(),
        name: display_name(actor.name.as_deref(), &actor.preferred_username),
        username: actor.preferred_username,
        inbox: actor.inbox,
        key_id: key.id,
        public_key: key.public_key_pem,
    };
    validate(&row)?;
    Ok(row)
}

/// Also validate persisted rows before use. The key fragment identifies a
/// key on this exact actor document and is never part of an HTTP request.
pub(super) fn validate(row: &RemoteActor) -> Result<Url, ApiError> {
    let id = endpoint(&row.id)?;
    let inbox = endpoint(&row.inbox)?;
    let fragment = row
        .key_id
        .strip_prefix(&row.id)
        .and_then(|s| s.strip_prefix('#'))
        .ok_or_else(invalid)?;
    if id.authority() != row.host
        || inbox.origin() != id.origin()
        || row.key_id.len() > URI_BYTES
        || !username(&row.username)
        || display_name(Some(&row.name), &row.username) != row.name
        || !(1..=128).contains(&fragment.len())
        || !fragment
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'.' | b'~'))
    {
        return Err(invalid());
    }
    signatures::validate_key(&row.public_key)?;
    Ok(inbox)
}

/// Only locally constructed activities for the actual signer may be posted.
/// The teardown path remains separate even for an otherwise enabled account.
pub(super) fn outgoing(body: &[u8], owner: &str, withdrawal: bool) -> Result<(), ApiError> {
    #[derive(Deserialize)]
    struct Activity<'a> {
        id: &'a str,
        actor: &'a str,
        #[serde(rename = "type")]
        kind: &'a str,
        object: serde::de::IgnoredAny,
    }
    let activity: Activity<'_> = serde_json::from_slice(body).map_err(|_| invalid())?;
    let _ = activity.object;
    if activity.actor != owner
        || !activity
            .id
            .strip_prefix(owner)
            .is_some_and(|s| s.starts_with("/activities/"))
        || !match activity.kind {
            "Undo" | "Delete" => withdrawal,
            "Accept" | "Follow" | "Like" | "Announce" | "Create" | "Update" => !withdrawal,
            _ => false,
        }
    {
        return Err(invalid());
    }
    Ok(())
}
