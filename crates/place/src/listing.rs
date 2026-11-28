use crate::join::{Mode, listable};

/// What a member's device signs for a listing: this tag, then the canonical JSON of `{about, by,
/// ik, mode, name, peers, room, ts}`.
pub const TAG: &[u8] = b"rchat-p2p-listing1\0";

pub const NAME_MAX: usize = 100;
pub const ABOUT_MAX: usize = 300;
/// The lister's display name, as the room shows it.
pub const BY_MAX: usize = 64;
pub const PEERS_MAX: usize = 4;

/// A P2P room as server search lists it.
#[derive(Clone, Copy, Debug)]
pub struct Listing<'a> {
    pub room: &'a str,
    pub name: &'a str,
    pub about: &'a str,
    pub by: &'a str,
    pub mode: Mode,
    pub peers: &'a [String],
}

fn b64u_len(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Whether `peer` is the peer id of a member's device.
pub fn peer_ok(peer: &str) -> bool {
    let Some(rest) = peer.strip_prefix("rcp-") else {
        return false;
    };
    let (id, n) = match rest.split_once('-') {
        Some((id, n)) => (id, Some(n)),
        None => (rest, None),
    };
    id.len() == 26
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
        && n.is_none_or(|n| n.len() == 1 && (b'1'..=b'9').contains(&n.as_bytes()[0]))
}

fn line_ok(text: &str, max: usize, lines: bool) -> bool {
    text.chars().count() <= max
        && !text
            .chars()
            .any(|c| c.is_control() && !(lines && c == '\n'))
}

/// The first thing wrong with a listing, as plain ASCII.
pub fn check(l: &Listing) -> Result<(), &'static str> {
    if !listable(l.mode) {
        return Err("Only rooms that anyone, or anyone with the password, can join are listed");
    }
    if !b64u_len(l.room, 43) {
        return Err("Invalid room");
    }
    if l.name.trim().is_empty() || !line_ok(l.name, NAME_MAX, false) {
        return Err("The name takes 1 to 100 characters");
    }
    if !line_ok(l.about, ABOUT_MAX, true) {
        return Err("The description takes up to 300 characters");
    }
    if !line_ok(l.by, BY_MAX, false) {
        return Err("The lister's name takes up to 64 characters");
    }
    if l.peers.is_empty() || l.peers.len() > PEERS_MAX || !l.peers.iter().all(|p| peer_ok(p)) {
        return Err("A listing names 1 to 4 member devices");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Listing, check, peer_ok};
    use crate::join::Mode;

    #[test]
    fn listings_are_checked() {
        let peers = vec!["rcp-abcdefghijklmnopqrstuvwxyz".to_string()];
        let room = "A".repeat(43);
        let ok = Listing {
            room: &room,
            name: "Book club",
            about: "Monthly\nbooks",
            by: "Ann",
            mode: Mode::Name,
            peers: &peers,
        };
        assert_eq!(check(&ok), Ok(()));
        assert!(
            check(&Listing {
                mode: Mode::Invite,
                ..ok
            })
            .is_err()
        );
        assert!(check(&Listing { name: " ", ..ok }).is_err());
        assert!(check(&Listing { name: "a\nb", ..ok }).is_err());
        assert!(
            check(&Listing {
                room: "short",
                ..ok
            })
            .is_err()
        );
        assert!(check(&Listing { peers: &[], ..ok }).is_err());
        assert!(peer_ok("rcp-abcdefghijklmnopqrstuvwxyz-2"));
        assert!(!peer_ok("rcp-abcdefghijklmnopqrstuvwxy1"));
        assert!(!peer_ok("rcp-abcdefghijklmnopqrstuvwxyz-0"));
    }

    const CASES: &str = include_str!("../../../assets/listing_cases.json");

    #[test]
    fn the_cases_hold() {
        let cases: serde_json::Value = serde_json::from_str(CASES).expect("cases");
        for c in cases["checks"].as_array().expect("checks") {
            let text = |k: &str| c[k].as_str().expect(k);
            let peers: Vec<String> = c["peers"]
                .as_array()
                .expect("peers")
                .iter()
                .map(|p| p.as_str().expect("peer").to_string())
                .collect();
            let l = Listing {
                room: text("room"),
                name: text("name"),
                about: text("about"),
                by: text("by"),
                mode: Mode::parse(text("mode")).expect("mode"),
                peers: &peers,
            };
            assert_eq!(check(&l).is_ok(), c["ok"].as_bool().expect("ok"), "{c}");
        }
    }
}
