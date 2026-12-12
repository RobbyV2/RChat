//! One text codec: brotli with its built-in dictionary (pure Rust, every build), or raw when
//! that is shorter. Decoding stops at `DECODED_MAX`.
use crate::body::{BROTLI, RAW};
use crate::budget::DECODED_MAX;
use std::io::Read;

fn params() -> brotli::enc::BrotliEncoderParams {
    brotli::enc::BrotliEncoderParams {
        quality: 11,
        lgwin: 16,
        ..Default::default()
    }
}

pub fn brotli(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli::BrotliCompress(&mut &text[..], &mut out, &params()).unwrap();
    out
}

/// The coding and bytes a sender puts in a frame.
pub fn code(text: &[u8]) -> (u8, Vec<u8>) {
    let b = brotli(text);
    if b.len() < text.len() {
        (BROTLI, b)
    } else {
        (RAW, text.to_vec())
    }
}

/// Decoded text, or None when the coding is unknown, the bytes are bad or the text would pass
/// `DECODED_MAX` (the frame is then dropped).
pub fn decode(coding: u8, bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() > crate::budget::TEXT_MAX {
        return None;
    }
    match coding {
        RAW => (bytes.len() <= DECODED_MAX).then(|| bytes.to_vec()),
        // WBITS=16 starts with a zero bit. Larger windows can reserve
        // megabytes before the decoder emits the first byte.
        BROTLI if bytes.first()? & 1 == 0 => {
            let mut d = brotli::Decompressor::new(bytes, 4096).take(DECODED_MAX as u64 + 1);
            let mut out = Vec::new();
            d.read_to_end(&mut out).ok()?;
            (out.len() <= DECODED_MAX).then_some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compressed_bytes_cannot_defeat_the_output_limit() {
        let text = "short words repeat ".repeat(30);
        let (coding, coded) = code(text.as_bytes());
        assert_eq!(coding, BROTLI);
        assert_eq!(decode(coding, &coded).unwrap(), text.as_bytes());
        assert_eq!(decode(BROTLI, &brotli(&vec![b'a'; 100_000])), None);
        assert_eq!(decode(2, b"future coding"), None);
        assert_eq!(decode(BROTLI, &[0xff; 10]), None);
    }
}
