//! Session signal readers. The browser keeps the WebRTC objects and all media.
use rchat_p2p::proto::{parse::Read, signal};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name=readPeerSignal)]
pub fn read(kind: &str, text: &str) -> String {
    let x = serde_json::from_str(text).unwrap_or(Value::Null);
    let frame = match kind {
        "payload" => return signal::payload(&x).unwrap_or(Value::Null).to_string(),
        "aud" | "vid" | "sfu" => {
            return signal::signed_part(kind, &x)
                .unwrap_or(Value::Null)
                .to_string();
        }
        "call" => "call",
        "rtc" => "rtc",
        "gvrtc" => "gvrtc",
        "gvkey" => "gvkey",
        "gvguest" => "gvguest",
        "gvoice" => "gvoice",
        "gvrefuse" => "gvrefuse",
        _ => return json!({"unknown":true}).to_string(),
    };
    match signal::read(frame, &x) {
        Ok(Read::Known(v)) => json!({"v":v}),
        Ok(Read::Newer) => json!({"unknown":true}),
        Err(s) => json!({"malformed":s.what()}),
    }
    .to_string()
}

use rchat_p2p::voice;
use serde_json::{from_str, to_string};

#[wasm_bindgen]
pub struct VoiceSeats(voice::Roster);

#[wasm_bindgen]
impl VoiceSeats {
    #[wasm_bindgen(constructor)]
    pub fn new(ttl: f64) -> VoiceSeats {
        Self(voice::Roster::new(ttl))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn apply(
        &mut self,
        room: String,
        ik: String,
        frame: &str,
        now: f64,
        direct: bool,
        skew: f64,
        observed_start: f64,
    ) -> Result<bool, JsError> {
        Ok(self.0.apply(
            room,
            ik,
            from_str(frame)?,
            voice::Arrival {
                now,
                direct,
                skew,
                observed_start,
            },
        ))
    }

    pub fn state(&self, room: &str, ik: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.state(room, ik, now))?)
    }
    pub fn entries(&self, room: &str, ch: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(
            &self.0.entries(room, ch, now).collect::<Vec<_>>(),
        )?)
    }
    pub fn count(&self, room: &str, ch: &str, now: f64) -> usize {
        self.0.entries(room, ch, now).count()
    }
    pub fn channel(&self, room: &str, ch: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.channel(room, ch, now))?)
    }
    pub fn channels(&self, room: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.channels(room, now))?)
    }
    pub fn demote(&mut self, room: &str, ik: &str) {
        self.0.demote(room, ik)
    }
    #[wasm_bindgen(js_name=roomsOf)]
    pub fn rooms_of(&self, ik: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.rooms_of(ik))?)
    }
    pub fn forget(&mut self, room: &str, ik: Option<String>, gone: bool) {
        self.0.forget(room, ik.as_deref(), gone)
    }
    pub fn prune(&mut self, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.prune(now))?)
    }
}

use rchat_p2p::proto::voice as signed;

#[wasm_bindgen(js_name=signVoice)]
pub fn sign_voice(sk: &[u8], ik: &str, frame: &str) -> Result<String, JsError> {
    let seed = sk.try_into().map_err(|_| JsError::new("bad key"))?;
    let value = signed::sign(seed, ik, from_str(frame)?)
        .ok_or_else(|| JsError::new("invalid voice announcement"))?;
    Ok(to_string(&value)?)
}

#[wasm_bindgen(js_name=verifyVoice)]
pub fn verify_voice(ik: &str, frame: &str) -> Result<String, JsError> {
    Ok(to_string(&signed::verify(ik, from_str(frame)?))?)
}
