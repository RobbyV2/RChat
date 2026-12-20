//! One request per connection. Hyper owns message framing in both directions,
//! including streaming uploads and the bytes left over after an upgrade.
use super::{Local, USER};
use crate::{Connection, dial::basic};
use http_body_util::{BodyExt, Empty, combinators::UnsyncBoxBody};
use hyper::{
    HeaderMap, Method, Request, Response, StatusCode, Uri,
    body::{Bytes, Incoming},
    header::{self, HeaderName, HeaderValue},
    service::service_fn,
    upgrade::{OnUpgrade, Upgraded},
};
use hyper_util::rt::{TokioIo, TokioTimer};
use rchat_route::{Entry, Target, guard::Destination, route_for_hidden};
use secrecy::ExposeSecret;
use std::{convert::Infallible, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{io::copy_bidirectional, net::TcpStream, sync::mpsc};

type Body = UnsyncBoxBody<Bytes, hyper::Error>;
type Reply = Response<Body>;
enum Tunnel {
    Connect(OnUpgrade, Connection),
    WebSocket(OnUpgrade, OnUpgrade),
}

fn status(code: StatusCode) -> Reply {
    let body = Empty::<Bytes>::new().map_err(|e| match e {}).boxed_unsync();
    let mut response = Response::new(body);
    *response.status_mut() = code;
    response
}

fn clean(fields: &mut HeaderMap, hidden: bool, websocket: bool) {
    let nominated: Vec<_> = fields
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|v| v.trim().parse::<HeaderName>().ok())
        .collect();
    for name in nominated {
        fields.remove(name);
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-connection",
        "proxy-authenticate",
        "proxy-authorization",
        "transfer-encoding",
        "te",
        "trailer",
        "upgrade",
    ] {
        fields.remove(name);
    }
    if hidden {
        for name in ["cookie", "set-cookie", "referer"] {
            fields.remove(name);
        }
    }
    if websocket {
        fields.insert(header::CONNECTION, HeaderValue::from_static("Upgrade"));
        fields.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
    }
}

fn body(incoming: Incoming, hidden: bool) -> Body {
    incoming
        .map_frame(move |mut frame| {
            if let Some(fields) = frame.trailers_mut() {
                clean(fields, hidden, false);
            }
            frame
        })
        .boxed_unsync()
}

fn hidden_uri(uri: &Uri, token: &str) -> Option<Uri> {
    if uri.scheme().is_some() || uri.authority().is_some() {
        return None;
    }
    let path = uri.path_and_query()?.as_str().strip_prefix("/g/")?;
    let (key, rest) = path.split_once('/')?;
    if !bool::from(key.as_bytes().ct_eq(token.as_bytes())) {
        return None;
    }
    format!("/{rest}").parse().ok()
}

fn upgrade(fields: &HeaderMap) -> bool {
    fields
        .get(header::UPGRADE)
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && fields
            .get_all(header::CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
}

impl Local {
    pub(super) async fn http(self: Arc<Self>, socket: TcpStream, challenge: bool) {
        let (tx, mut rx) = mpsc::channel(1);
        let service = service_fn(move |request| {
            let local = self.clone();
            let tx = tx.clone();
            async move {
                let response = local
                    .request(request, challenge, tx)
                    .await
                    .unwrap_or_else(status);
                Ok::<_, Infallible>(response)
            }
        });
        let served = hyper::server::conn::http1::Builder::new()
            .keep_alive(false)
            .max_headers(64)
            .max_buf_size(32768)
            .timer(TokioTimer::new())
            .header_read_timeout(Duration::from_secs(30))
            .serve_connection(TokioIo::new(socket), service)
            .with_upgrades()
            .await;
        if served.is_err() {
            return;
        }
        // This task belongs to the listener's JoinSet, so dropping the endpoint
        // always tears down a tunnel even if neither side sends another byte.
        match rx.try_recv() {
            Ok(Tunnel::Connect(local, mut remote)) => {
                if let Ok(client) = local.await {
                    let _ = copy_bidirectional(&mut TokioIo::new(client), &mut remote).await;
                }
            }
            Ok(Tunnel::WebSocket(local, remote)) => {
                if let Ok((a, b)) = tokio::try_join!(local, remote) {
                    let _ =
                        copy_bidirectional(&mut TokioIo::<Upgraded>::new(a), &mut TokioIo::new(b))
                            .await;
                }
            }
            Err(_) => {}
        }
    }

    async fn request(
        &self,
        mut request: Request<Incoming>,
        challenge: bool,
        tx: mpsc::Sender<Tunnel>,
    ) -> Result<Reply, StatusCode> {
        use StatusCode as Code;
        if challenge {
            let mut fields = request
                .headers()
                .get_all(header::PROXY_AUTHORIZATION)
                .iter();
            let expected = basic(USER, self.token.expose_secret());
            let valid = fields
                .next()
                .and_then(|v| v.as_bytes().strip_prefix(b"Basic "))
                .is_some_and(|v| bool::from(v.ct_eq(expected.as_bytes())));
            if !valid || fields.next().is_some() {
                let mut response = status(Code::PROXY_AUTHENTICATION_REQUIRED);
                response.headers_mut().insert(
                    header::PROXY_AUTHENTICATE,
                    HeaderValue::from_static("Basic realm=\"RChat\""),
                );
                return Ok(response);
            }
        }
        let entry = self.principal.entry();
        let connect = request.method() == Method::CONNECT;
        let uri = request.uri();
        let hidden = self.site.is_some();
        let (authority, socket) = if let Some(site) = &self.site {
            if connect {
                return Err(Code::NOT_FOUND);
            }
            let path = hidden_uri(uri, self.token.expose_secret()).ok_or(Code::NOT_FOUND)?;
            *request.uri_mut() = path;
            let Entry::Account { tag, .. } = entry else {
                return Err(Code::NOT_FOUND);
            };
            let dest = &site.destination;
            let target = Target {
                destination: dest.clone(),
                tag: Some(tag.clone()),
            };
            let route = route_for_hidden(&self.forwarder.policy(), target);
            let authority = match dest.port() {
                80 => dest.host().as_str().to_owned(),
                port => format!("{}:{port}", dest.host().as_str()),
            };
            (authority, self.forwarder.connect_route(entry, &route).await)
        } else {
            if !connect && !matches!(uri.scheme_str(), Some("http" | "ws")) {
                return Err(Code::BAD_REQUEST);
            }
            let authority = uri.authority().ok_or(Code::BAD_REQUEST)?;
            if authority.as_str().contains('@') {
                return Err(Code::BAD_REQUEST);
            }
            let port = match authority.port_u16() {
                Some(port) => port,
                None if !connect && !authority.as_str().contains(':') => 80,
                _ => return Err(Code::BAD_REQUEST),
            };
            let dest = Destination::new(authority.host(), port).ok_or(Code::BAD_REQUEST)?;
            let authority = authority.to_string();
            if !connect {
                let path = uri.path_and_query().map(|v| v.as_str()).unwrap_or("/");
                *request.uri_mut() = path.parse().map_err(|_| Code::BAD_REQUEST)?;
            }
            (authority, self.forwarder.connect(entry, dest).await)
        };
        let socket = socket.map_err(|_| Code::BAD_GATEWAY)?;
        if connect {
            tx.try_send(Tunnel::Connect(hyper::upgrade::on(request), socket))
                .map_err(|_| Code::BAD_GATEWAY)?;
            return Ok(status(Code::OK));
        }
        let ws = request.method() == Method::GET && upgrade(request.headers());
        let client = ws.then(|| hyper::upgrade::on(&mut request));
        clean(request.headers_mut(), hidden, ws);
        request.headers_mut().insert(
            header::HOST,
            HeaderValue::from_str(&authority).map_err(|_| Code::BAD_REQUEST)?,
        );
        let (mut upstream, connection) =
            hyper::client::conn::http1::handshake(TokioIo::new(socket))
                .await
                .map_err(|_| Code::BAD_GATEWAY)?;
        tokio::spawn(async move {
            let _ = connection.with_upgrades().await;
        });
        let mut response = upstream
            .send_request(request.map(|v| body(v, hidden)))
            .await
            .map_err(|_| Code::BAD_GATEWAY)?;
        let switching = response.status() == Code::SWITCHING_PROTOCOLS;
        if switching {
            if !upgrade(response.headers()) {
                return Err(Code::BAD_GATEWAY);
            }
            tx.try_send(Tunnel::WebSocket(
                client.ok_or(Code::BAD_GATEWAY)?,
                hyper::upgrade::on(&mut response),
            ))
            .map_err(|_| Code::BAD_GATEWAY)?;
        }
        clean(response.headers_mut(), hidden, switching);
        Ok(response.map(|v| body(v, hidden)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn gateway_strips_both_cookie_directions_and_keeps_path_encoding() {
        let uri = "/g/key/files/a%2Fb?q=1".parse().unwrap();
        assert_eq!(hidden_uri(&uri, "key").unwrap(), "/files/a%2Fb?q=1");
        assert!(hidden_uri(&uri, "ke").is_none());
        assert!(hidden_uri(&"http://bad.invalid/g/key/".parse().unwrap(), "key").is_none());
        let mut fields = HeaderMap::new();
        for name in [
            "cookie",
            "set-cookie",
            "referer",
            "proxy-authorization",
            "proxy-authenticate",
            "x-private",
        ] {
            fields.append(name, HeaderValue::from_static("fixture"));
        }
        fields.insert("connection", HeaderValue::from_static("X-Private"));
        clean(&mut fields, true, false);
        assert!(fields.is_empty());
    }
}
