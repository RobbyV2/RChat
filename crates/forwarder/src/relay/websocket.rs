use super::*;
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_tungstenite::{
    WebSocketStream, client_async_with_config,
    tungstenite::{
        Error, Message, client::IntoClientRequest, http::header::SEC_WEBSOCKET_PROTOCOL,
        protocol::WebSocketConfig,
    },
};
use wire::Frame;

type Socket = WebSocketStream<Box<dyn Stream>>;
enum Failure {
    Expired,
    Other,
}

async fn connect(tunnel: &Tunnel, grant: &Grant) -> Result<Socket, Failure> {
    let dest = &tunnel.route.target().destination;
    let scheme = if grant.tls { "wss" } else { "ws" };
    let url = format!(
        "{scheme}://{}:{}/api/v1/relay/stream",
        dest.host().as_str(),
        dest.port()
    );
    let mut request = url.into_client_request().map_err(|_| Failure::Other)?;
    let protocols = wire::offered(grant.ticket.expose_secret());
    request.headers_mut().insert(
        SEC_WEBSOCKET_PROTOCOL,
        protocols.parse().map_err(|_| Failure::Other)?,
    );
    let socket = tunnel.dial(grant.tls).await.map_err(|_| Failure::Other)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(wire::TURN_FRAME_MAX + 3))
        .max_frame_size(Some(wire::TURN_FRAME_MAX + 3))
        .write_buffer_size(0)
        .max_write_buffer_size(wire::OUTBOUND_QUEUE_MAX);
    let (ws, reply) = client_async_with_config(request, socket, Some(config))
        .await
        .map_err(|error| match error {
            Error::Http(response) if response.status() == 404 => Failure::Expired,
            _ => Failure::Other,
        })?;
    let protocols = reply.headers().get_all(SEC_WEBSOCKET_PROTOCOL);
    if protocols.iter().count() != 1 || protocols.iter().next().is_none_or(|v| v != wire::PROTOCOL)
    {
        return Err(Failure::Other);
    }
    Ok(ws)
}

fn live(access: &Access) -> Option<&Grant> {
    match access {
        Access::Stream(grant) if grant.expires_at > now() => Some(grant),
        _ => None,
    }
}

async fn open(tunnel: &Tunnel, access: &mut watch::Receiver<Access>) -> Option<Socket> {
    for attempt in 0..2 {
        let grant = live(&access.borrow_and_update())?.clone();
        match timeout(TIMEOUT, connect(tunnel, &grant)).await {
            Ok(Ok(socket)) => return Some(socket),
            Ok(Err(Failure::Expired)) if attempt == 0 => {
                let _ = tunnel.renewal.send(Renewal {
                    owner: tunnel.tag.clone(),
                    instance: tunnel.route.target().destination.clone(),
                });
                timeout(TIMEOUT, access.changed()).await.ok()?.ok()?;
            }
            _ => break,
        }
    }
    None
}

pub(super) async fn serve(
    tunnel: Tunnel,
    listener: TcpListener,
    mut access: watch::Receiver<Access>,
) {
    let mut idle = Instant::now() + IDLE;
    while let Ok(Ok((first, addr))) = timeout_at(idle, listener.accept()).await {
        if !addr.ip().is_loopback() {
            continue;
        }
        let Some(ws) = open(&tunnel, &mut access).await else {
            tunnel.refused();
            continue;
        };
        let closed = multiplex(&tunnel, ws, &listener, first, &mut access).await;
        idle = closed.unwrap_or_else(Instant::now) + IDLE;
    }
}

struct Packet {
    id: u16,
    data: Vec<u8>,
    _bytes: OwnedSemaphorePermit,
}

struct Session {
    tx: mpsc::Sender<Packet>,
    room: Arc<Semaphore>,
}

struct Sessions {
    peers: HashMap<u16, Session>,
    tasks: JoinSet<u16>,
    tx: mpsc::Sender<Packet>,
    room: Arc<Semaphore>,
    last: u16,
}

impl Sessions {
    async fn add(&mut self, ws: &mut Socket, local: TcpStream, access: Access) -> Option<()> {
        if self.peers.len() >= MAX_SESSIONS {
            return Some(());
        }
        let id = self.last.checked_add(1)?;
        self.last = id;
        send(ws, Frame::Open(id)).await?;
        let (tx, rx) = mpsc::channel(64);
        self.peers.insert(
            id,
            Session {
                tx,
                room: Arc::new(Semaphore::new(wire::SESSION_BUFFER_MAX)),
            },
        );
        let room = self.room.clone();
        let tx = self.tx.clone();
        self.tasks.spawn(async move {
            let _ = pipe(local, id, access, tx, room, rx).await;
            id
        });
        Some(())
    }

    fn deliver(&self, id: u16, data: &[u8]) {
        let Some(session) = self.peers.get(&id) else {
            return;
        };
        // TURN carries datagrams. A stalled reader loses packets while the other
        // sessions on this socket keep making progress.
        if let Ok(room) = session
            .room
            .clone()
            .try_acquire_many_owned(data.len() as u32)
        {
            let _ = session.tx.try_send(Packet {
                id,
                data: wire::padded(data),
                _bytes: room,
            });
        }
    }
}

async fn send(ws: &mut Socket, frame: Frame<'_>) -> Option<()> {
    timeout(TIMEOUT, ws.send(Message::Binary(frame.encode().into())))
        .await
        .ok()?
        .ok()
}

async fn pipe(
    local: TcpStream,
    id: u16,
    access: Access,
    tx: mpsc::Sender<Packet>,
    room: Arc<Semaphore>,
    mut rx: mpsc::Receiver<Packet>,
) -> io::Result<()> {
    let (mut reader, mut writer) = local.into_split();
    let mut incoming = Incoming::new(access);
    tokio::select! {
        result = async {
            loop {
                let data = incoming.next(&mut reader).await?;
                let bytes = room.clone().acquire_many_owned(data.len() as u32).await
                    .map_err(|_| io::ErrorKind::BrokenPipe)?;
                tx.send(Packet { id, data, _bytes: bytes }).await.map_err(|_| io::ErrorKind::BrokenPipe)?;
            }
        } => result,
        result = async {
            while let Some(packet) = rx.recv().await {
                writer.write_all(&packet.data).await?;
            }
            Ok(())
        } => result,
    }
}

async fn multiplex(
    tunnel: &Tunnel,
    mut ws: Socket,
    listener: &TcpListener,
    first: TcpStream,
    access: &mut watch::Receiver<Access>,
) -> Option<Instant> {
    let (tx, mut packets) = mpsc::channel(256);
    let mut sessions = Sessions {
        peers: HashMap::new(),
        tasks: JoinSet::new(),
        last: 0,
        room: Arc::new(Semaphore::new(wire::OUTBOUND_QUEUE_MAX)),
        tx,
    };
    let initial = access.borrow().clone();
    sessions.add(&mut ws, first, initial).await?;
    let mut idle = Instant::now();
    loop {
        tokio::select! {
            _ = sleep_until(idle + wire::EMPTY_SOCKET), if sessions.peers.is_empty() => return Some(idle),
            changed = access.changed() => {
                changed.ok()?;
                let grant = live(&access.borrow_and_update())?.clone();
                send(&mut ws, Frame::Renew(grant.ticket.expose_secret())).await?;
            }
            ready = listener.accept() => {
                let (peer, addr) = ready.ok()?;
                let next = access.borrow().clone();
                if !addr.ip().is_loopback() || live(&next).is_none() {
                    tunnel.refused();
                    continue;
                }
                sessions.add(&mut ws, peer, next).await?;
            }
            result = sessions.tasks.join_next(), if !sessions.tasks.is_empty() => {
                let id = result?.ok()?;
                if sessions.peers.remove(&id).is_some() {
                    send(&mut ws, Frame::Close(id)).await?;
                    if sessions.peers.is_empty() { idle = Instant::now(); }
                }
            }
            packet = packets.recv() => {
                let packet = packet?;
                if sessions.peers.contains_key(&packet.id) {
                    send(&mut ws, Frame::Data(packet.id, &packet.data)).await?;
                }
            }
            next = ws.next() => match next?.ok()? {
                Message::Binary(buf) => match Frame::read(&buf)? {
                    Frame::Data(id,data) => sessions.deliver(id,data),
                    frame @ (Frame::Close(id)|Frame::Refused(id,_)) => {
                        if sessions.peers.remove(&id).is_some() && sessions.peers.is_empty() {
                            idle = Instant::now();
                        }
                        if matches!(frame,Frame::Refused(_, _)) { tunnel.refused(); }
                    }
                    _ => return None,
                },
                Message::Ping(_) => timeout(TIMEOUT, ws.flush()).await.ok()?.ok()?,
                Message::Pong(_) => {}
                Message::Close(_) => return sessions.peers.is_empty().then_some(idle),
                _ => return None,
            },
        }
    }
}
