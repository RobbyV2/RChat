//! Authenticated file chunks. Chunk numbers, the last flag and the padding
//! are all derived from one declared length.
use crate::{Error, Suite, aead};
use zeroize::Zeroizing;

pub const FILE_CHUNK: usize = 65_536;
pub const SEALED_CHUNK: usize = FILE_CHUNK + aead::TAG_LEN;

pub fn file_chunks(size: u64) -> u64 {
    size.div_ceil(FILE_CHUNK as u64).max(1)
}

pub fn file_aad(index: u32, last: bool) -> Vec<u8> {
    let label = b"rchat file v1";
    let mut out = Vec::with_capacity(2 + label.len() + 5);
    out.extend_from_slice(&(label.len() as u16).to_be_bytes());
    out.extend_from_slice(label);
    out.extend_from_slice(&index.to_be_bytes());
    out.push(u8::from(last));
    out
}

#[derive(Clone, Copy)]
pub struct Layout {
    size: u64,
    count: u64,
}

impl Layout {
    pub fn new(size: u64) -> Result<Self, Error> {
        let count = file_chunks(size);
        if count > u64::from(u32::MAX) + 1 {
            return Err(Error::Length);
        }
        Ok(Self { size, count })
    }

    pub fn sealed_size(self) -> u64 {
        self.count * SEALED_CHUNK as u64
    }

    pub fn chunks(self) -> u64 {
        self.count
    }

    pub fn chunk_size(self, index: u64) -> Option<usize> {
        if index >= self.count {
            return None;
        }
        let remaining = self.size - index * FILE_CHUNK as u64;
        Some(remaining.min(FILE_CHUNK as u64) as usize)
    }

    pub fn sealer<'a>(self, key: &'a [u8; 32], prefix: &[u8; 8]) -> Sealer<'a> {
        Sealer {
            layout: self,
            key,
            prefix: *prefix,
            next: 0,
        }
    }

    pub fn open(
        self,
        key: &[u8; 32],
        prefix: &[u8; 8],
        index: u64,
        sealed: &[u8],
    ) -> Result<Vec<u8>, Error> {
        let len = self.chunk_size(index).ok_or(Error::Length)?;
        if sealed.len() != SEALED_CHUNK {
            return Err(Error::Length);
        }
        let (nonce, aad) = self.inputs(prefix, index);
        let mut data = aead::open(Suite::H1.info().aead, key, &nonce, &aad, sealed)?;
        if data[len..].iter().any(|b| *b != 0) {
            return Err(Error::Invalid);
        }
        data.truncate(len);
        Ok(data)
    }

    fn inputs(self, prefix: &[u8; 8], index: u64) -> ([u8; 12], Vec<u8>) {
        let mut nonce = [0; 12];
        nonce[..8].copy_from_slice(prefix);
        nonce[8..].copy_from_slice(&(index as u32).to_be_bytes());
        (nonce, file_aad(index as u32, index + 1 == self.count))
    }
}

pub struct Sealer<'a> {
    layout: Layout,
    key: &'a [u8; 32],
    prefix: [u8; 8],
    next: u64,
}

impl Sealer<'_> {
    pub fn remaining_chunk(&self) -> Option<usize> {
        self.layout.chunk_size(self.next)
    }

    pub fn push(&mut self, data: &[u8]) -> Result<Vec<u8>, Error> {
        if self.remaining_chunk() != Some(data.len()) {
            return Err(Error::Length);
        }
        let (nonce, aad) = self.layout.inputs(&self.prefix, self.next);
        let mut padded;
        let plain = if data.len() == FILE_CHUNK {
            data
        } else {
            padded = Zeroizing::new(vec![0; FILE_CHUNK]);
            padded[..data.len()].copy_from_slice(data);
            padded.as_slice()
        };
        let sealed = aead::seal(Suite::H1.info().aead, self.key, &nonce, &aad, plain)?;
        self.next += 1;
        Ok(sealed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_chunk_even_for_an_empty_file_and_no_wrapping_the_nonce() {
        assert_eq!(Layout::new(0).unwrap().chunk_size(0), Some(0));
        let max = (1 + u64::from(u32::MAX)) * FILE_CHUNK as u64;
        let layout = Layout::new(max).unwrap();
        assert_eq!(layout.chunk_size(u64::from(u32::MAX)), Some(FILE_CHUNK));
        assert!(Layout::new(max + 1).is_err());
        assert!(Layout::new(u64::MAX).is_err());
    }

    #[test]
    fn a_length_error_does_not_advance_the_index() {
        let layout = Layout::new(FILE_CHUNK as u64 + 1).unwrap();
        let mut writer = layout.sealer(&[1; 32], &[2; 8]);
        assert_eq!(writer.push(&[1]), Err(Error::Length));
        let head = writer.push(&vec![7; FILE_CHUNK]).unwrap();
        let tail = writer.push(&[9]).unwrap();
        assert!(writer.push(&[]).is_err());
        assert!(layout.open(&[1; 32], &[2; 8], 1, &head).is_err());
        assert_eq!(layout.open(&[1; 32], &[2; 8], 1, &tail).unwrap(), [9]);
        let short = Layout::new(FILE_CHUNK as u64).unwrap();
        assert!(short.open(&[1; 32], &[2; 8], 0, &head).is_err());
    }
}
