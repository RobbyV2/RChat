//! The draft HTTP Signatures format used by ActivityPub implementations.
//! Keep the list order from the signer. Each field must have one value.
use super::*;
use axum::http::{HeaderName, uri::Authority};
use std::time::UNIX_EPOCH;

const TARGET: &str = "(request-target)";
pub(super) const GET: &str = "(request-target) host date";
pub(super) const POST: &str = "(request-target) host date digest";
const MAX_SKEW: u64 = 300;

fn one<'a>(headers: &'a HeaderMap, name: &str) -> Result<&'a str, ApiError> {
    let mut values = headers.get_all(name).iter();
    let value = values
        .next()
        .ok_or_else(invalid)?
        .to_str()
        .map_err(|_| invalid())?;
    if values.next().is_some() || value.len() > 8192 {
        return Err(invalid());
    }
    Ok(value.trim_matches([' ', '\t']))
}

pub(super) struct Signature<'a> {
    pub id: &'a str,
    pub fields: &'a str,
    pub bytes: Vec<u8>,
}

/// Accept the Signature header or the Signature authorization scheme, never
/// both. Commas and equals signs inside quoted key URLs are data.
pub(super) fn parse(headers: &HeaderMap) -> Result<Signature<'_>, ApiError> {
    let mut rest = match (
        headers.contains_key("signature"),
        headers.contains_key("authorization"),
    ) {
        (true, false) => one(headers, "signature")?,
        (false, true) => {
            let (scheme, parameters) = one(headers, "authorization")?
                .split_once(' ')
                .ok_or_else(invalid)?;
            if !scheme.eq_ignore_ascii_case("Signature") {
                return Err(invalid());
            }
            parameters
        }
        _ => return Err(invalid()),
    };
    let (mut id, mut fields, mut signature, mut algorithm) = (None, None, None, None);
    loop {
        let (name, value) = rest.split_once('=').ok_or_else(invalid)?;
        let field = match name.trim().to_ascii_lowercase().as_str() {
            "keyid" => &mut id,
            "headers" => &mut fields,
            "signature" => &mut signature,
            "algorithm" => &mut algorithm,
            _ => return Err(invalid()),
        };
        let (item, next) = value
            .trim_start()
            .strip_prefix('"')
            .and_then(|quoted| quoted.split_once('"'))
            .ok_or_else(invalid)?;
        if item.is_empty() || item.contains('\\') || field.replace(item).is_some() {
            return Err(invalid());
        }
        if next.trim().is_empty() {
            break;
        }
        rest = next.trim_start().strip_prefix(',').ok_or_else(invalid)?;
    }
    // Some implementations omit the algorithm. The verifier always uses
    // the same RSA-SHA256 algorithm and never selects one from this value.
    if algorithm.is_some_and(|alg| !alg.eq_ignore_ascii_case("rsa-sha256")) {
        return Err(invalid());
    }
    let id = id.ok_or_else(invalid)?;
    let fields = fields.ok_or_else(invalid)?;
    let key = Url::parse(id).map_err(|_| invalid())?;
    if !https(&key) || id.len() > 2048 || id.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(invalid());
    }
    let mut seen = Vec::new();
    for name in fields.split_ascii_whitespace() {
        if seen.len() >= 32
            || seen.contains(&name)
            || matches!(name, "authorization" | "signature")
            || (name != TARGET && HeaderName::from_lowercase(name.as_bytes()).is_err())
        {
            return Err(invalid());
        }
        seen.push(name);
    }
    if ![TARGET, "host", "date"]
        .iter()
        .all(|name| seen.contains(name))
    {
        return Err(invalid());
    }
    let bytes = STANDARD
        .decode(signature.ok_or_else(invalid)?)
        .map_err(|_| invalid())?;
    if !(256..=1024).contains(&bytes.len()) {
        return Err(invalid());
    }
    Ok(Signature { id, fields, bytes })
}

pub(super) fn https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
}

fn host<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Result<&'a str, ApiError> {
    // HTTP/2 conveys Host in :authority. If both forms reach us, they must agree.
    let authority = uri.authority().map(Authority::as_str);
    let value = if headers.contains_key("host") {
        one(headers, "host")?
    } else {
        authority.ok_or_else(invalid)?
    };
    let parsed: Authority = value.parse().map_err(|_| invalid())?;
    if parsed.host().is_empty()
        || value.contains(['@', ','])
        || (parsed.host() != value && parsed.port_u16().is_none())
        || authority.is_some_and(|a| !a.eq_ignore_ascii_case(value))
        || uri.scheme_str().is_some_and(|s| s != "https")
    {
        return Err(invalid());
    }
    Ok(value)
}

pub(super) fn base(
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    fields: &str,
) -> Result<String, ApiError> {
    let target = uri.path_and_query().ok_or_else(invalid)?.as_str();
    if !target.starts_with('/') {
        return Err(invalid());
    }
    let mut result = String::new();
    for name in fields.split_ascii_whitespace() {
        if !result.is_empty() {
            result.push('\n');
        }
        result.push_str(name);
        result.push_str(": ");
        match name {
            TARGET => {
                result.push_str(&method.as_str().to_ascii_lowercase());
                result.push(' ');
                result.push_str(target);
            }
            "host" => result.push_str(host(uri, headers)?),
            _ => result.push_str(one(headers, name)?),
        }
    }
    Ok(result)
}

pub(super) fn digest(body: &[u8]) -> String {
    use aws_lc_rs::digest::{SHA256, digest};
    STANDARD.encode(digest(&SHA256, body).as_ref())
}

pub(super) fn check(
    method: &Method,
    headers: &HeaderMap,
    fields: &str,
    body: &[u8],
    now: i64,
) -> Result<(), ApiError> {
    let date = httpdate::parse_http_date(one(headers, "date")?).map_err(|_| invalid())?;
    let seconds = date
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?
        .as_secs();
    if seconds.abs_diff(u64::try_from(now).map_err(|_| invalid())?) > MAX_SKEW {
        return Err(invalid());
    }
    if method != Method::POST && (method != Method::GET || !body.is_empty()) {
        return Err(invalid());
    }
    if method == Method::POST || headers.contains_key("digest") {
        let (alg, value) = one(headers, "digest")?
            .split_once('=')
            .ok_or_else(invalid)?;
        if !fields.split_ascii_whitespace().any(|name| name == "digest")
            || !alg.eq_ignore_ascii_case("sha-256")
            || value != digest(body)
        {
            return Err(invalid());
        }
    }
    Ok(())
}
