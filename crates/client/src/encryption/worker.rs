use super::{
    Application, Approval, FileKey, GroupAction, MessageBody, Request, Start, Started,
    files::Files,
    host::{Confirmation, Driver, Native, discovery},
    network::Network,
};
use crate::{
    Client, Error, GatewayEvent, Result, Secret, Subscriptions, api,
    wire::{MessageE2ee, WsEvent},
};
use futures_util::StreamExt;
use rchat_e2ee::{
    codec,
    device::{
        approve::{ApproveQr, keys_hash},
        content::{Fields, Opened, Signer},
        core::{Approved, Core, Fail, Limits, Received, SetUp, Setup, certified, own_key_alarm},
        host::{Host, Net, NetError},
        owner::OpenedContent,
        sync::{GroupState, Me, Sync},
    },
    envelope::{Envelope, Row},
};
use std::{rc::Rc, time::Duration};
use tokio::sync::{mpsc, oneshot};
use zeroize::{Zeroize, Zeroizing};

pub(super) type Engine = Sync<Native, Driver>;

pub(super) fn failed(e: Fail) -> Error {
    match e {
        Fail::Refused(401 | 403) => Error::Credential,
        Fail::Stored => Error::Storage,
        _ => Error::Encrypted,
    }
}

fn network(e: NetError) -> Error {
    match e {
        NetError::Local(_) => Error::Transport,
        NetError::Status(s) => failed(Fail::Refused(s)),
    }
}

async fn setup(
    client: &Client,
    username: String,
    label: Option<&str>,
    proof: Option<api::ReAuthBody>,
    pending_id: Option<&str>,
) -> Result<(Engine, Started)> {
    let site = discovery(client).await?;
    let open = if pending_id.is_some() {
        Files::resume_with_vault
    } else {
        Files::open_with_vault
    };
    let files = open(
        client.data_dir().ok_or(Error::Storage)?,
        client.origin(),
        &username,
        client.storage_vault(),
    )
    .map_err(|_| Error::Storage)?;
    let core = Rc::new(
        Core::start(
            Native {
                files,
                net: Network(client.clone(), None),
            },
            true,
        )
        .await
        .map_err(failed)?,
    );
    if let Some(id) = pending_id {
        super::backup::check_pending(&core, &username, id).await?;
    } else if let Some(label) = label {
        let setup = SetUp {
            username: &username,
            label,
            shared: false,
            limits: Limits {
                keypackages_per_device: site.keypackages_per_device,
                keypackage_days: site.keypackage_days,
            },
        };
        let outcome = core
            .set_up(setup, proof.map(Confirmation).as_ref())
            .await
            .map_err(failed)?;
        if matches!(outcome, Setup::First { .. }) {
            return Err(Error::Credential);
        }
    }
    let device = core.device().map_err(failed)?.ok_or(Error::Credential)?;
    if device.username != username || device.shared {
        return Err(Error::Credential);
    }
    let me = Me {
        username,
        device: device.id.clone(),
        signature_pub: device.signature_pub.clone(),
    };
    let hooks = Driver {
        core: core.clone(),
        site: site.into(),
    };
    let sync = Sync::new(core.clone(), hooks, me);
    if pending_id.is_some() {
        return Ok((
            sync,
            Started {
                id: device.id,
                approval: None,
            },
        ));
    }
    let approval = if active(&sync).await? {
        None
    } else if label.is_none() {
        return Err(Error::Credential);
    } else {
        let code = core.ask().await.map_err(failed)?;
        let payload = ApproveQr {
            username: device.username,
            device_id: device.id.clone(),
            keys: keys_hash(&device.signature_pub, &device.history_pub).ok_or(Error::Encrypted)?,
            code,
        };
        Some(Approval {
            qr: Secret::new(payload.text()),
            code: Secret::new(payload.code),
        })
    };
    sync.start().await.map_err(failed)?;
    Ok((
        sync,
        Started {
            id: device.id,
            approval,
        },
    ))
}

async fn setup_application(client: &Client, app: Application) -> Result<(Engine, Started)> {
    let core = Rc::new(app.core(client).await?);
    let device = core.device().map_err(failed)?.ok_or(Error::Credential)?;
    if device.username != app.username || device.shared {
        return Err(Error::Credential);
    }
    let me = Me {
        username: device.username,
        device: device.id.clone(),
        signature_pub: device.signature_pub,
    };
    let hooks = Driver {
        core: core.clone(),
        site: discovery(client).await?.into(),
    };
    let sync = Sync::new(core, hooks, me);
    if !active(&sync).await? {
        return Err(Error::Credential);
    }
    sync.start().await.map_err(failed)?;
    sync.top_up().await.map_err(failed)?;
    sync.catch_up().await.map_err(failed)?;
    Ok((
        sync,
        Started {
            id: device.id,
            approval: None,
        },
    ))
}

pub(super) async fn active(sync: &Engine) -> Result<bool> {
    authorized(sync, None).await
}

async fn authorized(sync: &Engine, group: Option<&str>) -> Result<bool> {
    let me = sync.me();
    let core = sync.core();
    let state = core.host().net.me().await.map_err(network)?;
    let device = state
        .device
        .filter(|d| d.id == me.device)
        .ok_or(Error::Credential)?;
    if let Some(id) = &core.host().net.1 {
        if device.state != "active" {
            return Err(Error::Credential);
        }
        let dir = core
            .host()
            .net
            .directory(&me.username)
            .await
            .map_err(network)?;
        let chats = core
            .application_chats(id, &dir)
            .await
            .map_err(failed)?
            .ok_or(Error::Credential)?;
        if let Some(gid) = group
            && !chats
                .groups
                .iter()
                .any(|g| g.group_id == gid && g.channels.is_empty())
        {
            return Err(Error::Credential);
        }
        return Ok(true);
    }
    match device.state.as_str() {
        "pending" => Ok(false),
        "active" => {
            if core.identity().await.map_err(failed)?.is_none() {
                match core.receive_approval(&me.username, &me.device).await {
                    Ok(Received::Installed) => {
                        sync.catch_up().await.map_err(failed)?;
                    }
                    Ok(Received::BadCode) => return Err(Error::Encrypted),
                    Err(e) if e.status() == Some(404) => return Ok(false),
                    Err(e) => return Err(failed(e)),
                }
            }
            let account = state.account.ok_or(Error::Credential)?;
            let held = core
                .identity()
                .await
                .map_err(failed)?
                .ok_or(Error::Encrypted)?;
            let highest = core
                .marks()
                .await
                .map_err(failed)?
                .map_or(0, |m| m.identity_seq);
            if account.identity_seq < highest.max(held.seq) {
                return Err(Error::Credential);
            }
            if account.identity_pub != held.public || account.identity_seq != held.seq {
                let dir = core
                    .host()
                    .net
                    .directory(&me.username)
                    .await
                    .map_err(network)?;
                if dir.identity_pub.as_ref() != Some(&account.identity_pub)
                    || dir.identity_seq != Some(account.identity_seq)
                    || own_key_alarm(&me.username, Some(&held), highest, &dir).is_some()
                    || !dir.devices.iter().any(|d| {
                        d.id == me.device
                            && d.state == "active"
                            && d.signature_pub == me.signature_pub
                            && certified(&me.username, d, &account.identity_pub)
                    })
                {
                    return Err(Error::Credential);
                }
                if account.identity_seq > highest {
                    core.note_marks(
                        account.identity_seq,
                        dir.account.as_ref().map_or(0, |r| r.at),
                    )
                    .await
                    .map_err(failed)?;
                }
            }
            Ok(true)
        }
        "revoked" => {
            core.forget().await.map_err(failed)?;
            Err(Error::Credential)
        }
        _ => Err(Error::Credential),
    }
}

async fn event(sync: &Engine, event: WsEvent) -> Result<()> {
    match event {
        WsEvent::E2eeDevice {
            username,
            device_id,
            state,
            ..
        } => {
            if device_id == sync.me().device && username == sync.me().username && state == "revoked"
            {
                sync.core().forget().await.map_err(failed)?;
                return Err(Error::Credential);
            }
            sync.directory_changed(&username).await.map_err(failed)?;
        }
        WsEvent::E2eeIdentity { username, .. } => {
            sync.directory_changed(&username).await.map_err(failed)?
        }
        WsEvent::E2eeApproval { device_id, .. } if device_id == sync.me().device => {
            active(sync).await?;
        }
        WsEvent::E2eeHandshake { group, id, .. } => {
            sync.on_handshake(&group, id.try_into().map_err(|_| Error::Decode)?)
                .await
                .map_err(failed)?;
        }
        WsEvent::E2eeWelcome { device_id, .. } => {
            sync.on_welcome(&device_id).await.map_err(failed)?
        }
        WsEvent::E2eeCommitRequest {
            group,
            epoch,
            refs,
            reason,
            device_id,
            ..
        } => {
            sync.on_commit_request(
                &group,
                epoch.try_into().map_err(|_| Error::Decode)?,
                &refs,
                &reason,
                &device_id,
            )
            .await
            .map_err(failed)?;
        }
        WsEvent::E2eeCreateRequest {
            space,
            group,
            audience,
            compliance,
            public,
            device_id,
            ..
        } => {
            sync.on_create_request(&group, &space, &audience, compliance, public, &device_id)
                .await
                .map_err(failed)?;
        }
        WsEvent::E2eeKeypackagesLow {
            device_id, count, ..
        } => {
            sync.on_key_packages_low(&device_id, count.try_into().map_err(|_| Error::Decode)?)
                .await
                .map_err(failed)?;
        }
        WsEvent::Resync => sync.catch_up().await.map_err(failed)?,
        _ => {}
    }
    Ok(())
}

async fn approve(sync: &Engine, qr: &str) -> Result<()> {
    if !active(sync).await? {
        return Err(Error::Encrypted);
    }
    let qr = ApproveQr::parse(qr).ok_or(Error::Content)?;
    let username = &sync.me().username;
    if qr.username != *username {
        return Err(Error::Credential);
    }
    match sync
        .core()
        .approve_by_qr(username, &qr)
        .await
        .map_err(failed)?
    {
        Approved::Approved => Ok(()),
        _ => Err(Error::Encrypted),
    }
}

async fn group(sync: &Engine, dm: i64, action: GroupAction) -> Result<bool> {
    sync.catch_up().await.map_err(failed)?;
    let Some(gid) = sync.group_of(&format!("d:{dm}")) else {
        return Ok(false);
    };
    if !authorized(sync, Some(&gid)).await? {
        return Ok(false);
    }
    let Some(before) = sync.status(&gid) else {
        return Ok(false);
    };
    match action {
        GroupAction::Joined => Ok(before.state == GroupState::Live),
        GroupAction::Rotate => {
            sync.rotate_now(&gid).await.map_err(failed)?;
            Ok(sync
                .status(&gid)
                .is_some_and(|s| s.state == GroupState::Live && s.epoch > before.epoch))
        }
        GroupAction::Resync => sync.resync(&gid).await.map_err(failed),
    }
}

async fn live_dm(sync: &Engine, dm: i64) -> Result<Option<String>> {
    let scope = format!("d:{dm}");
    let group = sync.group_of(&scope);
    if !authorized(sync, group.as_deref()).await? {
        return Err(Error::Encrypted);
    }
    let core = sync.core();
    let host = core.host();
    let Some(gid) = group else {
        if host.net.1.is_some() {
            sync.catch_up().await.map_err(failed)?;
            return Ok(None);
        }
        let req = api::DmGroupReq {
            compliance_seen: Some(false),
        };
        match host.net.0.api().e2ee_dm_group(dm, &req).send().await {
            Ok(created) => {
                if created.value.space.dm_id.flatten() != Some(dm) {
                    return Err(Error::Decode);
                }
                sync.note_dm(dm, &created.value.group.id);
            }
            Err(Error::Api(e)) if e.api.status == 409 => (),
            Err(e) => return Err(e),
        }
        return Ok(None);
    };
    if !sync
        .status(&gid)
        .is_some_and(|s| s.state == GroupState::Live)
    {
        return Ok(None);
    }
    Ok(Some(gid))
}

async fn seal(
    sync: &Engine,
    dm: i64,
    text: &str,
    file: Option<&FileKey>,
) -> Result<Option<api::E2eeSend>> {
    let Some(gid) = live_dm(sync, dm).await? else {
        return Ok(None);
    };
    let scope = format!("d:{dm}");
    let core = sync.core();
    let host = core.host();
    let mut id = [0; 16];
    let mut fk = Zeroizing::new([0; 32]);
    host.random(&mut id);
    host.random(&mut *fk);
    let inner = serde_json::json!({
        "v":1,"k":"msg","id":codec::hex(&id),"ts":host.now_ms(),
        "from":{"u":sync.me().username,"d":sync.me().device},
        "exp":0, "fk":codec::b64u(&*fk), "text":text, "mentions":[], "group_mentions":[],
    });
    #[derive(serde::Serialize)]
    struct Inner<'a> {
        #[serde(flatten)]
        fields: serde_json::Value,
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<&'a FileKey>,
    }
    let body = Zeroizing::new(
        serde_json::to_vec(&Inner {
            fields: inner,
            file,
        })
        .map_err(|_| Error::Encode)?,
    );
    let sealed = core
        .seal_content(&gid, &scope, &body, Row::Message as u8, 0)
        .await
        .map_err(failed)?
        .ok_or(Error::Content)?;
    Ok(Some(api::E2eeSend {
        env: sealed.env,
        frank: sealed.frank,
        expires_in: None,
    }))
}

async fn open(sync: &Engine, dm: i64, author: &str, msg: &MessageE2ee) -> Result<MessageBody> {
    if !authorized(sync, Some(&msg.group)).await? {
        return Err(Error::Encrypted);
    }
    let header = codec::unb64u(&msg.env)
        .and_then(|b| Envelope::decode(&b).ok())
        .ok_or(Error::Decode)?;
    let fields = Fields {
        group: msg.group.clone(),
        epoch: msg.epoch.try_into().map_err(|_| Error::Decode)?,
        leaf: msg.sender_leaf.try_into().map_err(|_| Error::Decode)?,
        timer: msg.timer.try_into().map_err(|_| Error::Decode)?,
        window: header.window,
        row: Row::Message as u8,
        scope: format!("d:{dm}"),
        thread_root: 0,
        target: 0,
    };
    let core = sync.core();
    let dir = core.host().net.directory(author).await.map_err(network)?;
    let public = dir
        .devices
        .iter()
        .find(|d| d.username == author && d.id == msg.device)
        .and_then(|d| codec::unb64u(&d.signature_pub))
        .ok_or(Error::Encrypted)?;
    let signer = Signer {
        public: &public,
        username: author,
        device: &msg.device,
    };
    let attempt = || core.open_content(&fields, &msg.env, &msg.frank, &signer);
    let mut opened = attempt().await.map_err(failed)?;
    if matches!(opened, OpenedContent::MissingEpoch) {
        sync.catch_up().await.map_err(failed)?;
        opened = attempt().await.map_err(failed)?;
    }
    let OpenedContent::Opened(out) = opened else {
        return Err(Error::Encrypted);
    };
    let Opened::Ok(mut inner) = *out else {
        return Err(Error::Encrypted);
    };
    let raw = Zeroizing::new(inner.raw);
    inner.head.fk.zeroize();
    if inner.head.kind != "msg" {
        return Err(Error::Content);
    }
    MessageBody::parse(&raw, msg.media.is_some())
}

pub(super) async fn run(
    client: &Client,
    mode: Start,
    mut requests: mpsc::Receiver<Request>,
    start: oneshot::Sender<Result<Started>>,
) {
    let startup = async {
        let (sync, started) = match mode {
            Start::Session {
                username,
                label,
                proof,
                pending_id,
            } => {
                let pair = setup(
                    client,
                    username,
                    label.as_deref(),
                    proof,
                    pending_id.as_deref(),
                )
                .await?;
                if pending_id.is_some() {
                    return Ok((pair.0, pair.1, None));
                }
                pair
            }
            Start::Application(app) => setup_application(client, app).await?,
        };
        let stream = client.gateway(Subscriptions::device()).await?;
        Ok((sync, started, Some(stream)))
    }
    .await;
    let (sync, started, stream) = match startup {
        Ok(v) => v,
        Err(e) => {
            let _ = start.send(Err(e));
            return;
        }
    };
    // A resumed pending device can only process its phrase restore. No
    // gateway, group activity or message requests before approval.
    let Some(stream) = stream else {
        if start.send(Ok(started)).is_ok()
            && let Some(Request::Backup(job)) = requests.recv().await
        {
            job.run(&sync).await;
        }
        return;
    };
    let application = sync.core().host().net.1.is_some();
    let mut start = if application {
        if start.send(Ok(started)).is_err() {
            return;
        }
        None
    } else {
        Some((start, started))
    };
    let mut socket = Some(stream);
    let mut upkeep = tokio::time::interval(Duration::from_secs(60));
    upkeep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    upkeep.tick().await;
    loop {
        tokio::select! {
            command = requests.recv() => match command {
                None | Some(Request::Close) => break,
                Some(Request::Backup(job)) => job.run(&sync).await,
                Some(Request::Group(dm,action,reply))=>{let _=reply.send(group(&sync,dm,action).await);}
                Some(Request::Check(reply)) => { let _ = reply.send(active(&sync).await); }
                Some(Request::Review(app, reply)) => {
                    let _ = reply.send(super::approval::review(&sync, &app).await);
                }
                Some(Request::SaveReview(review, selection, reply)) => {
                    let _ = reply.send(super::approval::save(&sync, *review, selection).await);
                }
                Some(Request::Approve(qr,reply)) => { let _ = reply.send(approve(&sync,qr.expose()).await); }
                Some(Request::PrepareDm(dm,reply)) => { let _ = reply.send(live_dm(&sync,dm).await.map(|gid| gid.map(|_| ()))); }
                Some(Request::Seal(dm,text,file,reply)) => { let _ = reply.send(seal(&sync,dm,&text,file.as_deref()).await); }
                Some(Request::Open(dm,user,msg,reply)) => { let _ = reply.send(open(&sync,dm,&user,&msg).await); }
            },
            item = async {
                match socket.as_mut() {
                    Some(stream)=>stream.next().await,
                    None=>std::future::pending().await,
                }
            } => match item {
                Some(Ok(GatewayEvent::Connected | GatewayEvent::Resumed {..})) => {
                    if let Some((reply,started)) = start.take() && reply.send(Ok(started)).is_err() {break;}
                    let _ = sync.catch_up().await;
                    let _ = sync.top_up().await;
                }
                Some(Ok(GatewayEvent::Event {event:frame,..})) => {
                    if matches!(event(&sync,*frame).await,Err(Error::Credential)) {break;}
                }
                Some(Ok(GatewayEvent::Disconnected {code: 4008})) => break,
                Some(Ok(GatewayEvent::Disconnected {code:4401})) | None | Some(Err(Error::Credential)) if application => {
                    // Realtime is optional. Continue through the same authenticated
                    // catch-up path if the token has no socket permission.
                    socket=None;
                }
                Some(Ok(GatewayEvent::Disconnected {..})) | Some(Err(Error::Transport)) => (),
                Some(Err(e)) => {
                    if let Some((reply, _)) = start.take() { let _ = reply.send(Err(e)); }
                    break;
                }
                None => break,
            },
            _ = upkeep.tick() => {
                if application {
                    match active(&sync).await {
                        Ok(true)=>{},
                        Err(Error::Credential)=>break,
                        _=>continue,
                    }
                    let _=sync.catch_up().await;
                    let _=sync.top_up().await;
                }
                sync.upkeep().await;
            },
        }
    }
    sync.stop();
}
