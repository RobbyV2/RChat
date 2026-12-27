//! The instance's realtime connection, including subscription replay and gap recovery.
#[cfg(feature = "p2p")]
mod files;
mod socket;
#[cfg(feature = "p2p")]
pub use files::{PeerFiles, Receipt};
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::Stream;
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use crate::wire::{At, ClientMsg, WsEvent, backoff, close};
use crate::{Client, Error, Result, api::ChannelMessagesParams};
use socket::{Incoming, Socket};

#[derive(Clone, Default)]
pub struct Subscriptions {
    voice: bool,
    #[cfg(feature = "e2ee")]
    encryption: bool,
    viewing: Option<String>,
    servers: BTreeSet<String>,
    channels: BTreeMap<i64, (String, i64)>,
}

impl Subscriptions {
    /// A foreground voice connection gets the initial roster and incoming
    /// calls before Connected. Neither joining nor ringing can be replayed
    /// on a replacement socket. The stream ends on the first disconnect.
    pub fn voice_session(mut self) -> Self {
        self.voice = true;
        #[cfg(feature = "e2ee")]
        {
            // Observe encrypted offers so a client can decline an unsupported call.
            self.encryption = true;
        }
        self
    }

    /// Include encrypted annotation and device changes in a regular
    /// reconnecting event stream. This does not enroll or unlock a device.
    #[cfg(feature = "e2ee")]
    pub fn encrypted_events(mut self) -> Self {
        self.encryption = true;
        self
    }

    #[cfg(feature = "e2ee")]
    pub(crate) fn device() -> Self {
        Self {
            encryption: true,
            ..Self::default()
        }
    }

    fn capabilities(&self) -> Vec<String> {
        #[cfg(feature = "e2ee")]
        if self.encryption {
            return vec!["e2ee1".into()];
        }
        Vec::new()
    }

    pub fn viewing(mut self, server: impl Into<String>) -> Self {
        self.viewing = Some(server.into());
        self
    }

    pub fn subscribe(mut self, server: impl Into<String>) -> Self {
        self.servers.insert(server.into());
        self
    }

    /// Also recover top-level channel messages after this id when reconnecting.
    pub fn watch(mut self, server: impl Into<String>, channel: i64, after: i64) -> Self {
        let server = server.into();
        self.channels.insert(channel, (server.clone(), after));
        self.subscribe(server)
    }

    async fn apply(&self, socket: &mut Socket) -> Result<()> {
        socket::send(
            socket,
            ClientMsg::Viewing {
                server: self.viewing.clone(),
            },
        )
        .await?;
        socket::send(
            socket,
            ClientMsg::Subscribe {
                servers: self.servers.iter().cloned().collect(),
                grants: Default::default(),
            },
        )
        .await
    }
}

pub enum GatewayEvent {
    Connected,
    Event { event: Box<WsEvent>, catch_up: bool },
    Disconnected { code: u16 },
    Resumed { gap: Duration },
}

/// A bounded stream. Dropping the stream cancels connection attempts and any pending reads.
pub struct Gateway {
    voice: Option<mpsc::Sender<VoiceRequest>>,
    rx: mpsc::Receiver<Result<GatewayEvent>>,
    desired: watch::Sender<Subscriptions>,
    #[cfg(feature = "p2p")]
    files: PeerFiles,
}

struct VoiceRequest {
    frame: ClientMsg,
    sent: tokio::sync::oneshot::Sender<()>,
}

impl Stream for Gateway {
    type Item = Result<GatewayEvent>;
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

impl Gateway {
    /// Write a voice frame on this socket only. Completion means the write
    /// finished. The corresponding roster, call state or refusal is separate.
    pub async fn voice(&self, frame: ClientMsg) -> Result<()> {
        let tx = self.voice.as_ref().ok_or(Error::Transport)?;
        if !matches!(
            frame,
            ClientMsg::VoiceJoin { .. }
                | ClientMsg::VoiceLeave
                | ClientMsg::VoiceAudio { .. }
                | ClientMsg::VoiceStage { .. }
                | ClientMsg::CallStart { .. }
                | ClientMsg::CallAccept { .. }
                | ClientMsg::CallLeave { .. }
                | ClientMsg::CallDecline { .. }
                | ClientMsg::RtcSignal { .. }
        ) {
            return Err(Error::Encode);
        }
        let (sent, rx) = tokio::sync::oneshot::channel();
        tx.try_send(VoiceRequest { frame, sent })
            .map_err(|_| Error::Transport)?;
        rx.await.map_err(|_| Error::Transport)
    }

    #[cfg(feature = "p2p")]
    pub fn peer_files(&self) -> PeerFiles {
        self.files.clone()
    }

    /// Replace the servers and channels in use, retaining progress on watched channels.
    /// After a connection limit (4008), this explicitly requests the connection again.
    pub fn update(&self, subscriptions: Subscriptions) -> Result<()> {
        if self.voice.is_some() || subscriptions.voice {
            return Err(Error::Transport);
        }
        self.desired
            .send(subscriptions)
            .map_err(|_| Error::Transport)
    }
}

impl Client {
    /// Require the same direct route as native peer connections. A proxy
    /// configured for this client also rules out direct ICE gathering.
    #[cfg(feature = "p2p")]
    pub fn voice_origin(&self) -> Result<reqwest::Url> {
        self.peer_origin()
    }

    pub async fn gateway(&self, subscriptions: Subscriptions) -> Result<Gateway> {
        let limits = self.api().instance().send().await?.value.limits;
        let millis = |n: i64| u32::try_from(n).map_err(|_| Error::Decode);
        let timings = backoff::Timings {
            base_ms: millis(limits.reconnect_base_ms)?,
            cap_ms: millis(limits.reconnect_cap_ms)?,
            floor_ms: millis(limits.reconnect_floor_ms)?.max(1),
        };
        Ok(self.connect(subscriptions, timings, millis(limits.catch_up_delay_ms)?))
    }

    fn connect(
        &self,
        subscriptions: Subscriptions,
        timings: backoff::Timings,
        catch_up_ms: u32,
    ) -> Gateway {
        let (tx, rx) = mpsc::channel(64);
        let (voice_tx, voice_rx) = mpsc::channel(16);
        let voice = subscriptions.voice;
        let (desired, changes) = watch::channel(subscriptions);
        #[cfg(feature = "p2p")]
        let (files, queue) = files::channel(self.clone());
        let mut worker = Worker {
            voice: voice.then_some(voice_rx),
            #[cfg(feature = "p2p")]
            queue,
            client: self.clone(),
            tx: tx.clone(),
            changes,
            active: Subscriptions::default(),
            catch_up_ms,
            timings,
            connected: false,
            gap: None,
            trust: None,
            refused: false,
        };
        let owner = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = owner.ended() => {}
                _ = tx.closed() => {}
                _ = worker.run() => {}
            }
        });
        Gateway {
            voice: voice.then_some(voice_tx),
            rx,
            desired,
            #[cfg(feature = "p2p")]
            files,
        }
    }
}

struct Worker {
    voice: Option<mpsc::Receiver<VoiceRequest>>,
    #[cfg(feature = "p2p")]
    queue: files::Queue,
    client: Client,
    tx: mpsc::Sender<Result<GatewayEvent>>,
    changes: watch::Receiver<Subscriptions>,
    active: Subscriptions,
    catch_up_ms: u32,
    timings: backoff::Timings,
    connected: bool,
    gap: Option<Instant>,
    trust: Option<crate::trust::Token>,
    refused: bool,
}

fn elapsed(since: Instant) -> u64 {
    since.elapsed().as_millis().try_into().unwrap_or(u64::MAX)
}

impl Worker {
    async fn emit(&self, event: GatewayEvent) -> Result<()> {
        self.tx.send(Ok(event)).await.map_err(|_| Error::Transport)
    }

    async fn run(&mut self) {
        let mut attempt = 0;
        loop {
            let mut opened = None;
            let code = match self.connection(&mut opened).await {
                Ok(code) => code,
                Err(error) => {
                    if self.tx.send(Err(error)).await.is_err() {
                        return;
                    }
                    1006
                }
            };
            #[cfg(feature = "p2p")]
            self.queue.disconnected();
            if self.connected {
                self.gap.get_or_insert_with(Instant::now);
            }
            if self
                .emit(GatewayEvent::Disconnected { code })
                .await
                .is_err()
            {
                return;
            }
            if self.voice.is_some() {
                return;
            }
            let limited = match close::action(code) {
                close::Action::ChangePassword => return,
                close::Action::WaitForUse => {
                    if self.changes.changed().await.is_err() {
                        return;
                    }
                    continue;
                }
                close::Action::SlowDown => {
                    use rchat_pow::client::{Reopen, reopen};
                    if reopen(code, self.refused) == Reopen::Solve {
                        self.client.trust().renew_socket(self.trust.as_ref()).await;
                        false
                    } else {
                        true
                    }
                }
                close::Action::Authenticate | close::Action::Retry | close::Action::Restart => {
                    false
                }
            };
            attempt = backoff::next_attempt(attempt, opened.map(elapsed), limited);
            let delay = self.timings.delay(attempt - 1, rand::random());
            sleep(Duration::from_millis(delay.into())).await;
        }
    }

    fn refresh(&mut self) {
        let mut next = self.changes.borrow_and_update().clone();
        for (id, (server, after)) in &mut next.channels {
            if let Some((old_server, last)) = self.active.channels.get(id)
                && old_server == server
            {
                *after = (*after).max(*last);
            }
        }
        self.active = next;
    }

    async fn connection(&mut self, opened: &mut Option<Instant>) -> Result<u16> {
        self.refused = false;
        self.trust = self.client.trust().socket_token(&self.client).await?;
        let mut socket = socket::open(&self.client).await?;
        self.refresh();
        let token = self.client.session();
        socket::send(
            &mut socket,
            ClientMsg::Auth {
                token: token.as_ref().map(|s| s.expose().clone()),
                caps: self.active.capabilities(),
                trust: self.trust.as_ref().map(|t| t.expose().clone()),
                client: None,
            },
        )
        .await?;
        self.active.apply(&mut socket).await?;
        socket::barrier(&mut socket).await?;
        let mut pending = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            match tokio::time::timeout_at(deadline, socket::read(&mut socket))
                .await
                .map_err(|_| Error::Transport)??
            {
                Incoming::Closed(code) => {
                    self.refused=pending.iter().any(|s:&String|matches!(serde_json::from_str::<WsEvent>(s),Ok(WsEvent::Error{reason:Some(r),..}) if r.kind==crate::wire::ReasonKind::TrustRequired));
                    return Ok(code);
                }
                Incoming::Ready => break,
                Incoming::Heartbeat => continue,
                Incoming::Text(s) => {
                    if pending.len() >= 128 {
                        return Err(Error::TooLarge);
                    }
                    pending.push(s);
                }
            }
        }
        *opened = Some(Instant::now());
        let mut recovered = BTreeMap::new();
        let mut restart = None;
        if self.voice.is_some() {
            for text in pending.drain(..) {
                self.receive(&mut socket, &text, &mut recovered, &mut restart)
                    .await?;
            }
        }
        if let Some(since) = self.gap {
            let delay = backoff::catch_up(elapsed(since), self.catch_up_ms, rand::random());
            sleep(Duration::from_millis(delay.into())).await;
            self.recover(&mut recovered).await?;
            self.emit(GatewayEvent::Resumed {
                gap: since.elapsed(),
            })
            .await?;
            self.gap = None;
        } else {
            self.emit(GatewayEvent::Connected).await?;
            self.connected = true;
        }
        for text in pending {
            self.receive(&mut socket, &text, &mut recovered, &mut restart)
                .await?;
        }
        loop {
            tokio::select! {
                Some(request) = async {
                    match &mut self.voice {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending().await,
                    }
                } => {
                    if !request.sent.is_closed() {
                        socket::send(&mut socket, request.frame).await?;
                        let _ = request.sent.send(());
                    }
                }
                _ = async { if let Some(at) = restart { sleep_until(at).await } else { std::future::pending().await } } => {
                    let _ = socket.close(None).await;
                    return Ok(close::RESTART.0);
                }
                Some(frame) = async {
                    #[cfg(feature="p2p")]
                    {self.queue.next().await}
                    #[cfg(not(feature="p2p"))]
                    {std::future::pending::<Option<ClientMsg>>().await}
                } => socket::send(&mut socket,frame).await?,
                changed = self.changes.changed() => {
                    changed.map_err(|_| Error::Transport)?;
                    self.refresh();
                    self.active.apply(&mut socket).await?;
                }
                next = timeout(Duration::from_secs(100), socket::read(&mut socket)) => match next.map_err(|_| Error::Transport)?? {
                    Incoming::Closed(code) => return Ok(code),
                    Incoming::Ready | Incoming::Heartbeat => {}
                    Incoming::Text(s) => self.receive(&mut socket,&s, &mut recovered, &mut restart).await?,
                }
            }
        }
    }

    async fn recover(&mut self, recovered: &mut BTreeMap<i64, i64>) -> Result<()> {
        for (channel, (server, after)) in &mut self.active.channels {
            loop {
                let query = ChannelMessagesParams {
                    after: Some(*after),
                    limit: Some(100),
                    ..Default::default()
                };
                let mut page = match self
                    .client
                    .api()
                    .channel_messages(*channel, &query)
                    .send()
                    .await
                {
                    Ok(r) => r.value,
                    Err(Error::Api(e)) if matches!(e.api.status, 403 | 404) => {
                        self.tx
                            .send(Err(Error::Api(e)))
                            .await
                            .map_err(|_| Error::Transport)?;
                        break;
                    }
                    Err(e) => return Err(e),
                };
                let count = page.len();
                page.sort_unstable_by_key(|m| m.id);
                for message in page {
                    if message.id <= *after
                        || message.channel_id != Some(*channel)
                        || message.thread_root_id.is_some()
                    {
                        return Err(Error::Decode);
                    }
                    *after = message.id;
                    recovered.insert(*channel, message.id);
                    let at = At {
                        server: Some(server.clone()),
                        channel_id: Some(*channel),
                        ..Default::default()
                    };
                    let event = Box::new(WsEvent::Message {
                        at,
                        message: Box::new(message),
                    });
                    self.tx
                        .send(Ok(GatewayEvent::Event {
                            event,
                            catch_up: true,
                        }))
                        .await
                        .map_err(|_| Error::Transport)?;
                }
                if count < 100 {
                    break;
                }
            }
        }
        Ok(())
    }

    async fn receive(
        &mut self,
        socket: &mut Socket,
        text: &str,
        recovered: &mut BTreeMap<i64, i64>,
        restart: &mut Option<Instant>,
    ) -> Result<()> {
        #[derive(Deserialize)]
        struct Notice {
            #[serde(rename = "type")]
            kind: String,
            after_ms: Option<u32>,
        }
        let Ok(notice) = serde_json::from_str::<Notice>(text) else {
            return Ok(());
        };
        if rchat_pow::client::renews_on(&notice.kind) {
            self.client.trust().renew_socket(self.trust.as_ref()).await;
            self.trust = self.client.trust().socket_token(&self.client).await?;
            if let Some(t) = &self.trust {
                socket::send(
                    socket,
                    ClientMsg::Trust {
                        trust: t.expose().clone(),
                    },
                )
                .await?;
            }
            return Ok(());
        }
        if notice.kind == "reconnect" {
            if let Some(ms) = notice.after_ms.and_then(close::restart_delay) {
                restart.get_or_insert(Instant::now() + Duration::from_millis(ms.into()));
            }
            return Ok(());
        }
        let Ok(event) = serde_json::from_str::<WsEvent>(text) else {
            return Ok(());
        };
        if matches!(&event, WsEvent::Error{reason:Some(r),..} if r.kind==crate::wire::ReasonKind::TrustRequired)
        {
            self.refused = true;
            return Ok(());
        }
        if let WsEvent::Message { message, .. } = &event
            && message.thread_root_id.is_none()
            && let Some(id) = message.channel_id
            && let Some((_, last)) = self.active.channels.get_mut(&id)
        {
            if recovered.get(&id).is_some_and(|end| message.id <= *end) {
                return Ok(());
            }
            *last = (*last).max(message.id);
        }
        #[cfg(feature = "p2p")]
        if self.queue.deliver(&event) {
            return Ok(());
        }
        let resync = matches!(event, WsEvent::Resync);
        self.emit(GatewayEvent::Event {
            event: Box::new(event),
            catch_up: false,
        })
        .await?;
        if resync {
            let since = Instant::now();
            self.recover(recovered).await?;
            self.emit(GatewayEvent::Resumed {
                gap: since.elapsed(),
            })
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
#[tokio::test]
async fn voice_snapshot_precedes_join_and_disconnect_does_not_replay_voice() {
    use axum::{
        Router,
        extract::{WebSocketUpgrade, ws::Message},
        routing::get,
    };
    use futures_util::{SinkExt, StreamExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/api/v1/ws",
        get(|ws: WebSocketUpgrade| async {
            ws.on_upgrade(|mut socket| async move {
                for _ in 0..3 {
                    assert!(matches!(socket.recv().await, Some(Ok(Message::Text(_)))));
                }
                let snapshot =
                    r#"{"type":"voice_state","server":"club","channel_id":1,"users":["alice"]}"#;
                socket.send(Message::Text(snapshot.into())).await.unwrap();
                assert!(matches!(socket.recv().await, Some(Ok(Message::Ping(_)))));
                socket.flush().await.unwrap();
                let Some(Ok(Message::Text(join))) = socket.recv().await else {
                    panic!()
                };
                assert!(matches!(
                    serde_json::from_str::<ClientMsg>(&join).unwrap(),
                    ClientMsg::VoiceJoin {
                        channel_id: 1,
                        muted: true,
                        deafened: false
                    }
                ));
                socket.send(Message::Close(None)).await.unwrap();
            })
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = Client::builder(format!("http://{address}"))
        .build()
        .unwrap();
    let mut gateway = client.connect(
        Subscriptions::default().voice_session(),
        backoff::Timings {
            floor_ms: 1,
            base_ms: 1,
            cap_ms: 10,
        },
        0,
    );
    timeout(Duration::from_secs(5), async {
        let GatewayEvent::Event { event, .. } = gateway.next().await.unwrap().unwrap() else {
            panic!()
        };
        assert!(matches!(*event, WsEvent::VoiceState { channel_id: 1, .. }));
        assert!(matches!(
            gateway.next().await.unwrap().unwrap(),
            GatewayEvent::Connected
        ));
        assert!(
            gateway
                .voice(ClientMsg::Viewing { server: None })
                .await
                .is_err()
        );
        gateway
            .voice(ClientMsg::VoiceJoin {
                channel_id: 1,
                muted: true,
                deafened: false,
            })
            .await
            .unwrap();
        assert!(matches!(
            gateway.next().await.unwrap().unwrap(),
            GatewayEvent::Disconnected { .. }
        ));
        assert!(gateway.next().await.is_none());
        assert!(gateway.voice(ClientMsg::VoiceLeave).await.is_err());
    })
    .await
    .unwrap();
    server.abort();
}
