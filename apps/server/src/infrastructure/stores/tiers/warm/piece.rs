//! CARv1 with one raw IPFS block, then the Filecoin v2 PieceCID of the
//! complete CAR. See https://ipld.io/specs/transport/car/carv1/ and
//! https://github.com/filecoin-project/FIPs/blob/master/FRCs/frc-0069.md.

use prost::encoding::encode_varint;
use rchat_crypto::hash::sha256;

use super::MAX_BLOCK;

pub(super) struct Piece {
    pub(super) bytes: Vec<u8>,
    pub(super) cid: String,
}

impl Piece {
    pub(super) fn from_block(block: &[u8]) -> Option<Self> {
        if block.is_empty() || block.len() > MAX_BLOCK {
            return None;
        }
        let mut root = [0u8; 36];
        root[..4].copy_from_slice(&[1, 0x55, 0x12, 32]);
        root[4..].copy_from_slice(&sha256(block));

        // DAG-CBOR {roots: [CID], version: 1}. A link is tag 42 and a
        // byte string starting with the identity multibase prefix.
        let mut header = b"\xa2\x65roots\x81\xd8\x2a\x58\x25\x00".to_vec();
        header.extend_from_slice(&root);
        header.extend_from_slice(b"\x67version\x01");
        let mut bytes = Vec::with_capacity(block.len() + 98);
        encode_varint(header.len() as u64, &mut bytes);
        bytes.extend_from_slice(&header);
        encode_varint((root.len() + block.len()) as u64, &mut bytes);
        bytes.extend_from_slice(&root);
        bytes.extend_from_slice(block);
        let cid = piece_cid(&bytes);
        Some(Self { bytes, cid })
    }
}

// A group of 127 bytes contains four little-endian 254-bit fields. Insert
// two zero bits after each field to make four 32-byte Merkle leaves.
fn fr32(input: &[u8; 127], field: usize) -> [u8; 32] {
    let start = field * 254;
    let shift = start % 8;
    let mut leaf = [0; 32];
    for (i, byte) in leaf.iter_mut().enumerate() {
        let index = start / 8 + i;
        *byte = input[index] >> shift;
        if shift != 0 && index + 1 < input.len() {
            *byte |= input[index + 1] << (8 - shift);
        }
    }
    leaf[31] &= 0x3f;
    leaf
}

fn piece_cid(data: &[u8]) -> String {
    let groups = data.len().div_ceil(127).next_power_of_two();
    let height = groups.ilog2() as u8 + 2;
    // Carry one left sibling per height. No padded copy of the entire
    // input and no tree-sized allocation are needed.
    let mut tree: Vec<Option<[u8; 32]>> = vec![None; usize::from(height) + 1];
    for group in 0..groups {
        let mut input = [0; 127];
        let start = (group * 127).min(data.len());
        let bytes = &data[start..(start + 127).min(data.len())];
        input[..bytes.len()].copy_from_slice(bytes);
        for field in 0..4 {
            let mut node = fr32(&input, field);
            for slot in &mut tree {
                let Some(left) = slot.take() else {
                    *slot = Some(node);
                    break;
                };
                let mut pair = [0; 64];
                pair[..32].copy_from_slice(&left);
                pair[32..].copy_from_slice(&node);
                node = sha256(&pair);
                node[31] &= 0x3f;
            }
        }
    }
    let root = tree[usize::from(height)].expect("complete power-of-two tree");
    let mut digest = Vec::with_capacity(36);
    encode_varint((groups * 127 - data.len()) as u64, &mut digest);
    digest.push(height);
    digest.extend_from_slice(&root);
    let mut cid = vec![1, 0x55];
    encode_varint(0x1011, &mut cid);
    encode_varint(digest.len() as u64, &mut cid);
    cid.extend_from_slice(&digest);
    base32(&cid)
}

fn base32(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::from("b");
    let mut bits = 0;
    let mut buffer = 0u16;
    for &byte in bytes {
        buffer = (buffer << 8) | u16::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[usize::from((buffer >> bits) & 31)] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[usize::from((buffer << (5 - bits)) & 31)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frc_0069_piece_cids_match_the_published_vectors() {
        // FRC-0069 test cases, including multi-byte padding lengths.
        let mut data: Vec<_> = (0u8..4).flat_map(|n| [n; 127]).collect();
        assert_eq!(
            piece_cid(&data),
            "bafkzcibcaaces3nobte6ezpp4wqan2age2s5yxcatzotcvobhgcmv5wi2xh5mbi"
        );
        data.extend_from_slice(&[0; 4]);
        assert_eq!(
            piece_cid(&data),
            "bafkzcibd7abqlxticxolgseegik2stpfgkkuwyf6kufex3doorkvmzpjuxwe4dz4"
        );
        assert_eq!(
            piece_cid(&[1; 65]),
            "bafkzcibchybkmpf2ifpzvzxjq4hxunlb6hsgyy4tladusdjlvykymhwpdifkkny"
        );
    }

    #[test]
    fn the_car_has_one_raw_ciphertext_root_and_no_metadata() {
        let input = [0x88; 128];
        let object = Piece::from_block(&input).unwrap();
        let bytes = &object.bytes;
        assert_eq!(bytes[0], 58);
        let root = &bytes[14..50];
        assert_eq!(base32(root), rchat_netcard::raw_cid(&input));
        assert_eq!(&bytes[50..59], b"\x67version\x01");
        assert_eq!(&bytes[59..61], &[0xa4, 1]);
        assert_eq!(&bytes[61..97], root);
        assert_eq!(&bytes[97..], &input);
        assert!(Piece::from_block(&[]).is_none());
        assert!(Piece::from_block(&vec![0; MAX_BLOCK + 1]).is_none());
    }
}
