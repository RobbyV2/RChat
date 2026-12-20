//! A picture receipt follows the profile or room that introduced a verified
//! whole file. An ordinary attachment never qualifies, even with the same hash.

use crate::proto::pictures::{ANIMATED_MAX, Pic, STILL_MAX};
use serde::Deserialize;
use std::collections::HashSet;

#[derive(Deserialize)]
pub struct Member {
    pub ik: String,
    pub pic: Option<Pic>,
}

#[derive(Deserialize)]
pub struct Invite {
    pub room: String,
    pub from: String,
    pub pic: Option<Pic>,
}

#[derive(Deserialize)]
pub struct Room {
    pub id: String,
    pub mine: Option<Pic>,
    pub identity: bool,
    pub about: Option<Pic>,
    #[serde(default)]
    pub invitees: Vec<String>,
    pub members: Vec<Member>,
}

#[derive(Deserialize)]
pub struct Facts {
    pub me: Option<String>,
    pub own: Option<Pic>,
    pub contacts: Vec<Member>,
    #[serde(default)]
    pub invites: Vec<Invite>,
    pub rooms: Vec<Room>,
}

/// The browser checks the media header and counts animation frames. A still
/// and an animation cannot stand in for one another, even at the same size.
pub enum Image {
    Still(u32),
    Animation,
}

impl Image {
    fn matches(&self, pic: &Pic, h: &str, bytes: i64) -> bool {
        let file = match self {
            Self::Still(128) if bytes <= STILL_MAX => Some(&pic.s),
            Self::Still(512) if bytes <= STILL_MAX => Some(&pic.l),
            Self::Animation if bytes <= ANIMATED_MAX => pic.a.as_ref(),
            _ => None,
        };
        bytes > 0 && file.is_some_and(|f| f.h == h && f.size == bytes)
    }
}

fn preview(pic: &Pic, h: &str) -> bool {
    pic.s.h == h || pic.a.as_ref().is_some_and(|a| a.h == h)
}

fn has(pic: &Pic, h: &str) -> bool {
    preview(pic, h) || pic.l.h == h
}

impl Facts {
    /// Visit each route in display order. A stored identity or peer receipt
    /// may introduce a room copy, never the other way around.
    fn shares(
        &self,
        ik: &str,
        h: &str,
        sending: bool,
        mut visit: impl FnMut(String, String, &Pic),
    ) {
        let Some(me) = self.me.as_deref().filter(|s| !s.is_empty() && *s != ik) else {
            return;
        };
        if sending
            && let Some(pic) = self.own.as_ref().filter(|p| has(p, h))
            && self.contacts.iter().any(|m| m.ik == ik)
        {
            visit("identity".into(), format!("peer:{me}"), pic);
        }
        for room in &self.rooms {
            let joined = room.members.iter().any(|m| m.ik == ik);
            let id = &room.id;
            if let Some(pic) = &room.about
                && ((joined && has(pic, h))
                    || (sending && preview(pic, h) && room.invitees.iter().any(|i| i == ik)))
            {
                visit(format!("about:{id}"), format!("room:{id}:about"), pic);
            }
            if !joined {
                continue;
            }
            let own = if room.identity { &self.own } else { &room.mine };
            if let Some(pic) = own.as_ref().filter(|p| has(p, h)) {
                let local = if room.identity {
                    "identity".into()
                } else {
                    format!("profile:{id}")
                };
                visit(local, format!("room:{id}:{me}"), pic);
            }
            for m in &room.members {
                if let Some(pic) = m.pic.as_ref().filter(|p| has(p, h)) {
                    visit(format!("peer:{}", m.ik), format!("room:{id}:{}", m.ik), pic);
                }
            }
        }
    }

    /// Whether to read receipts from storage. Authorization is rechecked
    /// against the *current* snapshot after the read, using offers().
    pub fn candidate(&self, ik: &str, h: &str) -> bool {
        let mut found = false;
        self.shares(ik, h, true, |_, _, _| found = true);
        found
    }

    pub fn offers(&self, ik: &str, h: &str, stored: &[String]) -> Vec<String> {
        let mut out = vec![];
        self.shares(ik, h, true, |local, relay, _| {
            if out.len() < 16
                && !out.contains(&relay)
                && (stored.contains(&local) || stored.contains(&relay))
            {
                out.push(relay);
            }
        });
        out
    }

    pub fn received(
        &self,
        ik: &str,
        h: &str,
        image: Image,
        bytes: i64,
        offers: &[String],
    ) -> Vec<String> {
        let mut out = vec![];
        let mut accept = |scope: String, pic: &Pic| {
            if offers.contains(&scope) && image.matches(pic, h, bytes) && !out.contains(&scope) {
                out.push(scope);
            }
        };
        if let Some(pic) = self
            .contacts
            .iter()
            .find(|m| m.ik == ik)
            .and_then(|m| m.pic.as_ref())
        {
            accept(format!("peer:{ik}"), pic);
        }
        for invite in &self.invites {
            if invite.from == ik
                && let Some(pic) = &invite.pic
                && preview(pic, h)
            {
                accept(format!("room:{}:about", invite.room), pic);
            }
        }
        self.shares(ik, h, false, |_, relay, pic| accept(relay, pic));
        out
    }

    pub fn holders(&self, h: &str) -> Vec<String> {
        let mut out = vec![];
        let mut seen = HashSet::new();
        let mut add = |ik: &str| {
            if self.me.as_deref() != Some(ik) && seen.insert(ik.to_owned()) {
                out.push(ik.to_owned());
            }
        };
        let names = |m: &Member| m.pic.as_ref().is_some_and(|pic| has(pic, h));
        for c in &self.contacts {
            if names(c) {
                add(&c.ik);
            }
        }
        for i in &self.invites {
            if i.pic.as_ref().is_some_and(|pic| preview(pic, h)) {
                add(&i.from);
            }
        }
        for r in &self.rooms {
            if r.about.as_ref().is_some_and(|pic| has(pic, h)) || r.members.iter().any(names) {
                for m in &r.members {
                    add(&m.ik);
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::pictures::File;

    fn facts() -> Facts {
        let pic = Pic {
            s: File {
                h: "s".into(),
                size: 12,
            },
            l: File {
                h: "l".into(),
                size: 42,
            },
            a: Some(File {
                h: "a".into(),
                size: 64,
            }),
        };
        Facts {
            me: Some("me".into()),
            own: Some(pic.clone()),
            contacts: vec![Member {
                ik: "bob".into(),
                pic: Some(pic.clone()),
            }],
            invites: vec![Invite {
                room: "t".into(),
                from: "alice".into(),
                pic: Some(pic.clone()),
            }],
            rooms: vec![Room {
                id: "r".into(),
                identity: true,
                mine: None,
                about: Some(pic),
                invitees: vec!["guest".into()],
                members: vec![Member {
                    ik: "bob".into(),
                    pic: None,
                }],
            }],
        }
    }

    #[test]
    fn invitations_authorize_only_previews_and_only_for_their_room() {
        let f = facts();
        let stored = ["about:r".into()];
        assert_eq!(f.offers("guest", "s", &stored), ["room:r:about"]);
        assert_eq!(f.offers("guest", "a", &stored), ["room:r:about"]);
        assert!(f.offers("guest", "l", &stored).is_empty());
        assert!(f.offers("guest", "s", &["identity".into()]).is_empty());
        assert_eq!(f.holders("s"), ["bob", "alice"]);
        assert_eq!(f.holders("l"), ["bob"]);
        let scope = ["room:t:about".into()];
        assert!(
            f.received("alice", "l", Image::Still(512), 42, &scope)
                .is_empty()
        );
        assert!(
            f.received("alice", "a", Image::Still(128), 64, &scope)
                .is_empty()
        );
        assert!(
            f.received("alice", "a", Image::Animation, 63, &scope)
                .is_empty()
        );
        assert_eq!(
            f.received("alice", "a", Image::Animation, 64, &scope),
            scope
        );
    }

    #[test]
    fn receipts_only_share_down_the_named_route() {
        let mut f = facts();
        assert_eq!(
            f.offers("bob", "l", &["identity".into()]),
            ["peer:me", "room:r:me"]
        );
        assert_eq!(f.offers("bob", "l", &["room:r:me".into()]), ["room:r:me"]);
        assert!(f.offers("bob", "l", &["peer:bob".into()]).is_empty());
        assert!(f.candidate("bob", "l"));
        f.rooms.clear();
        f.contacts.clear();
        assert!(!f.candidate("bob", "l"));
        assert!(f.offers("bob", "l", &["identity".into()]).is_empty());
    }
}
