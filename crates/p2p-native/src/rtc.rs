//! One reliable, ordered, raw PeerJS data channel per WebRTC connection. A separate
//! connection carries bulk traffic so file transfer cannot delay a session's frames.
use crate::local;
use rchat_p2p::{
    host::{Channel, Local},
    proto::limits,
};
use std::{
    collections::VecDeque,
    net::{IpAddr, SocketAddr},
    sync::Arc,
    time::Duration,
};
use str0m::{
    Candidate, Event, IceConnectionState, Input, Output, Rtc,
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    channel::{ChannelId, Reliability},
    net::{Protocol, Receive, Transmit},
};
use stun::{
    agent::TransactionId,
    message::{BINDING_REQUEST, BINDING_SUCCESS, Getter, Message},
    xoraddr::XorMappedAddress,
};
use tokio::{
    net::UdpSocket,
    time::{Instant, sleep_until, timeout},
};

pub(crate) const MAX_FRAME: usize = 64 * 1024;

mod mdns;
mod relay;
pub use relay::TurnServer;
use relay::{Allocation, Paths};
#[cfg(test)]
mod tests;

pub fn label(channel: Channel) -> &'static str {
    match channel {
        Channel::Session => "rcp1",
        Channel::Bulk => "rcp1b",
    }
}

/// STUN must run on the same socket as ICE. Do not connect the UDP socket to the
/// STUN server, since it will also receive datagrams directly from the peer.
async fn mapped(socket: &UdpSocket, server: SocketAddr) -> Result<SocketAddr, Local> {
    let mut request = Message::new();
    request
        .build(&[Box::new(TransactionId::new()), Box::new(BINDING_REQUEST)])
        .map_err(local)?;
    let mut buf = [0; 2048];
    for wait in [300, 600, 1200] {
        socket.send_to(&request.raw, server).await.map_err(local)?;
        let deadline = Instant::now() + Duration::from_millis(wait);
        while let Ok(result) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await {
            let (n, from) = result.map_err(local)?;
            if from != server {
                continue;
            }
            let mut reply = Message::new();
            if reply.unmarshal_binary(&buf[..n]).is_err()
                || reply.typ != BINDING_SUCCESS
                || reply.transaction_id != request.transaction_id
            {
                continue;
            }
            let mut address = XorMappedAddress::default();
            address.get_from(&reply).map_err(local)?;
            return Ok(SocketAddr::new(address.ip, address.port));
        }
    }
    Err(Local::new("STUN timeout"))
}

#[derive(Debug, PartialEq, Eq)]
pub enum PipeEvent {
    Opened,
    Data(Vec<u8>),
    Drained,
    Closed,
}

pub struct DataPipe {
    rtc: Rtc,
    paths: Paths,
    local: SocketAddr,
    channel: Channel,
    pending: Option<SdpPendingOffer>,
    id: Option<ChannelId>,
    opening: Option<ChannelId>,
    early: Vec<PipeEvent>,
    early_bytes: usize,
    frame_cost: usize,
    low: usize,
    packets: VecDeque<Transmit>,
    events: VecDeque<PipeEvent>,
    wake: Instant,
    closed: bool,
}

/// The same validated ICE paths used by data connections, with no SCTP
/// channel. The media driver owns SDP negotiation and the str0m event loop.
pub struct MediaTransport {
    paths: Paths,
    local: SocketAddr,
    pub rtc: Rtc,
}

impl MediaTransport {
    pub async fn send(&self, packet: &Transmit) -> Result<(), Local> {
        self.paths.send(packet).await
    }

    pub async fn receive(
        &self,
        buf: &mut [u8; 4096],
    ) -> Result<(usize, SocketAddr, SocketAddr), Local> {
        self.paths.recv(buf).await
    }

    pub fn direct_ipv4(&self) -> bool {
        self.paths.direct.is_some() && self.local.is_ipv4()
    }

    /// Resolve only bounded .local host candidates, never arbitrary DNS names.
    pub async fn hosts(remote: &str) -> Vec<String> {
        mdns::resolved(remote).await
    }
}

impl DataPipe {
    pub(crate) fn into_media(self) -> MediaTransport {
        MediaTransport {
            rtc: self.rtc,
            local: self.local,
            paths: self.paths,
        }
    }

    /// The caller selects the local interface. Wildcard addresses cannot be advertised.
    pub async fn bind(ip: IpAddr, channel: Channel, limits: &limits::Local) -> Result<Self, Local> {
        Self::direct(ip, channel, limits, false).await
    }

    pub(crate) async fn direct(
        ip: IpAddr,
        channel: Channel,
        limits: &limits::Local,
        audio: bool,
    ) -> Result<Self, Local> {
        let socket = UdpSocket::bind(SocketAddr::new(ip, 0))
            .await
            .map_err(local)?;
        let local_addr = socket.local_addr().map_err(local)?;
        let candidate = Candidate::host(local_addr, "udp").map_err(local)?;
        Self::start(
            Paths {
                direct: Some(socket),
                relay: None,
            },
            local_addr,
            candidate,
            channel,
            limits,
            audio,
        )
    }

    /// Relay-only has no direct path, even if the allocation fails or the peer
    /// advertises a host candidate. No interface address enters the SDP.
    pub async fn relay_only(
        ip: IpAddr,
        server: &TurnServer,
        channel: Channel,
        limits: &limits::Local,
    ) -> Result<Self, Local> {
        Self::relayed(ip, server, channel, limits, false).await
    }

    pub(crate) async fn relayed(
        ip: IpAddr,
        server: &TurnServer,
        channel: Channel,
        limits: &limits::Local,
        audio: bool,
    ) -> Result<Self, Local> {
        let wait = Duration::from_millis(limits.whole("transport.dialMs"));
        let relay = Allocation::open(ip, server, wait).await?;
        let local_addr = relay.address;
        let candidate = relay.candidate()?;
        Self::start(
            Paths {
                direct: None,
                relay: Some(relay),
            },
            local_addr,
            candidate,
            channel,
            limits,
            audio,
        )
    }

    fn start(
        paths: Paths,
        local_addr: SocketAddr,
        candidate: Candidate,
        channel: Channel,
        limits: &limits::Local,
        audio: bool,
    ) -> Result<Self, Local> {
        let low = limits.whole("transport.lowMark") as usize;
        let now = Instant::now();
        let mut rtc = Rtc::builder()
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .clear_codecs()
            .enable_opus(audio, false)
            .set_sctp_max_buffered_amount((low * 2).max(4 * MAX_FRAME))
            .set_sctp_max_message_size(MAX_FRAME as u32)
            .build(now.into_std());
        rtc.add_local_candidate(candidate);
        let mut pipe = Self {
            rtc,
            paths,
            local: local_addr,
            channel,
            low,
            pending: None,
            id: None,
            opening: None,
            early: Vec::new(),
            early_bytes: limits.whole("session.frameBacklogBytes") as usize,
            frame_cost: limits.whole("session.frameCost") as usize,
            packets: VecDeque::new(),
            events: VecDeque::new(),
            wake: now,
            closed: false,
        };
        pipe.drain()?;
        Ok(pipe)
    }

    /// Gather before publishing the offer or answer so the server-reflexive address
    /// travels in the initial SDP.
    pub async fn gather_stun(&mut self, server: SocketAddr) -> Result<SocketAddr, Local> {
        let socket = self
            .paths
            .direct
            .as_ref()
            .ok_or_else(|| Local::new("relay-only pipe"))?;
        let addr = mapped(socket, server).await?;
        let candidate = Candidate::server_reflexive(addr, self.local, "udp").map_err(local)?;
        self.rtc.add_local_candidate(candidate);
        self.drain()?;
        Ok(addr)
    }

    /// Add a relay path alongside host and STUN candidates. ICE chooses the route.
    pub async fn gather_turn(
        &mut self,
        server: &TurnServer,
        wait: Duration,
    ) -> Result<SocketAddr, Local> {
        if self.paths.relay.is_some() {
            return Err(Local::new("TURN already allocated"));
        }
        let relay = Allocation::open(self.local.ip(), server, wait).await?;
        let addr = relay.address;
        self.rtc.add_local_candidate(relay.candidate()?);
        self.paths.relay = Some(relay);
        self.drain()?;
        Ok(addr)
    }

    pub fn offer(&mut self) -> Result<String, Local> {
        if self.pending.is_some() || self.id.is_some() {
            return Err(Local::new("duplicate offer"));
        }
        let mut change = self.rtc.sdp_api();
        self.opening = Some(change.add_channel(label(self.channel).into()));
        let (offer, pending) = change
            .apply()
            .ok_or_else(|| Local::new("cannot create WebRTC offer"))?;
        self.pending = Some(pending);
        self.drain()?;
        Ok(offer.to_sdp_string())
    }

    pub fn answer(&mut self, offer: &str) -> Result<String, Local> {
        let offer = SdpOffer::from_sdp_string(offer).map_err(local)?;
        let answer = self.rtc.sdp_api().accept_offer(offer).map_err(local)?;
        self.drain()?;
        Ok(answer.to_sdp_string())
    }

    pub fn accept(&mut self, answer: &str) -> Result<(), Local> {
        let pending = self
            .pending
            .take()
            .ok_or_else(|| Local::new("unexpected WebRTC answer"))?;
        let answer = SdpAnswer::from_sdp_string(answer).map_err(local)?;
        self.rtc
            .sdp_api()
            .accept_answer(pending, answer)
            .map_err(local)?;
        self.drain()
    }

    pub fn candidate(&mut self, line: &str) -> Result<(), Local> {
        let candidate = Candidate::from_sdp_string(line).map_err(local)?;
        if candidate.proto() == Protocol::Udp && candidate.addr().is_ipv4() == self.local.is_ipv4()
        {
            self.rtc.add_remote_candidate(candidate);
            self.drain()?;
        }
        Ok(())
    }

    /// Browsers can mask the host in a UDP ICE candidate with a temporary .local
    /// name. The SDP parser retains numeric addresses. Resolve the others on the LAN.
    /// Accept either a complete remote description or a trickled candidate line.
    pub async fn resolve_hosts(&mut self, remote: &str) -> Result<usize, Local> {
        if self.paths.direct.is_none() || self.local.is_ipv6() {
            return Ok(0);
        }
        let mut count = 0;
        for line in mdns::resolved(remote).await {
            self.candidate(&line)?;
            count += 1;
        }
        Ok(count)
    }

    /// A false return means the producer should keep the frame and retry it on Drained.
    pub fn send(&mut self, data: &[u8]) -> Result<bool, Local> {
        let id = self
            .id
            .ok_or_else(|| Local::new("WebRTC pipe is not open"))?;
        if data.is_empty() || data.len() > MAX_FRAME {
            return Err(Local::new("invalid WebRTC frame length"));
        }
        let written = self
            .rtc
            .channel(id)
            .ok_or_else(|| Local::new("WebRTC pipe closed"))?
            .write(true, data)
            .map_err(local)?;
        self.drain()?;
        Ok(written)
    }

    pub fn buffered(&mut self) -> Result<usize, Local> {
        let amount = self
            .id
            .and_then(|id| self.rtc.channel(id))
            .map_or(0, |mut ch| ch.buffered_amount());
        self.drain()?;
        Ok(amount)
    }

    /// Drain immediately after each str0m mutation. Keep the resulting datagrams until
    /// the async driver can transmit them, even if its receive future is cancelled.
    fn drain(&mut self) -> Result<(), Local> {
        loop {
            match self.rtc.poll_output().map_err(local)? {
                Output::Timeout(at) => {
                    self.wake = Instant::from_std(at);
                    return Ok(());
                }
                Output::Transmit(packet) => self.packets.push_back(packet),
                Output::Event(Event::ChannelOpen(id, name)) => {
                    let mut ch = self
                        .rtc
                        .channel(id)
                        .ok_or_else(|| Local::new("missing WebRTC channel"))?;
                    if self.id.is_some()
                        || self.opening.is_some_and(|expected| id != expected)
                        || name != label(self.channel)
                        || !ch
                            .config()
                            .is_some_and(|c| c.ordered && c.reliability == Reliability::Reliable)
                    {
                        return Err(Local::new("unexpected WebRTC channel"));
                    }
                    ch.set_buffered_amount_low_threshold(self.low);
                    self.id = Some(id);
                    self.opening = None;
                    self.events.push_back(PipeEvent::Opened);
                    self.events.extend(self.early.drain(..));
                }
                Output::Event(Event::ChannelData(data)) if data.binary => {
                    if Some(data.id) == self.id {
                        self.events.push_back(PipeEvent::Data(data.data));
                    } else if Some(data.id) == self.opening {
                        // Firefox can send its first frame before acknowledging DCEP.
                        // Keep only the expected stream until the channel is verified.
                        self.early_bytes = self
                            .early_bytes
                            .checked_sub(self.frame_cost + data.data.len())
                            .ok_or_else(|| Local::new("WebRTC opening frame backlog"))?;
                        self.early.push(PipeEvent::Data(data.data));
                    }
                }
                Output::Event(Event::ChannelBufferedAmountLow(id)) if Some(id) == self.id => {
                    self.events.push_back(PipeEvent::Drained);
                }
                Output::Event(
                    Event::ChannelClose(_)
                    | Event::Closed
                    | Event::IceConnectionStateChange(IceConnectionState::Disconnected),
                ) => {
                    self.id = None;
                    self.closed = true;
                }
                Output::Event(_) => (),
            }
        }
    }

    /// Drives both ICE and SCTP. A caller keeps polling while waiting for the channel
    /// to open, while sending, and while idle.
    pub async fn recv(&mut self) -> Result<PipeEvent, Local> {
        let mut bytes = [0u8; 4096];
        loop {
            while let Some(packet) = self.packets.front() {
                self.paths.send(packet).await?;
                self.packets.pop_front();
            }
            if let Some(event) = self.events.pop_front() {
                return Ok(event);
            }
            if self.closed || !self.rtc.is_alive() {
                return Ok(PipeEvent::Closed);
            }
            let input = tokio::select! {
                _ = sleep_until(self.wake) => Input::Timeout(Instant::now().into_std()),
                packet = self.paths.recv(&mut bytes) => {
                    let (n,source,destination) = packet?;
                    let Ok(receive) = Receive::new(Protocol::Udp,source,destination,&bytes[..n]) else { continue };
                    Input::Receive(Instant::now().into_std(),receive)
                }
            };
            self.rtc.handle_input(input).map_err(local)?;
            self.drain()?;
        }
    }

    pub async fn wait_open(&mut self, wait: Duration) -> Result<(), Local> {
        match timeout(wait, self.recv())
            .await
            .map_err(|_| Local::new("WebRTC opening timed out"))??
        {
            PipeEvent::Opened => Ok(()),
            _ => Err(Local::new("WebRTC pipe closed during negotiation")),
        }
    }
}
