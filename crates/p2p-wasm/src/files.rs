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

use files::blocks::{self, Blocks};
use files::metadata::{self, Answer, Metadata};

fn index(i: f64) -> Option<u32> {
    (i.fract() == 0.0 && (0.0..=f64::from(u32::MAX)).contains(&i)).then_some(i as u32)
}

#[wasm_bindgen(js_name = partKey)]
pub fn part_key(root: &str, block: f64) -> Option<String> {
    Some(rchat_p2p::store::sealed::part_key(root, index(block)?))
}

#[wasm_bindgen(js_name = fileFits)]
pub fn fits(bytes: f64) -> bool {
    bytes.fract() == 0.0 && bytes >= 0.0 && blocks::fits(bytes as u64)
}

#[wasm_bindgen(js_name = fileBlockLength)]
pub fn block_length(bytes: f64, i: f64) -> Option<u32> {
    if !fits(bytes) {
        return None;
    }
    blocks::length(bytes as u64, index(i)?)
}

#[wasm_bindgen(js_name = fileCredit)]
pub fn credit(raw: f64) -> Option<u32> {
    metadata::credit(&serde_json::Value::from(raw))
}

#[wasm_bindgen(js_name = fileHashPage)]
pub fn hash_page(bytes: f64, data: &[u8], from: f64, limit: u32) -> Option<String> {
    if !fits(bytes) {
        return None;
    }
    metadata::page(bytes as u64, data, index(from)?, limit as usize).map(|v| v.to_string())
}

#[wasm_bindgen]
pub struct FileMetadata(Metadata);

#[wasm_bindgen]
impl FileMetadata {
    #[wasm_bindgen(constructor)]
    pub fn new(root: &str, bytes: f64, limit: u32) -> Result<Self, JsError> {
        if fits(bytes)
            && let Some(table) = Metadata::new(root, bytes as u64, limit as usize)
        {
            return Ok(Self(table));
        }
        Err(JsError::new("Invalid file metadata"))
    }

    pub fn offset(&self) -> u32 {
        self.0.offset()
    }

    #[wasm_bindgen(
        unchecked_return_type = "'more' | 'complete' | 'mismatch' | 'denied' | 'unavailable' | 'malformed'"
    )]
    pub fn receive(&mut self, answer: &str) -> String {
        let value = from_str(answer).unwrap_or_default();
        match self.0.receive(&value) {
            Answer::More => "more",
            Answer::Complete => "complete",
            Answer::Mismatch => "mismatch",
            Answer::Denied => "denied",
            Answer::Unavailable => "unavailable",
            Answer::Malformed => "malformed",
        }
        .into()
    }

    pub fn verified(self) -> Option<Vec<u8>> {
        self.0.verified()
    }
}

#[wasm_bindgen]
pub struct FileBlocks(Blocks);

#[wasm_bindgen]
impl FileBlocks {
    #[wasm_bindgen(constructor)]
    pub fn new(bytes: f64) -> Result<Self, JsError> {
        if fits(bytes)
            && let Some(b) = Blocks::new(bytes as u64)
        {
            return Ok(Self(b));
        }
        Err(JsError::new("Invalid file size"))
    }

    #[wasm_bindgen(getter)]
    pub fn size(&self) -> u32 {
        self.0.verified()
    }

    #[wasm_bindgen(getter)]
    pub fn pending(&self) -> u32 {
        self.0.pending()
    }

    #[wasm_bindgen(getter)]
    pub fn received(&self) -> f64 {
        self.0.received() as f64
    }

    pub fn reserve(&mut self) -> Option<u32> {
        self.0.reserve()
    }

    pub fn release(&mut self, i: f64) {
        if let Some(i) = index(i) {
            self.0.release(i);
        }
    }

    pub fn has(&self, i: f64) -> bool {
        index(i).is_some_and(|i| self.0.has(i))
    }

    pub fn add(&mut self, i: f64) {
        if let Some(i) = index(i) {
            self.0.stored(i);
        }
    }
}
