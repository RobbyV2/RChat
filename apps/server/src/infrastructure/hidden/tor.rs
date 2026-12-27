//! Check this site's operator-managed Tor service over a dedicated local
//! SOCKSPort. The operator owns the onion key and the inbound forwarding.
//! Only the card challenge can use the stream, even after SOCKS succeeds.
use std::io::{self, ErrorKind};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use rchat_netcard::wire::route::Kind;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;

#[cfg(test)]
mod tests;

const CONNECT_LIMIT: Duration = Duration::from_secs(30);

pub(super) fn valid_host(host: &str) -> bool {
    rchat_netcard::valid_hidden_host(Kind::Onion, host)
}

fn local(endpoint: SocketAddr) -> bool {
    endpoint.port() != 0
        && match endpoint {
            SocketAddr::V4(addr) => *addr.ip() == Ipv4Addr::LOCALHOST,
            SocketAddr::V6(addr) => {
                *addr.ip() == Ipv6Addr::LOCALHOST && addr.scope_id() == 0 && addr.flowinfo() == 0
            }
        }
}

/// Called by the hidden-site coordinator with the configured mirror host.
/// There is no destination URL, resolver, redirect handler or fallback path.
pub(super) async fn challenge(
    endpoint: SocketAddr,
    host: &str,
    nonce: &str,
) -> io::Result<Vec<u8>> {
    check(endpoint, host, nonce, TcpStream::connect).await
}

async fn check<S, F>(
    endpoint: SocketAddr,
    host: &str,
    nonce: &str,
    connect: impl FnOnce(SocketAddr) -> F,
) -> io::Result<Vec<u8>>
where
    F: Future<Output = io::Result<S>>,
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    if !local(endpoint) || !valid_host(host) || !super::http::token(nonce) {
        return Err(ErrorKind::InvalidInput.into());
    }
    // One deadline includes the local dial, method selection and circuit.
    let stream = timeout(CONNECT_LIMIT, async {
        let mut stream = connect(endpoint).await?;
        // Offer only SOCKS5 with no authentication on the dedicated port.
        stream.write_all(&[5, 1, 0]).await?;
        stream.flush().await?;
        let mut method = [0; 2];
        stream.read_exact(&mut method).await?;
        if method != [5, 0] {
            return Err(io::Error::from(ErrorKind::PermissionDenied));
        }

        // CONNECT, reserved zero, ATYP=domain. Tor receives the canonical
        // onion host verbatim. The only service port is HTTP on 80.
        let mut request = vec![5, 1, 0, 3, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&80u16.to_be_bytes());
        stream.write_all(&request).await?;
        stream.flush().await?;

        let mut reply = [0; 4];
        stream.read_exact(&mut reply).await?;
        let [5, 0, 0, kind] = reply else {
            return Err(ErrorKind::ConnectionRefused.into());
        };
        // Consume BND.ADDR and BND.PORT exactly. Neither is a route or a
        // name to resolve. A domain in the reply has a one-byte length.
        let length = match kind {
            1 => 4,
            4 => 16,
            3 => usize::from(stream.read_u8().await?),
            _ => 0,
        };
        if length == 0 {
            return Err(ErrorKind::InvalidData.into());
        }
        let mut discard = [0; 255 + 2];
        stream.read_exact(&mut discard[..length + 2]).await?;
        Ok(stream)
    })
    .await??;
    super::request(stream, host, nonce).await
}
