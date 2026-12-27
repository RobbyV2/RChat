//! Local peer text. The caller owns the authenticated sender-key exchange
//! and commits the counter and device clock in IndexedDB before sealing.
use rchat_mesh::body::{Message, Prepared};
use rchat_mesh::frame::{self, Kind};
use rchat_mesh::instance::FUTURE_MINUTES;
use rchat_mesh::keys::{KeyId, Reader, Scope, room_mesh_topic};
use rchat_mesh::seal::{Advance, Authority, Node, Refused, Send, Store, frame_hash};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct PeerMeshKey {
    reader: Reader,
}

#[wasm_bindgen]
pub fn mesh_peer_key(salt: &[u8], key: &[u8], scope: &str, day: u32) -> Option<PeerMeshKey> {
    if day > 0xff_ffff / 1440 || salt == key {
        return None;
    }
    let salt: &[u8; 32] = salt.try_into().ok()?;
    let key: &[u8; 32] = key.try_into().ok()?;
    if *salt == [0; 32] || *key == [0; 32] {
        return None;
    }
    Some(PeerMeshKey {
        reader: Reader::room(salt, key, &Scope::parse(scope)?, day),
    })
}

fn minute(now: u32) -> Option<u32> {
    let n = u64::from(now).checked_sub(frame::EPOCH_UNIX)? / 60;
    (n <= 0xff_ffff).then_some(n as u32)
}

#[wasm_bindgen]
pub fn mesh_peer_day(now: u32) -> Option<u32> {
    Some(minute(now)? / 1440)
}

// The synchronous side of seal::Store may consume exactly the reservation
// the asynchronous transaction has already advanced past, never a new one.
struct Committed {
    key: KeyId,
    counter: u32,
    previous: u32,
    now: u32,
}

impl Store for Committed {
    fn reserve(
        &mut self,
        key: KeyId,
        update: impl FnOnce(Option<u64>, Option<u64>) -> Result<Advance, Refused>,
    ) -> Result<Advance, Refused> {
        if key != self.key {
            return Err(Refused::Persistence);
        }
        let n = u64::from(self.counter);
        let next = update(Some(n), Some(u64::from(self.previous)))?;
        if next.fields() != (n + 1, u64::from(self.now)) {
            return Err(Refused::Persistence);
        }
        Ok(next)
    }
}

#[wasm_bindgen]
impl PeerMeshKey {
    pub fn id(&self) -> Vec<u8> {
        self.reader.id().to_vec()
    }

    pub fn topic(&self) -> String {
        let address = self.reader.address();
        room_mesh_topic(address.route, address.day)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn seal_reserved(
        &self,
        text: &str,
        counter: u32,
        previous: u32,
        now: u32,
        interval: u32,
        consent: bool,
        licensed: bool,
    ) -> Option<Vec<u8>> {
        let node = Node::connected(consent, Some(licensed), interval).ok()?;
        let message = Message::Text {
            reply: None,
            text: text.to_owned(),
        };
        let prepared = Prepared::new(&message, true).ok()?;
        Send {
            node: &node,
            authority: Authority::Room,
            reader: &self.reader,
            highest_accepted: None,
            now_unix: u64::from(now),
        }
        .seal(
            &prepared,
            &mut Committed {
                key: self.reader.id(),
                counter,
                previous,
                now,
            },
        )
        .ok()
    }

    // Authentication proves only possession of the shared generation key.
    // Never promote an opened message to a signed event or a verified author.
    pub fn open_text(&self, frame: &[u8], now: u32) -> Option<String> {
        let current = minute(now)?;
        let head = frame::split(frame)?.head;
        if !head.p2p
            || head.kind != Kind::Msg as u8
            || head.minute > current.saturating_add(FUTURE_MINUTES)
            || head.day().abs_diff(current / 1440) > 1
        {
            return None;
        }
        let Message::Text { text, .. } = self.reader.open(frame)? else {
            return None;
        };
        Some(
            serde_json::json!({
                "text": text,
                "counter": head.counter,
                "minute": head.minute,
                "hash": frame_hash(frame),
            })
            .to_string(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_room_opens_a_current_authenticated_frame() {
        let now = frame::EPOCH_UNIX as u32 + 300;
        let key = mesh_peer_key(&[1; 32], &[2; 32], "p:room:channel", 0).unwrap();
        let seal =
            |last, yes, licensed| key.seal_reserved("text", 7, last, now, 120, yes, licensed);
        assert!(seal(0, true, true).is_none());
        assert!(seal(0, false, false).is_none());
        assert!(seal(now - 1, true, false).is_none());
        let mut packet = seal(0, true, false).unwrap();
        assert!(key.open_text(&packet, now).unwrap().contains("text"));
        assert!(key.open_text(&packet, now + 2 * 86400).is_none());
        let other = mesh_peer_key(&[1; 32], &[2; 32], "p:room:other", 0).unwrap();
        assert!(other.open_text(&packet, now).is_none());
        assert_eq!(key.id(), other.id());
        *packet.last_mut().unwrap() ^= 1;
        assert!(key.open_text(&packet, now).is_none());
    }
}
