//! ENSIP-23 Universal Resolver with the one ENSIP-5 text key used for
//! address cards. Encoding or decoding a record confers no trust in it.

use sha3::{Digest, Keccak256};

use crate::{Error, address};

const CARD_KEY: &[u8] = b"io.github.robbyv2.rchat.card";

fn word(n: usize) -> [u8; 32] {
    let mut out = [0; 32];
    let bytes = n.to_be_bytes();
    out[32 - bytes.len()..].copy_from_slice(&bytes);
    out
}

// ABI dynamic bytes, also the representation of a string.
fn append(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend(word(bytes.len()));
    out.extend(bytes);
    out.resize(
        out.len() + bytes.len().next_multiple_of(32) - bytes.len(),
        0,
    );
}

/// Encode resolve(dnsName, text(namehash, CARD_KEY)). Only accept the
/// normalized ASCII subset shared with the web form. In particular, never
/// pass an IDNA mapping or punycode through as a normalized ENS name.
pub fn card_query(name: &str) -> Option<Vec<u8>> {
    if name.len() > 128 || !name.ends_with(".eth") {
        return None;
    }
    let mut dns = Vec::with_capacity(name.len() + 2);
    for label in name.split('.') {
        if !(1..=63).contains(&label.len())
            || label.starts_with('-')
            || label.ends_with('-')
            || label.get(2..4) == Some("--")
            || !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return None;
        }
        dns.push(label.len() as u8);
        dns.extend(label.as_bytes());
    }
    dns.push(0);

    let mut node = [0u8; 32];
    for label in name.rsplit('.') {
        node = Keccak256::new()
            .chain_update(node)
            .chain_update(Keccak256::digest(label.as_bytes()))
            .finalize()
            .into();
    }
    let mut text = vec![0x59, 0xd1, 0xd4, 0x3c]; // text(bytes32,string)
    text.extend(node);
    text.extend(word(64));
    append(&mut text, CARD_KEY);

    let mut call = vec![0x90, 0x61, 0xb9, 0x23]; // resolve(bytes,bytes)
    call.extend(word(64));
    call.extend(word(96 + dns.len().next_multiple_of(32)));
    append(&mut call, &dns);
    append(&mut call, &text);
    Some(call)
}

/// Decode exactly (bytes result, address resolver) containing an ABI string.
/// Only two string sizes are useful: the empty record and ipfs:// plus the
/// 59-character raw CID. Compare entire ABI words instead of using any
/// supplied length or offset as a machine index.
pub fn card_record(bytes: &[u8]) -> Result<Option<&str>, Error> {
    if !matches!(bytes.len(), 160 | 256)
        || bytes[..32] != word(64)
        || bytes[32..44] != [0; 12]
        || bytes[44..64] == [0; 20]
        || bytes[64..96] != word(bytes.len() - 96)
        || bytes[96..128] != word(32)
    {
        return Err(Error::Encoding);
    }
    if bytes.len() == 160 && bytes[128..160] == word(0) {
        return Ok(None);
    }
    if bytes.len() != 256 || bytes[128..160] != word(66) || bytes[226..] != [0; 30] {
        return Err(Error::Encoding);
    }
    let text = std::str::from_utf8(&bytes[160..226]).map_err(|_| Error::Encoding)?;
    let cid = text.strip_prefix("ipfs://").ok_or(Error::Encoding)?;
    if !cid.starts_with("bafkrei") || !address::cid(cid) {
        return Err(Error::Encoding);
    }
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn universal_resolver_card_query_uses_the_erc137_foo_eth_vector() {
        // Independent ABI encoding with the published namehash for foo.eth.
        let expected = concat!(
            "9061b923",
            "0000000000000000000000000000000000000000000000000000000000000040",
            "0000000000000000000000000000000000000000000000000000000000000080",
            "0000000000000000000000000000000000000000000000000000000000000009",
            "03666f6f03657468000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000084",
            "59d1d43cde9b09fd7c5f901e23a3f19fecc54828e9c848539801e86591bd9801",
            "b019f84f00000000000000000000000000000000000000000000000000000000",
            "0000004000000000000000000000000000000000000000000000000000000000",
            "0000001c696f2e6769746875622e726f62627976322e72636861742e63617264",
            "0000000000000000000000000000000000000000000000000000000000000000"
        );
        assert_eq!(
            data_encoding::HEXLOWER.encode(&card_query("foo.eth").unwrap()),
            expected
        );
        let long = format!("{}.{}.eth", "a".repeat(62), "b".repeat(61));
        assert_eq!(card_query(&long).unwrap()[36..68], word(256));
        for bad in [
            "",
            "eth",
            "x.eth.",
            "a..eth",
            ".eth",
            "foo.ar",
            "x.ETH",
            "foo.éth",
            "a.bc--x.eth",
            "xn--test.eth",
            "-a.eth",
            "a-.eth",
            "a/b.eth",
            "a\0.eth",
            &format!("{}.eth", "a".repeat(64)),
            &format!("c{long}"),
        ] {
            assert!(card_query(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn strict_nested_response_rejects_alternate_offsets_lengths_and_codecs() {
        let mut result = [0u8; 256];
        result[31] = 64;
        result[63] = 1;
        result[95] = 64;
        result[127] = 32;
        assert_eq!(card_record(&result[..160]), Ok(None));
        result[95] = 160;
        result[159] = 66;
        let record = format!("ipfs://{}", crate::raw_cid(b"anchor"));
        result[160..226].copy_from_slice(record.as_bytes());
        assert_eq!(card_record(&result), Ok(Some(record.as_str())));
        for at in [
            0, 31, 32, 63, 64, 95, 96, 127, 128, 159, 160, 170, 225, 226, 255,
        ] {
            let mut bad = result;
            bad[at] ^= 1;
            assert_eq!(card_record(&bad), Err(Error::Encoding), "byte {at}");
        }
        for n in 0..result.len() {
            assert_eq!(card_record(&result[..n]), Err(Error::Encoding));
        }
        result[167..174].copy_from_slice(b"bafybei");
        assert_eq!(card_record(&result), Err(Error::Encoding));
    }
}
