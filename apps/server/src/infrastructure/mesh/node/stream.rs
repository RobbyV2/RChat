//! Meshtastic stream API. A TCP packet or serial read may split a header,
//! contain several messages, or include a device's boot log.
use std::io::{self, ErrorKind};

use prost::Message;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::{Zeroize, Zeroizing};

use super::invalid;

const MAGIC: [u8; 2] = [0x94, 0xc3];
const HEADER: usize = 4;
const LIMIT: usize = 512;
const NOISE_LIMIT: usize = 4096;

pub(super) struct Stream<S> {
    io: S,
    frame: Zeroizing<[u8; HEADER + LIMIT]>,
    have: usize,
    skipped: usize,
}

impl<S: AsyncRead + AsyncWrite + Unpin> Stream<S> {
    pub(super) fn new(io: S) -> Self {
        Self {
            io,
            frame: Zeroizing::new([0; HEADER + LIMIT]),
            have: 0,
            skipped: 0,
        }
    }

    // Persist the partial message on the stream itself. A gateway can cancel
    // recv() to send a downlink without losing the bytes it just read.
    async fn fill(&mut self, end: usize) -> io::Result<()> {
        while self.have < end {
            let n = self.io.read(&mut self.frame[self.have..end]).await?;
            if n == 0 {
                return Err(ErrorKind::UnexpectedEof.into());
            }
            self.have += n;
        }
        Ok(())
    }

    pub(super) async fn read<T: Message + Default>(&mut self) -> io::Result<T> {
        loop {
            self.fill(HEADER).await?;
            if self.frame.starts_with(&MAGIC) {
                break;
            }
            let head = &self.frame[..HEADER];
            let offset = head
                .windows(2)
                .position(|pair| pair == MAGIC)
                .unwrap_or(HEADER - usize::from(head[HEADER - 1] == MAGIC[0]));
            self.skipped += offset;
            if self.skipped > NOISE_LIMIT {
                return Err(invalid("Meshtastic stream lost its framing"));
            }
            self.frame.copy_within(offset..HEADER, 0);
            self.have = HEADER - offset;
        }
        let len = usize::from(u16::from_be_bytes([self.frame[2], self.frame[3]]));
        if !(1..=LIMIT).contains(&len) {
            return Err(invalid("Invalid Meshtastic record size"));
        }
        self.fill(HEADER + len).await?;
        self.skipped = 0;
        self.have = 0;
        let message = T::decode(&self.frame[HEADER..HEADER + len])
            .map_err(|_| invalid("Malformed Meshtastic record"));
        self.frame[..HEADER + len].zeroize();
        message
    }

    pub(super) async fn write(&mut self, message: &impl Message) -> io::Result<()> {
        let len = message.encoded_len();
        if !(1..=LIMIT).contains(&len) {
            return Err(invalid("Invalid Meshtastic record size"));
        }
        let mut bytes = Vec::with_capacity(HEADER + len);
        bytes.extend_from_slice(&MAGIC);
        bytes.extend_from_slice(&(len as u16).to_be_bytes());
        message
            .encode(&mut bytes)
            .map_err(|_| invalid("Cannot encode Meshtastic record"))?;
        self.io.write_all(&bytes).await?;
        self.io.flush().await
    }
}
