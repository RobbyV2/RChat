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
    pub fn starts(&self, room: &str, ch: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.starts(room, ch, now))?)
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

use rchat_p2p::calls;

#[wasm_bindgen]
#[derive(Default)]
pub struct CallAdmission(calls::Admission);

#[wasm_bindgen]
impl CallAdmission {
    #[wasm_bindgen(constructor)]
    pub fn new() -> CallAdmission {
        Self::default()
    }
    pub fn ring(&mut self, peer: String, now: f64, max: usize) -> bool {
        self.0.ring(peer, now, max)
    }
    pub fn unknown(
        &mut self,
        session: usize,
        id: String,
        now: f64,
        max: usize,
        remember: usize,
    ) -> bool {
        self.0.unknown(session, id, now, max, remember)
    }
}

#[wasm_bindgen]
pub struct DirectCall(calls::Call<JsValue>);

#[wasm_bindgen]
impl DirectCall {
    #[wasm_bindgen(constructor)]
    pub fn new(
        id: String,
        room: String,
        peer: String,
        video: bool,
        start: f64,
        source: Option<String>,
    ) -> DirectCall {
        Self(calls::Call::new(id, room, peer, video, start, source))
    }
    pub fn active(&self) -> bool {
        self.0.active()
    }
    pub fn bound(&self) -> bool {
        self.0.bound()
    }
    pub fn matches(&self, peer: &str, dk: &str) -> bool {
        self.0.matches(peer, dk)
    }
    pub fn view(&self) -> String {
        self.0.view().to_string()
    }
    pub fn pending(&self, now: f64) -> String {
        self.0.pending(now).to_string()
    }
    pub fn log(&self, outcome: &str, now: f64) -> String {
        self.0.log(outcome, now).to_string()
    }
    pub fn incoming(&self, id: &str, peer: &str) -> String {
        self.0.incoming(id, peer).into()
    }
    pub fn control(&mut self, id: &str, peer: &str, dk: &str, op: &str) -> String {
        self.0.control(id, peer, dk, op).into()
    }
    pub fn rtc(&mut self, id: &str, peer: &str, dk: &str, frame: JsValue, max: usize) -> String {
        self.0.rtc(id, peer, dk, frame, max).into()
    }
    pub fn activate(&mut self, now: f64) -> Vec<JsValue> {
        self.0.activate(now)
    }
}

#[wasm_bindgen(js_name=recoverCall)]
pub fn recover_call(id: &str, video: bool, since: Option<f64>, now: f64) -> String {
    calls::log(id, video, "ended", since, now).to_string()
}

#[wasm_bindgen]
pub struct VoiceCapacity(voice::Capacity);

#[wasm_bindgen]
impl VoiceCapacity {
    #[wasm_bindgen(constructor)]
    pub fn new(
        limit: usize,
        me: String,
        joined: f64,
        incumbents: &str,
    ) -> Result<VoiceCapacity, JsError> {
        Ok(Self(voice::Capacity::new(
            limit,
            me,
            joined,
            from_str(incumbents)?,
        )))
    }
    pub fn refresh(&mut self, limit: usize, present: &str) -> Result<(), JsError> {
        self.0.refresh(limit, from_str(present)?);
        Ok(())
    }
    pub fn has(&self, ik: &str) -> bool {
        self.0.has(ik)
    }
    pub fn over(&self) -> bool {
        self.0.over()
    }
    pub fn limit(&self) -> usize {
        self.0.limit
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct VoiceBudget(voice::Budget);

#[wasm_bindgen]
impl VoiceBudget {
    #[wasm_bindgen(constructor)]
    pub fn new() -> VoiceBudget {
        Self::default()
    }
    pub fn receive(&mut self, now: f64, rate: f64, burst: f64) -> bool {
        self.0.receive(now, rate, burst)
    }
    pub fn send(&mut self, now: f64, max: usize) -> bool {
        self.0.send(now, max)
    }
}
