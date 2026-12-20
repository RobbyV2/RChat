use super::{
    Approval, Request, Started,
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

type Engine = Sync<Native, Driver>;

fn failed(e: Fail) -> Error {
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
    label: &str,
    proof: Option<api::ReAuthBody>,
) -> Result<(Engine, Started)> {
    let site = discovery(client).await?;
    let files = Files::open(
        client.data_dir().ok_or(Error::Storage)?,
        client.origin(),
        &username,
    )
    .map_err(|_| Error::Storage)?;
    let core = Rc::new(
        Core::start(
            Native {
                files,
                net: Network(client.clone()),
            },
            true,
        )
        .await
        .map_err(failed)?,
    );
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
    let device = core.device().map_err(failed)?.ok_or(Error::Encrypted)?;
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
    let approval = if active(&sync).await? {
        None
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

async fn active(sync: &Engine) -> Result<bool> {
    let me = sync.me();
    let core = sync.core();
    let state = core.host().net.me().await.map_err(network)?;
    let device = state
        .device
        .filter(|d| d.id == me.device)
        .ok_or(Error::Credential)?;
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
            sync.directory_changed(&username);
        }
        WsEvent::E2eeIdentity { username, .. } => sync.directory_changed(&username),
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

async fn seal(sync: &Engine, dm: i64, text: &str) -> Result<Option<api::E2eeSend>> {
    if !active(sync).await? {
        return Err(Error::Encrypted);
    }
    let scope = format!("d:{dm}");
    let core = sync.core();
    let host = core.host();
    let Some(gid) = sync.group_of(&scope) else {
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
    let mut id = [0; 16];
    let mut fk = [0; 32];
    host.random(&mut id);
    host.random(&mut fk);
    let inner = serde_json::json!({
        "v":1,"k":"msg","id":codec::hex(&id),"ts":host.now_ms(),
        "from":{"u":sync.me().username,"d":sync.me().device},
        "exp":0, "fk":codec::b64u(&fk), "text":text, "mentions":[], "group_mentions":[],
    });
    let body = serde_json::to_vec(&inner).map_err(|_| Error::Encode)?;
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

async fn open(sync: &Engine, dm: i64, author: &str, msg: &MessageE2ee) -> Result<String> {
    if !active(sync).await? {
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
    let Opened::Ok(inner) = *out else {
        return Err(Error::Encrypted);
    };
    if inner.head.kind != "msg" {
        return Err(Error::Content);
    }
    #[derive(serde::Deserialize)]
    struct Text {
        text: String,
    }
    Ok(serde_json::from_slice::<Text>(&inner.raw)
        .map_err(|_| Error::Decode)?
        .text)
}

pub(super) async fn run(
    client: &Client,
    username: String,
    label: String,
    proof: Option<api::ReAuthBody>,
    mut requests: mpsc::Receiver<Request>,
    start: oneshot::Sender<Result<Started>>,
) {
    let startup = async {
        let (sync, started) = setup(client, username, &label, proof).await?;
        let stream = client.gateway(Subscriptions::device()).await?;
        Ok((sync, started, stream))
    }
    .await;
    let (sync, started, mut stream) = match startup {
        Ok(v) => v,
        Err(e) => {
            let _ = start.send(Err(e));
            return;
        }
    };
    let mut start = Some((start, started));
    let mut upkeep = tokio::time::interval(Duration::from_secs(60));
    upkeep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    upkeep.tick().await;
    loop {
        tokio::select! {
            command = requests.recv() => match command {
                None | Some(Request::Close) => break,
                Some(Request::Check(reply)) => { let _ = reply.send(active(&sync).await); }
                Some(Request::Approve(qr,reply)) => { let _ = reply.send(approve(&sync,qr.expose()).await); }
                Some(Request::Seal(dm,text,reply)) => { let _ = reply.send(seal(&sync,dm,&text).await); }
                Some(Request::Open(dm,user,msg,reply)) => { let _ = reply.send(open(&sync,dm,&user,&msg).await); }
            },
            item = stream.next() => match item {
                Some(Ok(GatewayEvent::Connected | GatewayEvent::Resumed {..})) => {
                    if let Some((reply,started)) = start.take() && reply.send(Ok(started)).is_err() {break;}
                    let _ = sync.catch_up().await;
                    let _ = sync.top_up().await;
                }
                Some(Ok(GatewayEvent::Event {event:frame,..})) => {
                    if matches!(event(&sync,*frame).await,Err(Error::Credential)) {break;}
                }
                Some(Ok(GatewayEvent::Disconnected {code: 4008})) => break,
                Some(Ok(GatewayEvent::Disconnected {..})) | Some(Err(Error::Transport)) => (),
                Some(Err(e)) => {
                    if let Some((reply, _)) = start.take() { let _ = reply.send(Err(e)); }
                    break;
                }
                None => break,
            },
            _ = upkeep.tick() => sync.upkeep().await,
        }
    }
    sync.stop();
}
