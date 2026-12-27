//! A client id can only name the same member's create in the same app and collection.

use super::{Actor, ApiError, App, collection, not_found};
use rchat_crypto::{Suite, hash, random};
use std::borrow::Cow;

const CROCKFORD: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

pub(super) fn make(
    app: &App,
    actor: &Actor,
    name: &str,
    cid: Option<&str>,
) -> Result<String, ApiError> {
    let bytes = match cid {
        None => random::array::<16>().map_err(ApiError::internal)?,
        Some(cid) => {
            if !(1..=64).contains(&cid.len())
                || !cid
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(ApiError::invalid("Invalid client id.", "cid"));
            }
            let tag = hash::hmac(
                Suite::DEFAULT.info().hash,
                &actor.pepper,
                &[
                    b"rchat-app-record-v1\0",
                    &app.id.to_be_bytes(),
                    actor.name.as_bytes(),
                    b"\0",
                    name.as_bytes(),
                    b"\0",
                    cid.as_bytes(),
                ],
            );
            tag[..16].try_into().expect("a 128-bit prefix")
        }
    };
    let number = u128::from_be_bytes(bytes);
    let mut id: String = name.chars().chain(std::iter::repeat('x')).take(2).collect();
    id.push('_');
    for i in (0..26).rev() {
        id.push(char::from(CROCKFORD[((number >> (5 * i)) & 31) as usize]));
    }
    Ok(id)
}

pub(super) fn resolve<'a>(app: &App, actor: &Actor, id: &'a str) -> Result<Cow<'a, str>, ApiError> {
    let Some(rest) = id.strip_prefix("cid:") else {
        return Ok(Cow::Borrowed(id));
    };
    let (name, cid) = rest.split_once(':').ok_or_else(not_found)?;
    collection(app, name)?;
    make(app, actor, name, Some(cid))
        .map(Cow::Owned)
        .map_err(|_| not_found())
}
