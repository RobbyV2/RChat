//! Servers level 3. Convert the API view before signing a call or caching a
//! reply. Keep the bounded legacy representation when a Document would be
//! lossy or exceed the envelope limit. A marked Document must decode as one.
use crate::{
    limits::relay::BODY,
    pb::{CallRequest, CallResponse, JoinResponse, api},
};
use prost::Message;
use std::{borrow::Cow, mem};

impl CallRequest {
    /// Also request a structured response for operations with no input body.
    pub fn prefer_document(&mut self) {
        if self.document {
            return;
        }
        let encoded = if self.body.is_empty() {
            Vec::new()
        } else if let Some(bytes) = api::encode(&self.body, BODY) {
            bytes
        } else {
            return;
        };
        let original = mem::replace(&mut self.body, encoded);
        self.document = true;
        if self.encoded_len() > BODY {
            self.body = original;
            self.document = false;
        }
    }

    pub fn json_body(&self) -> Option<Cow<'_, [u8]>> {
        if self.document && !self.body.is_empty() {
            Some(Cow::Owned(api::decode(&self.body, BODY)?))
        } else {
            Some(Cow::Borrowed(&self.body))
        }
    }
}

impl CallResponse {
    pub fn prefer_document(&mut self) {
        let Some(mime) = self.headers.get_mut("content-type") else {
            return;
        };
        if !matches!(
            mime.as_str(),
            "application/json" | "application/json; charset=utf-8"
        ) {
            return;
        }
        let Some(encoded) = api::encode(&self.body, BODY) else {
            return;
        };
        let original = mem::replace(&mut self.body, encoded);
        let previous = mem::replace(mime, api::MEDIA_TYPE.into());
        if self.encoded_len() > BODY {
            self.body = original;
            self.headers.insert("content-type".into(), previous);
        }
    }

    /// The recipient validates the envelope and operation-specific JSON
    /// before using the view. Never forward the holder's headers as-is.
    pub fn into_json_body(self, requested: bool) -> Option<Vec<u8>> {
        if self
            .headers
            .get("content-type")
            .is_some_and(|v| v == api::MEDIA_TYPE)
        {
            if !requested {
                return None;
            }
            return api::decode(&self.body, BODY);
        }
        Some(self.body)
    }
}

impl JoinResponse {
    pub fn prefer_document(&mut self) {
        if self.document || self.server.is_empty() {
            return;
        }
        let Some(encoded) = api::encode(&self.server, BODY) else {
            return;
        };
        let original = mem::replace(&mut self.server, encoded);
        self.document = true;
        if self.encoded_len() > BODY {
            self.server = original;
            self.document = false;
        }
    }

    pub fn into_json_server(self, requested: bool) -> Option<Vec<u8>> {
        if self.document {
            if !requested {
                return None;
            }
            return api::decode(&self.server, BODY);
        }
        Some(self.server)
    }
}
