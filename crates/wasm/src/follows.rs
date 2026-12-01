use rchat_content::follows::{Intake, Writer};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn channel_takes(members: bool, webhooks: bool, followed: bool, writer: &str) -> bool {
    let writer = match writer {
        "member" => Writer::Member,
        "guest" => Writer::Guest,
        "frame" => Writer::Frame,
        "webhook" => Writer::Webhook,
        "follow" => Writer::Follow,
        "edit" => Writer::Edit,
        _ => return false,
    };
    Intake {
        members,
        webhooks,
        followed,
    }
    .takes(writer)
}
