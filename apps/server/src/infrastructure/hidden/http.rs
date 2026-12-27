//! Exactly one HTTP/1 request on the transport's already connected stream.
//! No HTTP client with a DNS resolver, redirect policy, or retry path.
use std::io::{self, ErrorKind};

use axum::body::{Body, to_bytes};
use axum::http::{HeaderMap, Request, StatusCode, header};
use hyper::client::conn::http1;
use hyper_util::rt::TokioIo;
use rchat_netcard::CARD_MAX;
use tokio::io::{AsyncRead, AsyncWrite};

use super::{CARD_PATH, CHALLENGE, MEDIA_TYPE, PROOF, i2p, tor};

pub(super) fn single<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let values = headers.get_all(name);
    let mut fields = values.iter();
    let field = fields.next()?.to_str().ok()?;
    fields.next().is_none().then_some(field)
}

pub(super) fn token(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn invalid() -> io::Error {
    ErrorKind::InvalidData.into()
}

pub(super) async fn request<S>(stream: S, host: &str, nonce: &str) -> io::Result<Vec<u8>>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    if !token(nonce) {
        return Err(ErrorKind::InvalidInput.into());
    }
    let uri = if tor::valid_host(host) {
        CARD_PATH.to_owned()
    } else if i2p::valid_host(host) {
        format!("http://{host}{CARD_PATH}")
    } else {
        return Err(ErrorKind::InvalidInput.into());
    };
    let req = Request::get(uri)
        .header(header::HOST, host)
        .header(header::CONNECTION, "close")
        .header(header::ACCEPT, MEDIA_TYPE)
        .header(CHALLENGE, nonce)
        .body(Body::empty())
        .map_err(|_| invalid())?;
    let (mut sender, connection) = http1::Builder::new()
        .max_headers(48)
        .max_buf_size(16 * 1024)
        .handshake(TokioIo::new(stream))
        .await
        .map_err(|_| invalid())?;
    let read = async move {
        let res = sender.send_request(req).await.map_err(|_| invalid())?;
        let headers = res.headers();
        let proof = single(headers, PROOF)
            .filter(|v| token(v))
            .ok_or_else(invalid)?;
        let length = single(headers, "content-length")
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (1..=CARD_MAX).contains(n))
            .ok_or_else(invalid)?;
        if res.status() != StatusCode::OK
            || single(headers, "content-type") != Some(MEDIA_TYPE)
            || [
                header::LOCATION,
                header::TRANSFER_ENCODING,
                header::CONTENT_ENCODING,
                header::SET_COOKIE,
                header::UPGRADE,
            ]
            .iter()
            .any(|h| headers.contains_key(h))
        {
            return Err(invalid());
        }
        let mut answer = proof.as_bytes().to_vec();
        let data = to_bytes(Body::new(res.into_body()), length)
            .await
            .map_err(|_| invalid())?;
        if data.len() != length {
            return Err(invalid());
        }
        answer.extend_from_slice(&data);
        Ok(answer)
    };
    // Drive both halves in this task. Cancelling the outer deadline also
    // drops the socket if the remote is still sending headers or a body.
    tokio::pin!(read);
    tokio::select! {
        result = &mut read => result,
        _ = connection => read.await,
    }
}
