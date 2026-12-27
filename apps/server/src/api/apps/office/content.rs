//! A record remains the source of truth. Text uses Y.Text "body". Sheet and
//! slide snapshots use the same history codec over their canonical JSON. They
//! can only be replaced through typed record validation, never by a raw patch.
use super::{Actor, ApiError, AppDocState, Field, StatusCode, Value, plain};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as BASE64};
use rchat_app_docs::{Document, EditError};
use sha2::{Digest, Sha256};
use yrs::updates::decoder::Decode;
use yrs::{ClientID, Doc, ReadTxn, StateVector, Text, Transact, Update};

pub(super) const MAX_CONTENT: usize = 16 << 20;
const ROOT: &str = "body";

pub(super) fn full() -> ApiError {
    ApiError::invalid_at(
        StatusCode::PAYLOAD_TOO_LARGE,
        "This document is full.",
        "value",
    )
}

pub(super) fn stale() -> ApiError {
    ApiError::conflict(
        StatusCode::CONFLICT,
        "This document changed. Reload it and try again.",
    )
}

fn text(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        _ => value.to_string(),
    }
}

pub(super) fn value(doc: &Document, string: bool) -> Result<Value, ApiError> {
    let text = doc.plain_text(ROOT).map_err(ApiError::internal)?;
    if string {
        Ok(Value::String(text))
    } else {
        serde_json::from_str(&text).map_err(ApiError::internal)
    }
}

// Allocate client zero exclusively to server changes. Its clock is kept
// across saves and restores so a restore is a forward edit to the live doc.
pub(super) fn replace(base: &[u8], value: &Value) -> Result<Vec<u8>, ApiError> {
    let new = text(value);
    if new.len() > MAX_CONTENT {
        return Err(full());
    }
    let before = Document::load([base]).map_err(ApiError::internal)?;
    let old = before.plain_text(ROOT).map_err(ApiError::internal)?;
    if old == new {
        return Ok(base.to_vec());
    }
    let (at, remove, insert) = plain::change(&old, &new);
    let doc = Doc::with_client_id(0);
    let body = doc.get_or_insert_text(ROOT);
    {
        let mut txn = doc.transact_mut();
        let update = Update::decode_v1(base).map_err(ApiError::internal)?;
        txn.apply_update(update).map_err(ApiError::internal)?;
        txn.state_vector()
            .get(&ClientID::new(0))
            .checked_add(insert.encode_utf16().count() as u32)
            .ok_or_else(full)?;
        if remove != 0 {
            body.remove_range(&mut txn, at, remove);
        }
        if !insert.is_empty() {
            body.insert(&mut txn, at, insert);
        }
    }
    let state = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    if state.len() > MAX_CONTENT {
        return Err(full());
    }
    Ok(state)
}

pub(super) fn patch(base: &[u8], encoded: &str) -> Result<(Value, Vec<u8>), ApiError> {
    let invalid = || ApiError::invalid("Expected a plain text update for body.", "update");
    let update = BASE64.decode(encoded).map_err(|_| invalid())?;
    if !plain::is_text(&update) {
        return Err(invalid());
    }
    let doc = Document::load([base]).map_err(ApiError::internal)?;
    let after = doc.with_edit(&update, MAX_CONTENT).map_err(|e| match e {
        EditError::Full => full(),
        EditError::Invalid => invalid(),
        EditError::Gap | EditError::Reload => stale(),
    })?;
    Ok((
        value(&after, true)?,
        after.compact().map_err(ApiError::internal)?,
    ))
}

impl Field {
    pub(super) fn response(
        self,
        actor: &Actor,
        uid: i64,
        state: &[u8],
        since: Option<&str>,
        reset: bool,
    ) -> Result<AppDocState, ApiError> {
        let doc = Document::load([state]).map_err(ApiError::internal)?;
        let invalid = || ApiError::invalid("Invalid document state vector.", "since");
        let vector = doc.state_vector().map_err(ApiError::internal)?;
        let since = since
            .map(|s| BASE64.decode(s).map_err(|_| invalid()))
            .transpose()?;
        let update = match since {
            Some(ref since) => {
                let diff = doc.state_since(since).map_err(|_| invalid())?;
                if reset { state.to_owned() } else { diff }
            }
            None => state.to_owned(),
        };
        Ok(AppDocState {
            version: self.version,
            base: self.edit_base(actor, uid)?,
            value: self.value,
            state: hex::encode(Sha256::digest(state)),
            vector: BASE64.encode(vector),
            update: BASE64.encode(update),
            reset,
        })
    }
}
