use wasm_bindgen::prelude::*;

pub mod content;
pub mod features;
pub mod follows;
pub mod identity;
pub mod notify;
pub mod perms;
pub mod publication;
pub mod reconnect;
pub mod reports;
pub mod route;
pub mod subscription;
pub mod trust;

#[wasm_bindgen(start)]
pub fn init_panic_hook() {
    console_error_panic_hook::set_once();
}

/// The canonical JSON of a JSON text: the bytes signed P2P records are hashed and signed over.
/// Nothing when the value has none (a fraction, a number out of range, text that is not NFC).
#[wasm_bindgen]
pub fn canonical_json(text: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    rchat_p2p_proto::canonical::canonical(&value)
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

/// How a place shows a connected member: bit 0 set when they show online, and in the next two
/// bits 0 when their account-wide setting decides, 1 when the place shows them whenever they are
/// connected, 2 when it never does. `can_hide` is whether the place lets members appear offline;
/// an unknown `choice` reads as the default.
#[wasm_bindgen]
pub fn place_presence(can_hide: bool, choice: &str, appear_offline: bool) -> u8 {
    use rchat_place::presence::{Choice, Showing, showing, shown};
    let showing = showing(can_hide, Choice::parse(choice).unwrap_or_default());
    let how = match showing {
        Showing::Account => 0,
        Showing::Always => 1,
        Showing::Never => 2,
    };
    u8::from(shown(showing, appear_offline)) | how << 1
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

fn invite_side(side: &str) -> rchat_place::invites::Side {
    match side {
        "p2p" => rchat_place::invites::Side::P2p,
        _ => rchat_place::invites::Side::Hosted,
    }
}

/// The lifetimes the invite dialog offers on `side` (`hosted` or `p2p`), as JSON
/// `[{label, secs}]` (`secs` null: never), and the default's index.
#[wasm_bindgen]
pub fn place_invite_lifetimes(side: &str) -> String {
    let choices: Vec<serde_json::Value> = rchat_place::invites::lifetimes(invite_side(side))
        .iter()
        .map(|l| serde_json::json!({"label": l.label, "secs": l.secs}))
        .collect();
    serde_json::json!({
        "choices": choices,
        "default": rchat_place::invites::DEFAULT_LIFETIME,
        "uses": rchat_place::invites::USES,
    })
    .to_string()
}

/// Why a link doesn't work for now (`maker_left`, `maker_cant_invite`), or nothing. `maker`:
/// `member`, `gone` or `not_named`.
#[wasm_bindgen]
pub fn place_invite_stopped(maker: &str, may_invite: bool) -> Option<String> {
    use rchat_place::invites::{MakerState, Stop, stopped};
    let m = match maker {
        "member" => MakerState::Member { may_invite },
        "gone" => MakerState::Gone,
        _ => MakerState::NotNamed,
    };
    stopped(m).map(|s| {
        match s {
            Stop::MakerLeft => "maker_left",
            Stop::MakerCantInvite => "maker_cant_invite",
        }
        .to_string()
    })
}

/// The id of the link the dialog shows again, of `rows` (JSON `[{id, expires_at, max_uses, uses,
/// channel, guests_only, live}]`), for the landing `channel`, at `now` (seconds).
#[wasm_bindgen]
pub fn place_invite_reusable(rows: &str, channel: Option<String>, now: f64) -> Option<f64> {
    let rows: Vec<rchat_place::invites::Own> = serde_json::from_str(rows).ok()?;
    rchat_place::invites::reusable(&rows, channel.as_deref(), now as i64).map(|o| o.id as f64)
}

/// When a pause asked for at `now` ends, as JSON `{until}` (null: until resumed), or `{}` for
/// hours that are no choice. `hours` left out: until resumed.
#[wasm_bindgen]
pub fn place_invite_pause_until(hours: Option<u8>, now: f64) -> String {
    use rchat_place::invites::{PauseFor, pause_until};
    let p = hours.map_or(PauseFor::UntilResumed, PauseFor::Hours);
    match pause_until(p, now as i64) {
        Ok(until) => serde_json::json!({ "until": until }).to_string(),
        Err(_) => "{}".to_string(),
    }
}

/// Whether invites are paused at `now`.
#[wasm_bindgen]
pub fn place_invite_paused(at: Option<f64>, until: Option<f64>, now: f64) -> bool {
    rchat_place::invites::paused(at.map(|a| a as i64), until.map(|u| u as i64), now as i64)
}

/// A custom code as servers keep it, as JSON `{code}`, or `{why, text}` when it is refused.
#[wasm_bindgen]
pub fn place_invite_custom_code(raw: &str) -> String {
    match rchat_place::invites::custom_code(raw) {
        Ok(code) => serde_json::json!({ "code": code }).to_string(),
        Err(why) => serde_json::json!({ "why": why.as_str(), "text": why.text() }).to_string(),
    }
}

/// The channel a link lands in, or nothing for the server's default landing.
#[wasm_bindgen]
pub fn place_invite_landing(channel: Option<String>, viewable: bool) -> Option<String> {
    match rchat_place::invites::landing(channel.as_deref(), viewable) {
        rchat_place::invites::Landing::Channel(ch) => Some(ch.to_string()),
        rchat_place::invites::Landing::Default => None,
    }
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

    #[cfg(target_arch = "wasm32")]
    wasm_bindgen_test::wasm_bindgen_test_configure!(run_in_browser);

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

    // `UPDATE_FIXTURES=1 cargo test -p rchat-wasm` rewrites the bun fixture (then prettier it).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn bun_fixture_matches_the_matcher() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/web/app/lib/__tests__/fixtures/profanity.json");
        let want = fixture();
        if std::env::var_os("UPDATE_FIXTURES").is_some() {
            let text = serde_json::to_string_pretty(&want).expect("json");
            std::fs::write(&path, text + "\n").expect("write fixture");
        }
        let got: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("read fixture"))
                .expect("fixture json");
        assert_eq!(got, want, "run UPDATE_FIXTURES=1 cargo test -p rchat-wasm");
    }

    #[cfg(target_arch = "wasm32")]
    #[wasm_bindgen_test::wasm_bindgen_test]
    fn browser_matches_the_same_fixture() {
        let expected: serde_json::Value = serde_json::from_str(include_str!(
            "../../../apps/web/app/lib/__tests__/fixtures/profanity.json"
        ))
        .expect("fixture json");
        assert_eq!(fixture(), expected);
    }
}

/// A card that can be saved to a room, or its invite-only projection.
#[wasm_bindgen]
pub fn place_preview(raw: &str, invite: bool) -> Option<String> {
    if raw.len() > 8192 {
        return None;
    }
    let layout = serde_json::from_str::<rchat_place::preview::PreviewLayout>(raw)
        .ok()?
        .check()?;
    if invite {
        serde_json::to_string(&layout.for_invite()).ok()
    } else {
        serde_json::to_string(layout.layout()).ok()
    }
}
