//! Frames, the session handshake and what a session computes, for the page. Byte strings cross
//! as byte arrays; results with several parts cross as JSON with bytes in base64url.

use rchat_p2p::proto::bytes::{b64u, from_b64u};
use rchat_p2p::proto::frames::{self, FrameError};
use rchat_p2p::proto::handshake::{self, Established, Me, Remote};
use rchat_p2p::proto::keys::KeyPair;
use rchat_p2p::proto::rng::SystemRng;
use rchat_p2p::proto::session::{self, Rate, Rekey, Role, Step};
use serde_json::{Value, json};
use wasm_bindgen::prelude::*;

fn err(e: FrameError) -> JsError {
    JsError::new(e.text())
}

fn counter(x: f64) -> Result<u64, JsError> {
    match x >= 0.0 && x.fract() == 0.0 && x <= frames::COUNTER_MAX as f64 {
        true => Ok(x as u64),
        false => Err(JsError::new("counter out of range")),
    }
}

fn key32(key: &[u8]) -> Result<[u8; 32], JsError> {
    key.try_into().map_err(|_| JsError::new("bad key"))
}

#[wasm_bindgen(js_name = encodeFrame)]
pub fn encode_frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    frames::encode_frame(kind, payload)
}

/// The type of a frame whose header and length hold.
#[wasm_bindgen(js_name = frameType)]
pub fn frame_type(raw: &[u8]) -> Result<u8, JsError> {
    frames::decode_frame(raw).map(|(kind, _)| kind).map_err(err)
}

#[wasm_bindgen(js_name = gcmSeal)]
pub fn gcm_seal(key: &[u8], nonce: &[u8], pt: &[u8]) -> Result<Vec<u8>, JsError> {
    let nonce: [u8; 12] = nonce.try_into().map_err(|_| JsError::new("bad nonce"))?;
    Ok(frames::gcm_seal(&key32(key)?, &nonce, pt))
}

#[wasm_bindgen(js_name = gcmOpen)]
pub fn gcm_open(key: &[u8], nonce: &[u8], ct: &[u8]) -> Result<Vec<u8>, JsError> {
    let nonce: [u8; 12] = nonce.try_into().map_err(|_| JsError::new("bad nonce"))?;
    frames::gcm_open(&key32(key)?, &nonce, ct).ok_or_else(|| JsError::new("did not decrypt"))
}

#[wasm_bindgen(js_name = dataPayload)]
pub fn data_payload(epoch: u8, at: f64, ct: &[u8]) -> Result<Vec<u8>, JsError> {
    Ok(frames::data_payload(epoch, counter(at)?, ct))
}

/// `{epoch, counter}` of a data frame's payload; its ciphertext is what follows the header.
#[wasm_bindgen(js_name = parseData)]
pub fn parse_data(payload: &[u8]) -> Result<String, JsError> {
    let (epoch, at, _) = frames::parse_data(payload).map_err(err)?;
    Ok(json!({ "epoch": epoch, "counter": at }).to_string())
}

/// The chunks of a message, as JSON base64url texts.
#[wasm_bindgen]
pub fn chunk(msg: &[u8]) -> Result<String, JsError> {
    let parts = frames::chunk(msg).map_err(err)?;
    Ok(json!(parts.iter().map(|p| b64u(p)).collect::<Vec<_>>()).to_string())
}

/// Nothing when the bytes are a message, else why not.
#[wasm_bindgen(js_name = messageFault)]
pub fn message_fault(bytes: &[u8]) -> Option<String> {
    frames::decode_message(bytes)
        .err()
        .map(|e| e.text().to_string())
}

#[wasm_bindgen(js_name = readCaps)]
pub fn read_caps(x: Option<String>) -> Option<String> {
    let value = x.map(|t| serde_json::from_str::<Value>(&t).unwrap_or(Value::Null));
    frames::read_caps(value.as_ref()).map(|c| json!(c).to_string())
}

/// The key of one direction of a bulk pipe.
#[wasm_bindgen(js_name = pipeKey)]
pub fn pipe_key(key: &[u8], salt: &[u8]) -> Vec<u8> {
    session::pipe_key(key, salt).to_vec()
}

/// One direction of a key epoch.
#[wasm_bindgen]
pub struct FrameCipher {
    cipher: frames::Cipher,
}

#[wasm_bindgen]
impl FrameCipher {
    #[wasm_bindgen(constructor)]
    pub fn new(key: &[u8]) -> Result<FrameCipher, JsError> {
        Ok(FrameCipher {
            cipher: frames::Cipher::new(key32(key)?),
        })
    }

    pub fn counter(&self) -> f64 {
        self.cipher.counter() as f64
    }

    pub fn bytes(&self) -> f64 {
        self.cipher.bytes as f64
    }

    /// The ciphertext, sealed under the next counter (which [`FrameCipher::counter`] gave).
    pub fn seal(&mut self, pt: &[u8]) -> Result<Vec<u8>, JsError> {
        self.cipher.seal(pt).map(|(_, ct)| ct).map_err(err)
    }

    pub fn open(&mut self, at: f64, ct: &[u8]) -> Result<Vec<u8>, JsError> {
        self.cipher.open(counter(at)?, ct).map_err(err)
    }
}

/// Puts the chunks of one message back together.
#[wasm_bindgen]
pub struct Reassembler {
    r: frames::Reassembler,
}

#[wasm_bindgen]
impl Reassembler {
    #[wasm_bindgen(constructor)]
    pub fn new(max: Option<f64>) -> Reassembler {
        Reassembler {
            r: match max {
                Some(m) => frames::Reassembler::new(m as usize),
                None => frames::Reassembler::default(),
            },
        }
    }

    pub fn push(&mut self, pt: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
        self.r.push(pt).map_err(err)
    }
}

fn me_of(text: &str) -> Result<Me, JsError> {
    let v: Value = serde_json::from_str(text).map_err(|_| JsError::new("bad device"))?;
    let seed = v["dk"]
        .as_str()
        .and_then(from_b64u)
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .ok_or_else(|| JsError::new("bad device key"))?;
    let hybrid = match &v["hybrid"] {
        Value::Object(h) => {
            let up = h
                .get("up")
                .and_then(Value::as_str)
                .and_then(from_b64u)
                .ok_or_else(|| JsError::new("bad statement"))?;
            Some((up, h.get("hcert").cloned().unwrap_or(Value::Null)))
        }
        _ => None,
    };
    Ok(Me {
        dk: KeyPair::from_seed(seed),
        cert: v["cert"].clone(),
        peer: v["peer"].as_str().unwrap_or("").to_string(),
        hybrid,
    })
}

fn remote_json(r: &Remote) -> Value {
    json!({ "cert": r.cert, "ik": r.ik, "dk": r.dk, "hk": r.hk })
}

fn established(e: &Established) -> Value {
    json!({ "remote": remote_json(&e.remote), "version": e.version })
}

/// What one session computes: its handshake, keys, frames, rate and rekeys.
#[wasm_bindgen]
pub struct SessionCore {
    core: session::SessionCore,
}

#[wasm_bindgen]
impl SessionCore {
    /// `me`: `{dk, cert, peer, hybrid: {up, hcert} | null}` with the seed and statement in
    /// base64url.
    #[wasm_bindgen(constructor)]
    pub fn new(
        initiator: bool,
        me: &str,
        peer: &str,
        offer: u8,
        frames_per_sec: f64,
        frame_burst: f64,
        now: f64,
    ) -> Result<SessionCore, JsError> {
        let role = match initiator {
            true => Role::Initiator,
            false => Role::Responder,
        };
        let rate = Rate {
            frames_per_sec,
            frame_burst,
        };
        Ok(SessionCore {
            core: session::SessionCore::new(role, me_of(me)?, peer, offer, rate, now as i64),
        })
    }

    pub fn start(&mut self) -> Option<Vec<u8>> {
        self.core.start(&SystemRng)
    }

    /// `{send}`, `{done, send?, remote, version}` or `{fail}`.
    pub fn handshake(&mut self, kind: u8, payload: &[u8]) -> String {
        let out = match self.core.handshake(kind, payload, &SystemRng) {
            Step::Send(bytes) => json!({ "send": b64u(&bytes) }),
            Step::Done(send, est) => {
                let mut out = established(&est);
                out["done"] = true.into();
                if let Some(send) = send {
                    out["send"] = b64u(&send).into();
                }
                out
            }
            Step::Fail => json!({ "fail": true }),
        };
        out.to_string()
    }

    pub fn install(&mut self, now: f64) {
        self.core.install(now as i64);
    }

    pub fn open(&mut self, payload: &[u8]) -> Result<Vec<u8>, JsError> {
        self.core.open(payload).map_err(err)
    }

    /// The bytes of the message a chunk completes.
    pub fn assemble(&mut self, pt: &[u8]) -> Result<Option<Vec<u8>>, JsError> {
        self.core
            .assemble(pt)
            .map(|m| m.map(|(_, bytes)| bytes))
            .map_err(err)
    }

    /// The data frames of a message, as JSON base64url texts.
    pub fn seal(&mut self, msg: &[u8]) -> Result<String, JsError> {
        let parts = self.core.seal(msg).map_err(err)?;
        Ok(json!(parts.iter().map(|p| b64u(p)).collect::<Vec<_>>()).to_string())
    }

    /// The data payload of one chunk plaintext as it is, under the current keys.
    #[wasm_bindgen(js_name = sealChunk)]
    pub fn seal_chunk(&mut self, pt: &[u8]) -> Result<Vec<u8>, JsError> {
        self.core.seal_chunk(pt).map_err(err)
    }

    pub fn throttle(&mut self, now: f64) -> f64 {
        self.core.throttle(now as i64)
    }

    #[wasm_bindgen(js_name = needsRekey)]
    pub fn needs_rekey(&self, now: f64, rekey_ms: f64, rekey_bytes: f64) -> bool {
        self.core
            .needs_rekey(now as i64, rekey_ms as i64, rekey_bytes as u64)
    }

    pub fn rekeying(&self) -> bool {
        self.core.rekeying()
    }

    #[wasm_bindgen(js_name = rekeyGen)]
    pub fn rekey_gen(&self) -> u32 {
        self.core.rekey_gen
    }

    pub fn rekey(&mut self) -> Option<Vec<u8>> {
        self.core.rekey(&SystemRng)
    }

    /// `{send: {t, h}}`, `{done, send?: {t, h}}`, `{unentitled}` or `{fail}`.
    #[wasm_bindgen(js_name = onRekey)]
    pub fn on_rekey(&mut self, t: &str, h: &[u8]) -> String {
        let out = match self.core.on_rekey(t, h, &SystemRng) {
            Rekey::Send(t, h) => json!({ "send": { "t": t, "h": b64u(&h) } }),
            Rekey::Done(send) => match send {
                Some((t, h)) => json!({ "done": true, "send": { "t": t, "h": b64u(&h) } }),
                None => json!({ "done": true }),
            },
            Rekey::Unentitled => json!({ "unentitled": true }),
            Rekey::Fail => json!({ "fail": true }),
        };
        out.to_string()
    }

    #[wasm_bindgen(js_name = switchKeys)]
    pub fn switch_keys(&mut self, now: f64) {
        self.core.switch_keys(now as i64);
    }

    pub fn end(&mut self) {
        self.core.end();
    }

    pub fn epoch(&self) -> i32 {
        self.core.epoch().map_or(-1, i32::from)
    }

    #[wasm_bindgen(js_name = hasKeys)]
    pub fn has_keys(&self) -> bool {
        self.core.has_keys()
    }

    pub fn answered(&self) -> bool {
        self.core.answered
    }

    /// The bulk keys of a key epoch: the send key, then the receive key.
    #[wasm_bindgen(js_name = bulkKeys)]
    pub fn bulk_keys(&self, epoch: u8) -> Option<Vec<u8>> {
        self.core
            .bulk_keys(epoch)
            .map(|(send, recv)| [send, recv].concat())
    }
}

fn purpose_of(name: &str) -> handshake::Purpose {
    match name {
        "rekey" => handshake::Purpose::Rekey,
        _ => handshake::Purpose::Peer,
    }
}

fn keys_json(e: &Established) -> Value {
    let mut out = established(e);
    out["keys"] = json!({
        "send": b64u(&e.keys.send), "recv": b64u(&e.keys.recv),
        "bulkSend": b64u(&e.keys.bulk_send), "bulkRecv": b64u(&e.keys.bulk_recv),
    });
    out
}

fn hs_err(e: handshake::HandshakeError) -> JsError {
    JsError::new(e.text())
}

/// The dialing side of a handshake.
#[wasm_bindgen]
pub struct HsInitiator {
    i: handshake::Initiator,
}

#[wasm_bindgen]
impl HsInitiator {
    #[wasm_bindgen(constructor)]
    pub fn new(me: &str, dialed: &str, purpose: &str, version: u8) -> Result<HsInitiator, JsError> {
        Ok(HsInitiator {
            i: handshake::Initiator::new(
                me_of(me)?,
                dialed,
                purpose_of(purpose),
                version,
                &SystemRng,
            ),
        })
    }

    pub fn version(&self) -> u8 {
        self.i.version
    }

    pub fn h1(&mut self) -> Vec<u8> {
        self.i.h1()
    }

    #[wasm_bindgen(js_name = agreeH1)]
    pub fn agree_h1(&mut self, bytes: &[u8]) {
        self.i.agree_h1(bytes.to_vec());
    }

    /// `{h3, remote, version, keys}`.
    pub fn h2(&mut self, bytes: &[u8]) -> Result<String, JsError> {
        let (est, h3) = self.i.h2(bytes).map_err(hs_err)?;
        let mut out = keys_json(&est);
        out["h3"] = b64u(&h3).into();
        Ok(out.to_string())
    }
}

/// The dialed side of a handshake.
#[wasm_bindgen]
pub struct HsResponder {
    r: handshake::Responder,
}

#[wasm_bindgen]
impl HsResponder {
    #[wasm_bindgen(constructor)]
    pub fn new(
        me: &str,
        from: &str,
        purpose: &str,
        versions: &[u8],
    ) -> Result<HsResponder, JsError> {
        Ok(HsResponder {
            r: handshake::Responder::new(
                me_of(me)?,
                from,
                purpose_of(purpose),
                versions,
                &SystemRng,
            ),
        })
    }

    pub fn h1(&mut self, bytes: &[u8]) -> Result<Vec<u8>, JsError> {
        self.r.h1(bytes, &SystemRng).map_err(hs_err)
    }

    /// `{remote, version, keys}`.
    pub fn h3(&mut self, bytes: &[u8]) -> Result<String, JsError> {
        self.r
            .h3(bytes)
            .map(|e| keys_json(&e).to_string())
            .map_err(hs_err)
    }
}
