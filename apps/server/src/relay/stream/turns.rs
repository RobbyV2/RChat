use super::*;
use arc_swap::ArcSwap;
use rchat_turn_stream::{SESSION_BUFFER_MAX, next_packet};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Semaphore,
    time::timeout,
};
use tokio_rustls::TlsAcceptor;

/// Share the live certificate with HTTPS. TURN uses its own ALPN identifier.
pub(crate) async fn tls(
    listener: TcpListener,
    cert: Arc<ArcSwap<rustls::ServerConfig>>,
    relay: Arc<Relay>,
    limits: ServerLimits,
) {
    let pending = Arc::new(Semaphore::new(256));
    let mut stop = relay.stop.subscribe();
    let limits = Arc::new(limits);
    loop {
        let accepted = tokio::select! {
            _ = stop.changed() => break,
            result = listener.accept() => result,
        };
        let Ok((tcp, peer)) = accepted else {
            tokio::time::sleep(Duration::from_millis(100)).await;
            continue;
        };
        let Ok(permit) = pending.clone().try_acquire_owned() else {
            continue;
        };
        let mut config = (**cert.load()).clone();
        config.alpn_protocols = vec![b"stun.turn".to_vec()];
        let relay = relay.clone();
        let limits = limits.clone();
        let mut closed = stop.clone();
        tokio::spawn(async move {
            let Ok(Ok(tls)) = timeout(
                ALLOCATE_DEADLINE,
                TlsAcceptor::from(Arc::new(config)).accept(tcp),
            )
            .await
            else {
                return;
            };
            let (mut input, mut sink) = tokio::io::split(tls);
            let (out, mut rx) = Output::new();
            let mut session = Session::new(&relay, &out, peer.ip(), None);
            let receive = async {
                let mut pending = Some(permit);
                let mut lease: Option<Lease> = None;
                let mut buffer = Vec::with_capacity(2048);
                let mut part = [0u8; 4096];
                loop {
                    let n = (SESSION_BUFFER_MAX - buffer.len()).min(part.len());
                    if n == 0 {
                        break;
                    }
                    let deadline = session.deadline;
                    let count = tokio::select! {
                        _ = async { if let Some(d) = deadline { tokio::time::sleep_until(d).await; } }, if deadline.is_some() => break,
                        _ = async { if let Some(ref mut l) = lease { let _ = l.revoked.changed().await; } }, if lease.is_some() => break,
                        result = input.read(&mut part[..n]) => match result { Ok(0) | Err(_) => break, Ok(n) => n },
                    };
                    buffer.extend_from_slice(&part[..count]);
                    let mut offset = 0;
                    loop {
                        let Ok(packet) = next_packet(&buffer[offset..]) else {
                            return;
                        };
                        let Some((bytes, consumed)) = packet else {
                            break;
                        };
                        let Ok(holder) = session.packet(bytes).await else {
                            return;
                        };
                        if let Some(name) = holder
                            && lease.is_none()
                        {
                            let Ok(cap) = relay.streams.admit(&name, &limits) else {
                                return;
                            };
                            if !relay.shared.holds(session.pipe_addr()) {
                                return;
                            }
                            lease = Some(cap);
                            pending.take();
                        }
                        offset += consumed;
                    }
                    buffer.drain(..offset);
                }
            };
            let send = async {
                while let Some(packet) = rx.recv().await {
                    if sink.write_all(&packet.bytes).await.is_err() {
                        return;
                    }
                }
            };
            tokio::select! {
                _ = receive => {}
                _ = send => {}
                _ = closed.changed() => {}
                _ = out.closed.notified() => {}
            }
            session.finish().await;
        });
    }
}
