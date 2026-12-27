//! The MQTT 3.1.1 subset used by this bridge. Clean sessions, one filter,
//! QoS zero, no retained sends, no will, no publish retry or broker redirects.

use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use zeroize::Zeroizing;

use super::config::Broker;

const MAX_PACKET: usize = 1024;
const KEEP_ALIVE: u8 = 45;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid MQTT control packet")
}

fn field(dst: &mut Vec<u8>, bytes: &[u8]) -> io::Result<()> {
    let len = u16::try_from(bytes.len()).map_err(|_| invalid())?;
    dst.extend_from_slice(&len.to_be_bytes());
    dst.extend_from_slice(bytes);
    Ok(())
}

fn framed(control: u8, body: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    if body.len() > MAX_PACKET {
        return Err(invalid());
    }
    let mut bytes = Zeroizing::new(Vec::with_capacity(body.len() + 3));
    bytes.push(control);
    if body.len() < 128 {
        bytes.push(body.len() as u8);
    } else {
        bytes.push((body.len() as u8 & 0x7f) | 0x80);
        bytes.push((body.len() >> 7) as u8);
    }
    bytes.extend_from_slice(body);
    Ok(bytes)
}

fn connect(broker: &Broker) -> io::Result<Zeroizing<Vec<u8>>> {
    let flags = if broker.login.is_some() { 0xc2 } else { 0x02 };
    let mut body = Zeroizing::new(Vec::with_capacity(MAX_PACKET));
    field(&mut body, b"MQTT")?;
    body.extend_from_slice(&[4, flags, 0, KEEP_ALIVE]);
    // Use a new short client ID per connection. Never publish a hostname,
    // user name, instance identity or stable join key as the client ID.
    let client = format!("rchat{}", hex::encode(rand::random::<[u8; 9]>()));
    field(&mut body, client.as_bytes())?;
    if let Some((user, password)) = &broker.login {
        field(&mut body, user.as_bytes())?;
        field(&mut body, password.as_bytes())?;
    }
    framed(0x10, &body)
}

fn subscribe(broker: &Broker) -> io::Result<Zeroizing<Vec<u8>>> {
    let mut body = vec![0, 1];
    field(&mut body, format!("{}#", broker.prefix).as_bytes())?;
    body.push(0);
    framed(0x82, &body)
}

pub(super) fn publish(topic: &str, envelope: &[u8]) -> io::Result<Zeroizing<Vec<u8>>> {
    if topic.is_empty()
        || topic.contains(['+', '#', '\0'])
        || topic.len() > 192
        || envelope.len() > 512
    {
        return Err(invalid());
    }
    let mut body = Vec::with_capacity(2 + topic.len() + envelope.len());
    field(&mut body, topic.as_bytes())?;
    body.extend_from_slice(envelope);
    framed(0x30, &body)
}

pub(super) async fn send<S: AsyncWrite + Unpin>(io: &mut S, data: &[u8]) -> io::Result<()> {
    io.write_all(data).await?;
    io.flush().await
}

pub(super) struct Packet {
    control: u8,
    body: Vec<u8>,
}

pub(super) enum Event<'a> {
    Publish { topic: &'a str, body: &'a [u8] },
    Retained,
    Pong,
}

impl Packet {
    pub(super) fn event(&self) -> io::Result<Event<'_>> {
        match self.control {
            // No retained history and no QoS 1/2 on this subscription.
            0x31 => Ok(Event::Retained),
            0xd0 if self.body.is_empty() => Ok(Event::Pong),
            0x30 if self.body.len() >= 2 => {
                let n = usize::from(u16::from_be_bytes([self.body[0], self.body[1]]));
                if !(1..=192).contains(&n) || self.body.len() < 2 + n {
                    return Err(invalid());
                }
                let topic = std::str::from_utf8(&self.body[2..2 + n]).map_err(|_| invalid())?;
                if topic.contains(['+', '#', '\0']) {
                    return Err(invalid());
                }
                Ok(Event::Publish {
                    topic,
                    body: &self.body[2 + n..],
                })
            }
            _ => Err(invalid()),
        }
    }
}

/// Keep all partial reads across a scheduling tick. Only the minimum
/// encoding of the length is accepted. Three length bytes cannot fit.
pub(super) struct Reader {
    data: [u8; MAX_PACKET + 3],
    have: usize,
}

impl Reader {
    pub(super) fn new() -> Self {
        Self {
            data: [0; MAX_PACKET + 3],
            have: 0,
        }
    }

    async fn fill<S: AsyncRead + Unpin>(&mut self, io: &mut S, end: usize) -> io::Result<()> {
        while self.have < end {
            let n = io.read(&mut self.data[self.have..end]).await?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            self.have += n;
        }
        Ok(())
    }

    pub(super) async fn read<S: AsyncRead + Unpin>(&mut self, io: &mut S) -> io::Result<Packet> {
        self.fill(io, 2).await?;
        let first = self.data[1];
        let (offset, len) = if first & 0x80 == 0 {
            (2, usize::from(first))
        } else {
            self.fill(io, 3).await?;
            let second = self.data[2];
            if !(1..=8).contains(&second) {
                return Err(invalid());
            }
            (3, usize::from(first & 0x7f) + (usize::from(second) << 7))
        };
        if len > MAX_PACKET {
            return Err(invalid());
        }
        self.fill(io, offset + len).await?;
        self.have = 0;
        Ok(Packet {
            control: self.data[0],
            body: self.data[offset..offset + len].to_vec(),
        })
    }

    pub(super) async fn start<S: AsyncRead + AsyncWrite + Unpin>(
        &mut self,
        io: &mut S,
        broker: &Broker,
    ) -> io::Result<()> {
        {
            let login = connect(broker)?;
            send(io, &login).await?;
        }
        let connack = self.read(io).await?;
        if connack.control != 0x20 || connack.body != [0, 0] {
            return Err(invalid());
        }
        let subscription = subscribe(broker)?;
        send(io, &subscription).await?;
        let suback = self.read(io).await?;
        if suback.control != 0x90 || suback.body != [0, 1, 0] {
            return Err(invalid());
        }
        Ok(())
    }
}
