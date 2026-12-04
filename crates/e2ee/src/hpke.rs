//! The info what one device seals to another is sealed under.

use crate::Error;
use crate::codec::lp;

/// The info an approval bundle is sealed under: `lp("rchat approve v2") || lp(username) ||
/// lp(device_id) || lp(signature_pub)`, the device's signature key with its suite id.
pub fn approve_info(
    username: &str,
    device_id: &str,
    signature_pub: &[u8],
) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    lp(&mut out, b"rchat approve v2")?;
    lp(&mut out, username.as_bytes())?;
    lp(&mut out, device_id.as_bytes())?;
    lp(&mut out, signature_pub)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approve_info_names_the_device_and_its_key() {
        let info = approve_info("al", "d1", &[7; 3]).unwrap();
        let mut want = vec![0, 16];
        want.extend_from_slice(b"rchat approve v2");
        want.extend_from_slice(&[0, 2, b'a', b'l', 0, 2, b'd', b'1', 0, 3, 7, 7, 7]);
        assert_eq!(info, want);
    }
}
