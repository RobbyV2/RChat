//! Compare the identity keys from a saved DM. Display names and the signaling
//! host are never evidence of who owns a contact card.
use super::{Exit, Result, display, failure, identity, input};
use rchat_cli_core::output::{Reveal, Sink};
use rchat_client::{Identity, Member, Place, PlaceKind};
use rchat_p2p_native::core::{
    node,
    proto::{acl_content::NONCE_LEN, card, chain::safety_half, keys},
};
use serde_json::json;
use std::path::Path;
use zeroize::Zeroizing;

pub(super) async fn add(peer: &Identity, qr_image: Option<&Path>) -> Result<Place> {
    let code = crate::qr::prompt(qr_image, "P2P contact card  ")?;
    let code = code.expose().trim();
    let card = card::decode_card(code).ok_or_else(|| {
        eprintln!("Supply a valid signed P2P contact card.");
        Exit::Usage
    })?;
    let other = card["ik"].as_str().ok_or(Exit::Usage)?;
    if other == peer.id() {
        eprintln!("This is your own P2P identity.");
        return Err(Exit::Usage);
    }
    let room = node::room_id(peer.id(), other).ok_or(Exit::Usage)?;
    eprintln!("Contact fingerprint  {}", keys::fingerprint(other));
    if peer
        .rooms()
        .await
        .map_err(failure)?
        .iter()
        .any(|r| r.id() == room)
    {
        eprintln!(
            "This contact is already saved. Replacing pinned devices changes which devices can connect. Confirm their identity first."
        );
        identity::confirm(other)?;
    } else if !input("Trust this card and allow this contact to connect? [y/N]")?
        .eq_ignore_ascii_case("y")
    {
        return Err(Exit::Cancelled);
    }
    // The SDK also enforces the account's signaling origin before pinning.
    peer.add_contact(code).await.map_err(failure)
}

fn counterpart<'a>(me: &str, room: &str, members: &'a [Member]) -> Result<&'a str> {
    let [a, b] = members else {
        return Err(Exit::Refused);
    };
    let other = match (a.author.username.as_str(), b.author.username.as_str()) {
        (a, b) if a == me && b != me => b,
        (a, b) if b == me && a != me => a,
        _ => return Err(Exit::Refused),
    };
    if node::room_id(me, other).as_deref() != Some(room) {
        return Err(Exit::Refused);
    }
    Ok(other)
}

async fn contact(peer: &Identity, room: &str) -> Result<String> {
    let dm = peer.room(room).await.map_err(failure)?;
    if dm.id() != room || dm.kind() != PlaceKind::PeerDm {
        eprintln!("Choose a saved DM room ID from p2p contacts.");
        return Err(Exit::Usage);
    }
    let members = dm.members(None).await.map_err(failure)?;
    if members.next_cursor.is_some() {
        return Err(Exit::Refused);
    }
    counterpart(peer.id(), room, &members.value).map(str::to_owned)
}

// Use the same ordering and identity-key halves as the web verification dialog.
fn safety_number(me: &str, other: &str) -> Result<String> {
    let (a, b) = if me < other { (me, other) } else { (other, me) };
    let first = safety_half(a, None).ok_or(Exit::Refused)?;
    let second = safety_half(b, None).ok_or(Exit::Refused)?;
    Ok(first + &second)
}

fn matches_pair(value: &str, me: &str, other: &str, number: &str) -> bool {
    if let Some(parsed) = card::parse_verify_code(value) {
        // Only the other party's code for this identity is a match.
        return parsed["a"] == other && parsed["b"] == me;
    }
    value
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .eq(number.bytes())
}

pub(super) async fn verify(peer: &Identity, room: &str, qr_image: Option<&Path>) -> Result<()> {
    let other = contact(peer, room).await?;
    let number = safety_number(peer.id(), &other)?;
    let groups: Vec<_> = number
        .as_bytes()
        .as_chunks::<5>()
        .0
        .iter()
        .map(|g| String::from_utf8_lossy(g))
        .collect();
    eprintln!("Your shared safety number  {}", groups.join(" "));
    eprintln!(
        "Compare in person or over a trusted call. Do not use a number or code sent through this chat."
    );
    let answer = crate::qr::prompt(qr_image, "Their 60 digits or rcv1 verification code  ")?;
    if !matches_pair(answer.expose(), peer.id(), &other, &number) {
        eprintln!(
            "The comparison failed. Check the contact and both identities before trusting this conversation."
        );
        return Err(Exit::Refused);
    }
    eprintln!(
        "The identities match. This check is local. It does not save a verification badge or notify the contact."
    );
    display(&json!({"room":room, "contact":other, "matched":true, "saved":false}))
}

pub(super) async fn code(
    peer: &Identity,
    room: &str,
    show: bool,
    out: Option<&Path>,
) -> Result<()> {
    let other = contact(peer, room).await?;
    let sink = Sink::new(show, out)?;
    let reveal = sink.reveal();
    if reveal == Reveal::Withhold {
        eprintln!("Verification code withheld. Use --show-secret or --out FILE.");
        return sink.write(rchat_cli_core::output::Output::Withheld);
    }
    let nonce = rchat_crypto::random::array::<NONCE_LEN>().map_err(|_| Exit::Error)?;
    let code = Zeroizing::new(card::verify_code(peer.id(), &other, &nonce).ok_or(Exit::Error)?);
    eprintln!("Share this code in person. Check their code separately with p2p contact-verify.");
    sink.write(identity::share_code(&code, reveal))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchat_client::Author;

    fn id(seed: u8) -> String {
        keys::key_id(&keys::public_of(&[seed; 32]))
    }

    #[test]
    fn verification_requires_exactly_the_saved_dm_pair_in_either_order() {
        let me = id(1);
        let them = id(2);
        let room = node::room_id(&me, &them).unwrap();
        let member = |username: &str| Member {
            author: Author {
                username: username.into(),
                display_name: "Same name".into(),
            },
            online: false,
        };
        let mut pair = [member(&me), member(&them)];
        for _ in 0..2 {
            assert_eq!(counterpart(&me, &room, &pair), Ok(them.as_str()));
            pair.reverse();
        }
        assert!(counterpart(&me, "wrong room", &pair).is_err());
        assert!(counterpart(&id(3), &room, &pair).is_err());
        assert!(counterpart(&me, &room, &pair[..1]).is_err());
        assert!(counterpart(&me, &room, &[member(&me), member(&me)]).is_err());
    }

    #[test]
    fn web_safety_vector_and_verification_codes_only_match_the_intended_pair() {
        let me = id(1);
        let them = id(2);
        let number = safety_number(&me, &them).unwrap();
        let fixed = "42242 63039 46464 23105 13343 98447 69758 83113 15321 20993 37219 33664";
        assert_eq!(number, fixed.replace(' ', ""));
        assert_eq!(number, safety_number(&them, &me).unwrap());
        assert!(matches_pair(fixed, &me, &them, &number));
        assert!(!matches_pair(&number[..59], &me, &them, &number));
        let make = |a: &str, b: &str| card::verify_code(a, b, &[9; NONCE_LEN]).unwrap();
        assert!(matches_pair(&make(&them, &me), &me, &them, &number));
        for bad in [
            make(&me, &them),
            make(&id(3), &me),
            make(&them, &id(3)),
            "rcv1.bad".into(),
        ] {
            assert!(!matches_pair(&bad, &me, &them, &number));
        }
    }
}
