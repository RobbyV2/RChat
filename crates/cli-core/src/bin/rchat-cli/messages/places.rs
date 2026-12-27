//! Resolve share links through the same account and generated routes as typed
//! places. A link can select a saved instance, never redirect a script token.
use super::{Client, Exit, Result, api, requests};
use rchat_cli_core::instance::Origin;
use url::Url;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Channel(i64),
    Dm(i64),
    Thread(i64),
}

pub(crate) enum Address<'a> {
    Id(Place),
    Name(&'a str, &'a str),
    User(&'a str),
}

impl<'a> Address<'a> {
    pub(crate) fn parse(raw: &'a str) -> Result<Self> {
        if raw.trim() != raw || raw.is_empty() || raw.chars().any(char::is_control) {
            return Err(Exit::Usage);
        }
        if let Some(user) = raw.strip_prefix('@') {
            return if user.is_empty() || user.contains(['@', '#', '/']) {
                Err(Exit::Usage)
            } else {
                Ok(Self::User(user))
            };
        }
        if let Some((server, name)) = raw.split_once('#') {
            let server = server.strip_suffix('/').unwrap_or(server);
            return if server.is_empty()
                || name.is_empty()
                || server.contains(['/', ':', '@'])
                || name.contains('#')
            {
                Err(Exit::Usage)
            } else {
                Ok(Self::Name(server, name))
            };
        }
        let (kind, id) = raw.split_once(':').unwrap_or(("channel", raw));
        let id = id
            .parse::<i64>()
            .ok()
            .filter(|&n| n > 0)
            .ok_or(Exit::Usage)?;
        Ok(Self::Id(match kind {
            "channel" => Place::Channel(id),
            "dm" => Place::Dm(id),
            "thread" => Place::Thread(id),
            _ => return Err(Exit::Usage),
        }))
    }

    pub(crate) fn operation(&self, write: bool) -> &'static str {
        match (self, write) {
            (Self::Id(Place::Dm(_)) | Self::User(_), true) => "send_dm_message",
            (Self::Id(Place::Thread(_)), true) => "send_thread_message",
            (_, true) => "send_channel_message",
            (Self::Id(Place::Dm(_)) | Self::User(_), false) => "dm_messages",
            (Self::Id(Place::Thread(_)), false) => "thread_messages",
            (_, false) => "channel_messages",
        }
    }

    pub(crate) async fn resolve(self, client: &Client, write: bool) -> Result<Place> {
        match self {
            Self::Id(id) => Ok(id),
            Self::Name(server, name) => {
                let room = client.server(server).await.map_err(requests::failure)?;
                let wanted = name.to_lowercase();
                let ids: Vec<_> = room
                    .channels()
                    .iter()
                    .filter(|c| c.name().to_lowercase() == wanted)
                    .map(|c| c.id().parse().map_err(|_| Exit::Error))
                    .collect::<Result<Vec<i64>>>()?;
                unique(&ids).map(Place::Channel)
            }
            Self::User(name) if write => {
                let dm = client.dm(name).await.map_err(requests::failure)?;
                Ok(Place::Dm(dm.id().parse().map_err(|_| Exit::Error)?))
            }
            Self::User(name) => {
                let links = client
                    .api()
                    .suggest_dm_links(&api::DmLinkQuery { query: name.into() })
                    .send()
                    .await
                    .map_err(requests::failure)?
                    .value;
                let wanted = name.to_lowercase();
                let ids: Vec<_> = links
                    .iter()
                    .filter(|p| p.username.to_lowercase() == wanted)
                    .map(|link| link.dm_id)
                    .collect();
                unique(&ids).map(Place::Dm)
            }
        }
    }
}

/// A thread uses its root's channel or DM for file storage and encryption.
pub(crate) fn home(channel: Option<i64>, dm: Option<i64>) -> Result<Place> {
    match (channel, dm) {
        (Some(id), None) if id > 0 => Ok(Place::Channel(id)),
        (None, Some(id)) if id > 0 => Ok(Place::Dm(id)),
        _ => Err(Exit::Refused),
    }
}

pub(crate) async fn locate(
    client: &Client,
    id: i64,
    link: Option<&url::Url>,
) -> Result<(Place, Place)> {
    if let Some(url) = link
        && Origin::parse(client.origin()).is_none_or(|origin| !origin.owns(url))
    {
        eprintln!("Choose the account and instance that own this message link.");
        return Err(Exit::Refused);
    }
    let result = client
        .api()
        .message_lookup(
            id,
            &api::MessageLookupParams {
                preview: Some(false),
            },
        )
        .send()
        .await
        .map_err(requests::failure)?;
    let api::LocationResult::MessagePlace(location) = result.value else {
        return Err(Exit::Refused);
    };
    let parent = home(location.channel_id.flatten(), location.dm_id.flatten())?;
    let place = match location.thread_root_id.flatten() {
        None => parent,
        Some(root) if root > 0 && root != id => Place::Thread(root),
        _ => return Err(Exit::Refused),
    };
    if let Some(url) = link {
        // Reconstruct the local share path from the authorized lookup. No link
        // ever supplies a request URL, a different account or a destination.
        let mut expected = url.clone();
        {
            let mut path = expected.path_segments_mut().map_err(|_| Exit::Usage)?;
            path.clear();
            match parent {
                Place::Channel(channel) => {
                    let server = location.server.flatten().ok_or(Exit::Refused)?;
                    path.push("s").push(&server).push(&channel.to_string());
                }
                Place::Dm(dm) => {
                    path.push("dm").push(&dm.to_string());
                }
                Place::Thread(_) => return Err(Exit::Refused),
            }
            if let Place::Thread(root) = place {
                path.push("t").push(&root.to_string());
            }
            path.push(&id.to_string());
        }
        if url.path().strip_suffix('/').unwrap_or(url.path()) != expected.path() {
            return Err(Exit::Refused);
        }
    }
    Ok((place, parent))
}

fn unique(ids: &[i64]) -> Result<i64> {
    match ids {
        [id] if *id > 0 => Ok(*id),
        [] => {
            eprintln!("No matching conversation. Check the name or use its numeric id.");
            Err(Exit::Missing)
        }
        _ => {
            eprintln!("Choose an explicit conversation id from {ids:?}.");
            Err(Exit::Usage)
        }
    }
}

pub(crate) struct Link {
    pub(crate) url: Url,
    place: Place,
    pub(crate) message: Option<i64>,
}

fn id(raw: &str) -> Option<i64> {
    let value = raw.parse().ok()?;
    (value > 0 && raw.bytes().all(|b| b.is_ascii_digit()) && !raw.starts_with('0')).then_some(value)
}

impl Link {
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        if raw.len() > 4096
            || raw.contains(['?', '#', '\\'])
            || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let (scheme, rest) = raw.split_once("://")?;
        let (authority, path) = rest.split_once('/')?;
        let scheme = if scheme == "rchat" { "https" } else { scheme };
        let origin = Origin::parse(&format!("{scheme}://{authority}"))?;
        let url = Url::parse(&format!("{}/{path}", origin.as_str())).ok()?;
        if url.path().strip_prefix('/')? != path {
            return None;
        }
        let parts: Vec<_> = path.strip_suffix('/').unwrap_or(path).split('/').collect();
        let (parent, suffix) = match parts.as_slice() {
            ["s", server, channel, tail @ ..] if !server.is_empty() => {
                (Place::Channel(id(channel)?), tail)
            }
            ["dm", dm, tail @ ..] => (Place::Dm(id(dm)?), tail),
            _ => return None,
        };
        let (place, message) = match suffix {
            [] => (parent, None),
            [post] => (parent, Some(id(post)?)),
            ["t", root] => (Place::Thread(id(root)?), None),
            ["t", root, post] => (Place::Thread(id(root)?), Some(id(post)?)),
            _ => return None,
        };
        Some(Self {
            url,
            place,
            message,
        })
    }

    async fn resolve(self, client: &Client) -> Result<Place> {
        if Origin::parse(client.origin()).is_none_or(|site| !site.owns(&self.url)) {
            return Err(Exit::Refused);
        }
        if let Some(id) = self.message {
            return Ok(locate(client, id, Some(&self.url)).await?.0);
        }
        match self.place {
            Place::Dm(_) => {} // The conversation id is the whole path.
            Place::Channel(id) => {
                let server = super::channel_server(client, id).await?;
                let mut expected = self.url.clone();
                expected
                    .path_segments_mut()
                    .map_err(|_| Exit::Usage)?
                    .clear()
                    .push("s")
                    .push(&server)
                    .push(&id.to_string());
                if self.url.path().trim_end_matches('/') != expected.path() {
                    return Err(Exit::Refused);
                }
            }
            Place::Thread(root) => {
                // A thread link has /t/ROOT where the root message link has /ROOT.
                let (parent, _) = self.url.path().rsplit_once("/t/").ok_or(Exit::Usage)?;
                let mut root_link = self.url.clone();
                root_link.set_path(&format!("{parent}/{root}"));
                locate(client, root, Some(&root_link)).await?;
            }
        }
        Ok(self.place)
    }
}

pub(crate) struct Destination<'a> {
    address: Address<'a>,
    link: Option<Link>,
}

impl<'a> Destination<'a> {
    pub(crate) fn parse(raw: &'a str) -> Result<Self> {
        let parsed = if raw.contains("://") {
            Link::parse(raw).map(Self::from_link)
        } else {
            Address::parse(raw).ok().map(|address| Self {
                address,
                link: None,
            })
        };
        parsed.ok_or_else(|| {
            eprintln!(
                "Choose a conversation with a name, id or RChat link. See rchat-cli help places."
            );
            Exit::Usage
        })
    }

    fn from_link(link: Link) -> Self {
        Self {
            address: Address::Id(link.place),
            link: Some(link),
        }
    }

    pub(crate) fn operation(&self, write: bool) -> &'static str {
        self.address.operation(write)
    }

    pub(crate) fn message(&self) -> Option<i64> {
        self.link.as_ref().and_then(|link| link.message)
    }

    pub(crate) fn url(&self) -> Option<&Url> {
        self.link.as_ref().map(|link| &link.url)
    }

    pub(crate) async fn resolve(self, client: &Client, write: bool) -> Result<Place> {
        match self.link {
            None => self.address.resolve(client, write).await,
            Some(link) => link.resolve(client).await.inspect_err(|exit| {
                if *exit == Exit::Refused {
                    eprintln!(
                        "The conversation does not match this link. Check the instance and place."
                    );
                }
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::test_support::client;
    use axum::{Json, Router, routing::get};
    use serde_json::json;

    #[test]
    fn names_and_numeric_destinations_are_unambiguous() {
        for bad in [
            "",
            "@",
            "dm:-1",
            "thread:0",
            "5/42",
            "channel:",
            "@user@host",
            "#name",
            "other#one#two",
            "https://elsewhere.test/#x",
        ] {
            assert!(Address::parse(bad).is_err(), "{bad}");
        }
        assert!(matches!(
            Address::parse("team/#chat"),
            Ok(Address::Name("team", "chat"))
        ));
        assert!(matches!(
            Address::parse("dm:5"),
            Ok(Address::Id(Place::Dm(5)))
        ));
        assert!(matches!(
            Address::parse("55"),
            Ok(Address::Id(Place::Channel(55)))
        ));
        assert_eq!(unique(&[41, 55]), Err(Exit::Usage));
    }

    #[test]
    fn hosted_routes_recognize_place_and_message_links() {
        for (path, place, post) in [
            ("s/garden/7/", Place::Channel(7), None),
            ("s/garden/7/28", Place::Channel(7), Some(28)),
            ("dm/5", Place::Dm(5), None),
            ("dm/5/29/", Place::Dm(5), Some(29)),
            ("dm/5/t/29/", Place::Thread(29), None),
            ("s/garden/7/t/28/33", Place::Thread(28), Some(33)),
        ] {
            let link = Link::parse(&format!("rchat://chat.example/{path}")).unwrap();
            assert_eq!((link.place, link.message), (place, post));
            assert_eq!(link.url.scheme(), "https");
        }
        for route in [
            "https://host/s/garden/",
            "https://host/dm/0",
            "https://host/dm/1/t/2/3/4",
            "https://host/dm/+1",
            "https://host/s/team/7/../../dm/3",
            "https://host/dm/3?tab=5",
            "https://host/dm/3#5",
            "https://alice@host/dm/2",
            "https://host/p/room/",
            "ftp://host/s/team/7",
        ] {
            assert!(Destination::parse(route).is_err(), "{route}");
        }
    }

    #[tokio::test]
    async fn share_links_resolve_against_the_selected_clients_readable_place() {
        let app = Router::new()
            .route(
                "/api/v1/channels/7/location",
                get(|| async {
                    Json(json!({"kind":"channel","channel_id":7,"server":{"name":"rose garden"}}))
                }),
            )
            .route(
                "/api/v1/messages/28/location",
                get(|| async { Json(json!({"channel_id":7,"server":"rose garden"})) }),
            )
            .route(
                "/api/v1/messages/33/location",
                get(|| async {
                    Json(json!({"channel_id":7,"server":"rose garden","thread_root_id":28}))
                }),
            );
        let client = client(app).await;
        for (path, expected) in [
            ("s/rose%20garden/7", Ok(Place::Channel(7))),
            ("s/rose%20garden/7/28/", Ok(Place::Channel(7))),
            ("s/rose%20garden/7/t/28/", Ok(Place::Thread(28))),
            ("s/rose%20garden/7/t/28/33", Ok(Place::Thread(28))),
            ("s/orchard/7", Err(Exit::Refused)),
            ("s/rose%20garden/9/28/", Err(Exit::Refused)),
            ("s/rose%20garden/7/33/", Err(Exit::Refused)),
            ("dm/7/t/28/33/", Err(Exit::Refused)),
        ] {
            let url = format!("{}/{path}", client.origin());
            let destination = Destination::parse(&url).unwrap();
            assert_eq!(destination.resolve(&client, true).await, expected, "{path}");
        }
    }
}
