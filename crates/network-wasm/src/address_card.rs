use rchat_netcard::{Book, CARD_MAX};
use wasm_bindgen::prelude::*;

/// Check the caller's independently obtained CID against a local anchor.
/// The shared reader verifies the signature, date, protocol and permitted
/// addresses. Return descriptive fields only, never a transport instruction.
#[wasm_bindgen]
pub fn address_anchor(cid: &str, bytes: &[u8], now_secs: f64) -> Option<String> {
    if cid.len() > 128
        || bytes.len() > CARD_MAX
        || !(1.0..=9_007_199_254_740_991.0).contains(&now_secs)
        || now_secs.fract() != 0.0
    {
        return None;
    }
    let now = now_secs as i64;
    let book = Book::from_anchor_cid(cid, bytes, now).ok()?;
    let card = book.current(now)?;
    let (release, client, self_built) = card.build();
    Some(
        serde_json::json!({
            "primary": card.primary().as_str(),
            "instance":card.instance_id(),
            "signer":card.signer(),
            "sequence":card.seq().to_string(),
            "release":release,
            "client":client,
            "selfBuilt":self_built,
        })
        .to_string(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_a_file_hash_alone_does_not_approve_an_anchor() {
        let bytes = b"not an address card";
        let cid = rchat_netcard::raw_cid(bytes);
        assert!(address_anchor(&cid, bytes, 1_800_000_000.0).is_none());
        for value in [f64::NAN, -1.0, 0.0, 42.5, f64::INFINITY] {
            assert!(address_anchor(&cid, bytes, value).is_none());
        }
    }
}
