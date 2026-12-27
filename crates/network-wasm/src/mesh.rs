mod peer;

use rchat_mesh::body::{self, Invalid, Message, Prepared, Target};
use rchat_mesh::{airtime, budget};
use wasm_bindgen::prelude::*;

/// Signed coded bytes left in one packet. A blank draft shows its full
/// allowance. Invalid text and replies have no budget. Only the length of
/// the reference matters here, and no frame or counter is made.
#[wasm_bindgen]
pub fn mesh_text_budget(text: &str, reply: &str) -> Option<i32> {
    let reply = match reply {
        "" => None,
        "mesh" => Some(Target::Mesh([0; 3], 0)),
        "event" => Some(Target::Event([0; 8])),
        id => Some(Target::Id(id.parse::<u64>().ok().filter(|&n| n > 0)?)),
    };
    if text.is_empty() {
        let overhead = body::encode(reply.as_ref(), body::RAW, &[]).len();
        return Some((budget::BODY_MAX - overhead) as i32);
    }
    if text.len() > budget::DECODED_MAX {
        return None;
    }
    let msg = Message::Text {
        text: text.to_owned(),
        reply,
    };
    match Prepared::new(&msg, matches!(reply, Some(Target::Event(_)))) {
        Ok(packet) => Some(packet.remaining() as i32),
        Err(Invalid::TooLong { excess }) => Some(-(excess as i32)),
        Err(_) => None,
    }
}

#[wasm_bindgen]
pub fn mesh_rate_secs(preset: &str) -> Option<u32> {
    airtime::PRESETS
        .iter()
        .find(|p| p.name == preset)
        .map(|p| p.rate_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_includes_the_encoded_reply_and_uses_the_packet_codec() {
        assert_eq!(mesh_text_budget("", ""), Some(176));
        assert_eq!(mesh_text_budget("", "mesh"), Some(169));
        assert_eq!(mesh_text_budget("", "event"), Some(167));
        assert_eq!(mesh_text_budget("", "128"), Some(173));
        assert_eq!(mesh_text_budget("", "0"), None);
        assert_eq!(mesh_text_budget("a", "mesh"), Some(168));
        assert_eq!(mesh_text_budget("   ", ""), None);
        assert_eq!(mesh_text_budget(&"a".repeat(4001), ""), None);
        assert!(mesh_text_budget(&"hello ".repeat(100), "").unwrap() > 0);
        let text = (1..=300).map(|i| i.to_string()).collect::<String>();
        assert!(mesh_text_budget(&text, "").unwrap() < 0);
        assert_eq!(mesh_rate_secs("LONG_FAST"), Some(120));
        assert_eq!(mesh_rate_secs("unknown"), None);
    }
}
