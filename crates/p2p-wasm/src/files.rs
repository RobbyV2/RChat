//! One gate per immutable snapshot of profiles and memberships. Only media
//! metadata crosses the boundary; the browser keeps the underlying Blob.
use rchat_p2p::files::{
    self,
    pictures::{Facts, Image},
};
use serde_json::{from_str, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct PictureGate(Facts);

#[wasm_bindgen]
impl PictureGate {
    #[wasm_bindgen(constructor)]
    pub fn new(facts: &str) -> Result<Self, JsError> {
        Ok(Self(from_str(facts)?))
    }

    pub fn candidate(&self, ik: &str, h: &str) -> bool {
        self.0.candidate(ik, h)
    }

    pub fn offers(&self, ik: &str, h: &str, stored: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.offers(
            ik,
            h,
            &from_str::<Vec<_>>(stored)?,
        ))?)
    }

    pub fn holders(&self, h: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.holders(h))?)
    }

    pub fn received(
        &self,
        ik: &str,
        h: &str,
        pixels: u32,
        animated: bool,
        bytes: u32,
        offers: &str,
    ) -> Result<String, JsError> {
        let image = if animated {
            Image::Animation
        } else {
            Image::Still(pixels)
        };
        Ok(to_string(&self.0.received(
            ik,
            h,
            image,
            bytes.into(),
            &from_str::<Vec<_>>(offers)?,
        ))?)
    }
}

#[wasm_bindgen(js_name = fileKeepOk)]
pub fn file_keep_ok(seconds: f64) -> bool {
    seconds.fract() == 0.0 && files::valid_keep(seconds as i64)
}

#[wasm_bindgen(js_name = filesExpired)]
pub fn files_expired(seconds: f64, at_ms: f64, now_ms: f64) -> bool {
    file_keep_ok(seconds)
        && at_ms.is_finite()
        && now_ms.is_finite()
        && files::expired(seconds as i64, at_ms as i64, now_ms as i64)
}
