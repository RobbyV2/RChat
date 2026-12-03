//! The suite id in front of the bytes.

use crate::{Error, Suite};

pub(crate) fn tagged(suite: Suite, raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + raw.len());
    out.push(suite.id());
    out.extend_from_slice(raw);
    out
}

/// The suite a tagged object names, and the bytes after it.
pub(crate) fn split(bytes: &[u8]) -> Result<(Suite, &[u8]), Error> {
    let (id, raw) = bytes.split_first().ok_or(Error::Malformed)?;
    Ok((Suite::from_id(*id)?, raw))
}

pub(crate) fn exact<const N: usize>(raw: &[u8]) -> Result<[u8; N], Error> {
    raw.try_into().map_err(|_| Error::Malformed)
}
