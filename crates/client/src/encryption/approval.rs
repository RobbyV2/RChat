//! Grant an application access from an approved account device. Only public
//! keys, an application certificate and a signed selection cross this boundary.
use super::{
    Device, Request,
    host::Native,
    worker::{Engine, active, failed},
};
use crate::{Error, Result, api};
use rchat_e2ee::device::{
    api::{Device as Entry, Directory},
    application::{self, Application, ApplicationKeys, Chat, SignedChats},
    core::{Core, certified},
    sync::GroupState,
};
use serde::{Serialize, de::DeserializeOwned};
use std::collections::BTreeSet;

/// A live encrypted DM known to the account's encryption device.
#[derive(PartialEq, Eq)]
pub struct ChatChoice {
    pub dm: i64,
    pub peer: String,
    pub current: bool,
    group: Chat,
}

/// Snapshot of the exact grant and selection shown to the person. The client
/// checks it again when saving, including the application keys and sequence.
#[derive(PartialEq, Eq)]
pub struct ApplicationReview {
    username: String,
    device: String,
    grant: i64,
    app: Application,
    keys: ApplicationKeys,
    send: bool,
    expires: Option<i64>,
    current: Option<SignedChats>,
    choices: Vec<ChatChoice>,
    devices: usize,
    limit: usize,
}

impl ApplicationReview {
    pub fn name(&self) -> &str {
        &self.app.name
    }
    pub fn id(&self) -> &str {
        &self.app.id
    }
    pub fn can_send(&self) -> bool {
        self.send
    }
    pub fn review_until(&self) -> Option<i64> {
        self.expires
    }
    pub fn chats(&self) -> &[ChatChoice] {
        &self.choices
    }
    pub fn device_count(&self) -> (usize, usize) {
        (self.devices, self.limit)
    }
    pub fn current_count(&self) -> usize {
        self.current.as_ref().map_or(0, |s| s.list.groups.len())
    }

    fn selection(&self, selected: &[usize]) -> Result<Vec<Chat>> {
        if self.current.is_none() && (self.devices >= self.limit || selected.is_empty()) {
            return Err(Error::Content);
        }
        let mut seen = BTreeSet::new();
        selected
            .iter()
            .map(|&i| {
                let choice = self.choices.get(i).ok_or(Error::Content)?;
                if !seen.insert(&choice.group.group_id) {
                    return Err(Error::Content);
                }
                Ok(choice.group.clone())
            })
            .collect()
    }
}

impl Device {
    /// Find a connected application by client id or unambiguous exact name.
    pub async fn review_application(&self, app: &str) -> Result<ApplicationReview> {
        if !self.client.managed() {
            return Err(Error::Credential);
        }
        self.request(|reply| Request::Review(app.to_owned(), reply))
            .await
    }

    /// Replace the entire selection with zero-based indices into the review.
    /// An empty selection retires a previously approved application device.
    pub async fn save_application(
        &self,
        review: ApplicationReview,
        selected: &[usize],
    ) -> Result<()> {
        if !self.client.managed() || review.device != self.id() {
            return Err(Error::Credential);
        }
        self.request(|reply| Request::SaveReview(Box::new(review), selected.to_vec(), reply))
            .await
    }
}

// Convert the generated API's nullable fields and signed integers to the
// encryption core's checked types, or fail closed on incompatible values.
fn convert<T: DeserializeOwned>(value: impl Serialize) -> Result<T> {
    serde_json::from_value(serde_json::to_value(value).map_err(|_| Error::Encode)?)
        .map_err(|_| Error::Decode)
}

fn connected(
    items: Vec<api::ConnectedApplication>,
    app: &str,
) -> Result<api::ConnectedApplication> {
    let mut matches = items
        .into_iter()
        .filter(|g| g.application.id == app || g.application.name == app);
    let grant = matches.next().ok_or(Error::Content)?;
    if matches.next().is_some() || grant.application.paused || grant.id <= 0 {
        return Err(Error::Content);
    }
    Ok(grant)
}

async fn directory(sync: &Engine) -> Result<Directory> {
    let me = sync.me();
    let core = sync.core();
    let client = &core.host().net.0;
    if !client.managed() || !active(sync).await? {
        return Err(Error::Credential);
    }
    let held = core
        .identity()
        .await
        .map_err(failed)?
        .ok_or(Error::Credential)?;
    let mut query = api::E2eeUserDevicesParams::default();
    let mut seen = BTreeSet::new();
    let mut reply = client
        .api()
        .e2ee_user_devices(&me.username, &query)
        .send()
        .await?;
    let mut dir: Directory = convert(reply.value)?;
    while let Some(cursor) = reply.next_cursor {
        if !seen.insert(cursor.clone()) {
            return Err(Error::Decode);
        }
        query.cursor = Some(cursor);
        reply = client
            .api()
            .e2ee_user_devices(&me.username, &query)
            .send()
            .await?;
        let page: Directory = convert(reply.value)?;
        if page.identity_pub != dir.identity_pub || page.identity_seq != dir.identity_seq {
            return Err(Error::Credential);
        }
        dir.devices.extend(page.devices);
    }
    if dir.identity_pub.as_ref() != Some(&held.public)
        || dir.identity_seq != Some(held.seq)
        || !dir.devices.iter().any(|d| {
            d.id == me.device
                && d.username == me.username
                && d.kind == "device"
                && d.state == "active"
                && d.signature_pub == me.signature_pub
                && d.chat_list.is_none()
                && certified(&me.username, d, &held.public)
        })
    {
        return Err(Error::Credential);
    }
    Ok(dir)
}

fn validate_review(
    username: &str,
    dir: &Directory,
    grant: api::ConnectedApplication,
    request: api::ApplicationDevice,
    now: i64,
) -> Result<ApplicationReview> {
    let app: Application = convert(request.application)?;
    let keys: ApplicationKeys = convert(request.keys)?;
    keys.validate().map_err(|_| Error::Decode)?;
    let expires = request.review_until.flatten();
    let current: Option<SignedChats> = convert(request.chat_list.flatten())?;
    let device = grant.e2ee_device_id.flatten();
    if app.id != grant.application.id || app.name != grant.application.name {
        return Err(Error::Content);
    }
    match (&current, expires, device) {
        (None, Some(until), None)
            if until > now && grant.encrypted_review_until.flatten() == Some(until) => {}
        (Some(chats), None, Some(id)) if id == keys.device_id => {
            let entry = dir
                .devices
                .iter()
                .find(|d| {
                    d.id == id
                        && d.state == "active"
                        && d.username == username
                        && d.kind == "device"
                        && ApplicationKeys::of(d) == keys
                        && d.chat_list.as_ref() == Some(chats)
                })
                .ok_or(Error::Credential)?;
            verify_entry(
                entry,
                username,
                &keys,
                &app,
                chats,
                dir.identity_pub.as_deref().ok_or(Error::Credential)?,
            )?;
        }
        _ => return Err(Error::Content),
    }
    Ok(ApplicationReview {
        username: username.to_owned(),
        device: String::new(),
        grant: grant.id,
        app,
        keys,
        send: request.send,
        expires,
        current,
        choices: vec![],
        devices: dir
            .devices
            .iter()
            .filter(|d| d.kind == "device" && d.state != "revoked")
            .count(),
        limit: 0,
    })
}

fn verify_entry(
    entry: &Entry,
    username: &str,
    keys: &ApplicationKeys,
    app: &Application,
    chats: &SignedChats,
    public: &str,
) -> Result<()> {
    let cert = entry.cert.as_ref().ok_or(Error::Credential)?;
    let verified =
        application::verify(username, keys, cert, chats, public).ok_or(Error::Credential)?;
    if verified.application().id != app.id {
        return Err(Error::Credential);
    }
    Ok(())
}

pub(super) async fn review(sync: &Engine, app: &str) -> Result<ApplicationReview> {
    let dir = directory(sync).await?;
    let core = sync.core();
    let client = &core.host().net.0;
    let grant = connected(
        client.api().connected_applications().send().await?.value,
        app,
    )?;
    let request = client
        .api()
        .e2ee_application_device(grant.id)
        .send()
        .await?
        .value;
    let username = &sync.me().username;
    let mut review = validate_review(
        username,
        &dir,
        grant,
        request,
        client.server_time_ms() / 1000,
    )?;
    review.device = sync.me().device.clone();
    let limits = client
        .api()
        .instance()
        .send()
        .await?
        .value
        .limits
        .e2ee
        .ok_or(Error::Decode)?;
    review.limit = usize::try_from(limits.devices_per_account).map_err(|_| Error::Decode)?;

    // The delivery service currently accepts only live DM groups. Never infer
    // channel membership from a DM or offer a group whose audience is unknown.
    for kept in core.groups().await.map_err(failed)? {
        if !sync
            .status(&kept.gid)
            .is_some_and(|s| s.state == GroupState::Live)
        {
            continue;
        }
        let g = match client.api().e2ee_group(&kept.gid).send().await {
            Ok(reply) => reply.value,
            Err(Error::Api(e)) if e.api.status == 404 => continue,
            Err(e) => return Err(e),
        };
        if g.id != kept.gid || g.state != "live" || g.audience != "dm" {
            continue;
        }
        let Some(dm) = g.dm_id.flatten().filter(|&dm| dm > 0) else {
            continue;
        };
        if sync.group_of(&format!("d:{dm}")).as_ref() != Some(&g.id) {
            continue;
        }
        let peer = match g.dm_users.as_slice() {
            [user] if user == username => user,
            [a, b] if a == username => b,
            [a, b] if b == username => a,
            _ => return Err(Error::Decode),
        };
        let group = Chat {
            group_id: g.id,
            channels: vec![],
        };
        review.choices.push(ChatChoice {
            dm,
            peer: peer.clone(),
            current: review
                .current
                .as_ref()
                .is_some_and(|s| s.list.groups.contains(&group)),
            group,
        });
    }
    review.choices.sort_by_key(|c| c.dm);
    Ok(review)
}

pub(super) async fn save(
    sync: &Engine,
    snapshot: ApplicationReview,
    selected: Vec<usize>,
) -> Result<()> {
    let current = review(sync, snapshot.id()).await?;
    submit(sync.core(), &snapshot, &current, &selected).await
}

async fn submit(
    core: &Core<Native>,
    snapshot: &ApplicationReview,
    current: &ApplicationReview,
    selected: &[usize],
) -> Result<()> {
    let groups = snapshot.selection(selected)?;
    if snapshot != current {
        return Err(Error::Content);
    }
    let seq = snapshot
        .current
        .as_ref()
        .map_or(Some(1), |s| s.list.seq.checked_add(1))
        .ok_or(Error::Content)?;
    let signed = core
        .certify_application(&snapshot.keys, &snapshot.app, seq, groups)
        .await
        .map_err(failed)?;
    let chats = signed.chat_list.ok_or(Error::Encrypted)?;
    let api = core.host().net.0.api();
    let response = if snapshot.current.is_none() {
        api.e2ee_register_application_device(&api::EncryptionRegistration {
            grant: snapshot.grant,
            keys: convert(&snapshot.keys)?,
            cert: convert(&signed.cert)?,
            chat_list: convert(&chats)?,
        })
        .send()
        .await?
    } else {
        api.e2ee_update_application_device(snapshot.grant, &convert(&chats)?)
            .send()
            .await?
    };
    let entry: Entry = convert(response.value.device)?;
    let applied = if chats.list.groups.is_empty() {
        entry.state == "revoked"
    } else {
        entry.state == "active" && entry.chat_list.as_ref() == Some(&chats)
    };
    if !applied
        || entry.username != snapshot.username
        || ApplicationKeys::of(&entry) != snapshot.keys
    {
        return Err(Error::Decode);
    }
    Ok(())
}

#[cfg(test)]
#[path = "approval_tests.rs"]
mod tests;
