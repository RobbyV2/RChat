//! Native tables sort raw bytes. Keep their range and index order identical to IndexedDB,
//! including array prefixes, embedded zeros and UTF-16 strings outside the BMP.
use super::{Key, Local, Part};

const DEPTH: usize = 128;

impl Key {
    /// Prefix-free encoding. Zero ends a variable-length value, and sorts before any next
    /// element. A sequence of encoded keys therefore has the order of the keys themselves.
    pub fn ordered(&self) -> Result<Vec<u8>, Local> {
        let mut out = Vec::new();
        self.encode(&mut out, DEPTH)?;
        Ok(out)
    }

    fn encode(&self, out: &mut Vec<u8>, depth: usize) -> Result<(), Local> {
        match &self.0 {
            Part::Number(bits) => {
                out.push(1);
                out.extend(bits.to_be_bytes());
                return Ok(());
            }
            Part::Text(units) => {
                out.push(2);
                for unit in units {
                    out.push(1);
                    out.extend(unit.to_be_bytes());
                }
            }
            Part::Bytes(bytes) => {
                out.push(3);
                for &byte in bytes {
                    out.extend([1, byte]);
                }
            }
            Part::Array(keys) => {
                let remaining = depth
                    .checked_sub(1)
                    .ok_or_else(|| Local::new("P2P key nesting too deep"))?;
                out.push(4);
                for key in keys {
                    key.encode(out, remaining)?;
                }
            }
        }
        out.push(0);
        Ok(())
    }

    /// Read one complete native table key. Reject noncanonical encodings and limit
    /// recursion on corrupt data to the same depth as JSON records.
    pub fn from_ordered(mut input: &[u8]) -> Option<Self> {
        let key = Self::decode(&mut input, DEPTH)?;
        input.is_empty().then_some(key)
    }

    fn decode(input: &mut &[u8], depth: usize) -> Option<Self> {
        fn units<const N: usize>(input: &mut &[u8]) -> Option<Vec<[u8; N]>> {
            let mut out = Vec::new();
            loop {
                match input.split_off_first()? {
                    0 => return Some(out),
                    1 => out.push(input.split_off(..N)?.try_into().ok()?),
                    _ => return None,
                }
            }
        }
        match input.split_off_first()? {
            1 => {
                const SIGN: u64 = 1 << 63;
                let bits = u64::from_be_bytes(input.split_off(..8)?.try_into().ok()?);
                let raw = if bits & SIGN == 0 { !bits } else { bits ^ SIGN };
                if raw == SIGN {
                    return None;
                } // negative zero
                Self::number(f64::from_bits(raw))
            }
            2 => Some(Self(Part::Text(
                units(input)?.into_iter().map(u16::from_be_bytes).collect(),
            ))),
            3 => Some(Self::bytes(units::<1>(input)?.into_flattened())),
            4 if depth > 0 => {
                let mut keys = Vec::new();
                while *input.first()? != 0 {
                    keys.push(Self::decode(input, depth - 1)?);
                }
                input.split_off_first()?;
                Some(Self::array(keys))
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_order_matches_key_order_and_prefixes() {
        let mut keys = [
            f64::NEG_INFINITY,
            -1.5,
            -0.,
            f64::MIN_POSITIVE,
            1.,
            f64::INFINITY,
        ]
        .map(|n| Key::number(n).unwrap())
        .to_vec();
        keys.extend(["", "\0", "a", "a\0", "a𐀀", "a\u{e000}"].map(Key::text));
        keys.extend([vec![], vec![0], vec![0, 0], vec![0, 255], vec![255]].map(Key::bytes));
        keys.push(Key::array(vec![]));
        let compounds = keys
            .iter()
            .flat_map(|k| {
                [
                    Key::array(vec![k.clone()]),
                    Key::array(vec![k.clone(), Key::text("")]),
                    Key::array(vec![k.clone(), Key::array(vec![k.clone()])]),
                ]
            })
            .collect::<Vec<_>>();
        keys.extend(compounds);
        let bytes: Vec<_> = keys.iter().map(|k| k.ordered().unwrap()).collect();
        assert!(keys.windows(2).all(|w| w[0] < w[1]));
        assert!(
            bytes
                .windows(2)
                .all(|w| w[0] < w[1] && !w[1].starts_with(&w[0]))
        );
        for (encoded, key) in bytes.iter().zip(keys) {
            assert_eq!(Key::from_ordered(encoded), Some(key));
            for end in 0..encoded.len() {
                assert!(Key::from_ordered(&encoded[..end]).is_none());
            }
        }
    }

    #[test]
    fn corrupt_and_noncanonical_keys_are_rejected() {
        for bad in [
            vec![2, 2, 0, 0, 0],
            vec![3, 0, 0],
            vec![4, 5, 0],
            vec![0],
            vec![5],
            [vec![4; 129], vec![0; 129]].concat(),
            [vec![1], vec![255; 8]].concat(),
            [vec![1], i64::MAX.to_be_bytes().to_vec()].concat(),
        ] {
            assert!(Key::from_ordered(&bad).is_none());
        }
    }
}
