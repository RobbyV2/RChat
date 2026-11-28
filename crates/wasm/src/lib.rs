use wasm_bindgen::prelude::*;

pub mod perms;
pub mod reports;

#[wasm_bindgen(start)]
pub fn init_panic_hook() {
    console_error_panic_hook::set_once();
}

fn join_mode(mode: &str) -> Option<rchat_place::join::Mode> {
    rchat_place::join::Mode::parse(mode)
}

/// Whether a server of `mode` lets someone in with `proof` (`none`, `code`, `password` or
/// `contact`). An unknown mode or proof lets nobody in.
#[wasm_bindgen]
pub fn place_join_admits(mode: &str, proof: &str) -> bool {
    use rchat_place::join::{Proof, admits};
    let proof = match proof {
        "none" => Proof::None,
        "code" => Proof::Code,
        "password" => Proof::Password,
        "contact" => Proof::Contact,
        _ => return false,
    };
    join_mode(mode).is_some_and(|m| admits(m, proof))
}

/// What switching from `from` to `to` does: 1 revokes the invites made so far, 2 makes an
/// invite link of its own.
#[wasm_bindgen]
pub fn place_join_switch(from: &str, to: &str) -> u8 {
    match (join_mode(from), join_mode(to)) {
        (Some(from), Some(to)) => {
            let s = rchat_place::join::switch(from, to);
            u8::from(s.revoke_codes) | (u8::from(s.standing_link) << 1)
        }
        _ => 0,
    }
}

/// Whether a server of `mode` may be listed in search.
#[wasm_bindgen]
pub fn place_join_listable(mode: &str) -> bool {
    join_mode(mode).is_some_and(rchat_place::join::listable)
}

/// The first thing wrong with a P2P room's listing in server search, or nothing when it is
/// fine. `peers` holds one peer id per line.
#[wasm_bindgen]
pub fn place_listing_check(
    room: &str,
    name: &str,
    about: &str,
    by: &str,
    mode: &str,
    peers: &str,
) -> Option<String> {
    let Some(mode) = join_mode(mode) else {
        return Some("Invalid mode".to_string());
    };
    let peers: Vec<String> = peers.lines().map(str::to_string).collect();
    rchat_place::listing::check(&rchat_place::listing::Listing {
        room,
        name,
        about,
        by,
        mode,
        peers: &peers,
    })
    .err()
    .map(str::to_string)
}

/// The most characters of the lister's name a listing takes.
#[wasm_bindgen]
pub fn place_listing_by_max() -> u32 {
    rchat_place::listing::BY_MAX as u32
}

/// `color` as a server keeps it, or nothing when it is not a valid color.
#[wasm_bindgen]
pub fn place_color(color: &str) -> Option<String> {
    rchat_place::colors::clean(color)
}

#[wasm_bindgen]
pub fn mask_profanity(text: &str) -> String {
    rchat_profanity::mask(text)
}

#[wasm_bindgen]
pub fn mask_file_name(name: &str) -> String {
    rchat_profanity::mask_file_name(name)
}

#[wasm_bindgen]
pub fn is_profane(text: &str) -> bool {
    rchat_profanity::is_profane(text, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = "../../apps/web/app/lib/__tests__/fixtures/profanity.json";

    fn fixture() -> serde_json::Value {
        rchat_profanity::SAMPLES
            .lines()
            .map(|text| {
                serde_json::json!({
                    "file_name": mask_file_name(text),
                    "text": text,
                    "masked": mask_profanity(text),
                    "profane": is_profane(text),
                })
            })
            .collect()
    }

    // `UPDATE_FIXTURES=1 cargo test -p rust-next-wasm` rewrites the bun fixture (then prettier it).
    #[test]
    fn bun_fixture_matches_the_matcher() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(FIXTURE);
        let want = fixture();
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            let text = serde_json::to_string_pretty(&want).expect("json");
            std::fs::write(&path, text + "\n").expect("write fixture");
        }
        let got: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture"))
                .expect("fixture json");
        assert_eq!(
            got, want,
            "run UPDATE_FIXTURES=1 cargo test -p rust-next-wasm"
        );
    }
}
