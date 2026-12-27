//! The daemon forwards events from its authenticated connection. Queue only
//! identifiers, never message bodies. A permission change or withdrawal wakes
//! the worker immediately, even if an earlier refresh is still paging.
use super::{
    Client, CopyInfo, Exit, Instance, LocalAccount, Origin, Result, Scope, Store, bulk, store,
};
use rchat_client::{
    StorageVault,
    wire::{Updated, WsEvent},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::{
    sync::Notify,
    time::{Duration, Instant, sleep, sleep_until},
};

pub(crate) struct Retention {
    local: LocalAccount,
    vault: Arc<dyn StorageVault>,
}

#[derive(Default)]
struct Batch {
    all: bool,
    dirty: BTreeSet<Scope>,
    invalid: BTreeSet<Scope>,
    servers: BTreeSet<String>,
    revoked: BTreeSet<String>,
    deny_all: bool,
    changes: BTreeMap<Scope, Changes>,
    count: usize,
}

#[derive(Default)]
struct Changes {
    withdrawn: BTreeSet<i64>,
    edits: BTreeSet<i64>,
    files: BTreeSet<i64>,
}

#[derive(Default)]
pub(crate) struct Updates {
    batch: Mutex<Batch>,
    wake: Notify,
    user: String,
}

impl Updates {
    pub(crate) fn reconnected(&self) {
        self.batch.lock().unwrap_or_else(|e| e.into_inner()).all = true;
        self.wake.notify_one();
    }

    pub(crate) fn event(&self, event: &WsEvent) {
        let mut batch = self.batch.lock().unwrap_or_else(|e| e.into_inner());
        if batch.deny_all {
            return;
        }
        let urgent = batch.push(event, &self.user);
        if batch.count + batch.invalid.len() + batch.servers.len() + batch.revoked.len() > 4096 {
            *batch = Batch {
                deny_all: true,
                ..Default::default()
            };
        }
        if batch.dirty.len() > store::MAX_COPIES {
            batch.dirty.clear();
            batch.all = true;
        }
        if urgent || batch.deny_all {
            self.wake.notify_one();
        }
    }
}

impl Batch {
    fn push(&mut self, event: &WsEvent, user: &str) -> bool {
        use WsEvent::*;
        let at = event.at().and_then(|at| match (at.channel_id, at.dm_id) {
            (Some(id), None) => Some(Scope::Channel(id)),
            (None, Some(id)) => Some(Scope::Dm(id)),
            _ => None,
        });
        let mut urgent = true;
        match event {
            ChannelDeleted { channel_id, .. } | ChannelPermsChanged { channel_id, .. } => {
                self.invalid.insert(Scope::Channel(*channel_id));
            }
            ChannelRenamed { channel, .. } | ChannelUpdated { channel, .. } => {
                self.invalid.insert(Scope::Channel(channel.id));
            }
            DmClosed { dm_id, .. } => {
                self.invalid.insert(Scope::Dm(*dm_id));
            }
            ServerDeleted { name: server }
            | ServerRenamed {
                old_name: server, ..
            }
            | ChannelsPermsChanged { server, .. }
            | MembersPurged { server, .. }
            | RolesChanged { server }
            | RoleUpdated { server, .. } => {
                self.servers.insert(server.clone());
            }
            MemberLeft { server, username }
            | ServerBanned { server, username }
            | MemberKicked {
                server, username, ..
            }
            | AdminChanged {
                server, username, ..
            }
            | MemberRolesChanged {
                server, username, ..
            } if username == user => {
                self.servers.insert(server.clone());
            }
            UserBlocked { .. } | PolicyChanged { .. } | SettingsChanged { .. } => {
                self.deny_all = true
            }
            E2eeDevice {
                username,
                device_id,
                state,
                ..
            } if username == user && state == "revoked" => {
                self.revoked.insert(device_id.clone());
            }
            E2eeAnnotation { message_id, .. } | E2eeAnnotationRemoved { message_id, .. } => {
                if let Some(scope) = at {
                    self.count += 1;
                    self.changes
                        .entry(scope)
                        .or_default()
                        .edits
                        .insert(*message_id);
                } else {
                    self.deny_all = true;
                }
            }
            MessageDeleted { .. } | MessagesDeleted { .. } | MediaRemoved { .. } => {
                let Some(scope) = at else {
                    self.deny_all = true;
                    return true;
                };
                let change = self.changes.entry(scope).or_default();
                self.count += 1;
                match event {
                    MessageDeleted { id, .. } => {
                        change.withdrawn.insert(*id);
                    }
                    MessagesDeleted { ids, .. } if ids.len() <= 4096 => {
                        self.count += ids.len();
                        change.withdrawn.extend(ids);
                    }
                    MediaRemoved { message_id, .. } => {
                        change.files.insert(*message_id);
                    }
                    _ => self.deny_all = true,
                }
            }
            MessageUpdated {
                channel_id, update, ..
            } => {
                let scope = match update {
                    Updated::Full { message } => super::bulk::destination(message),
                    Updated::Stub(_) => channel_id.map(Scope::Channel),
                };
                if let Some(scope) = scope {
                    self.count += 1;
                    self.changes
                        .entry(scope)
                        .or_default()
                        .edits
                        .insert(update.id());
                    self.dirty.insert(scope);
                } else {
                    self.deny_all = true;
                }
            }
            Message { .. }
            | ReactionAdded { .. }
            | ReactionRemoved { .. }
            | PollUpdated { .. }
            | MessagePinned { .. }
            | MessageUnpinned { .. }
            | EmbedsResolved { .. }
            | EmbedsRemoved { .. } => urgent = false,
            _ => return false,
        }
        if let Some(scope) = at {
            self.dirty.insert(scope);
        }
        urgent
    }

    fn empty(&self) -> bool {
        !self.all
            && self.dirty.is_empty()
            && self.invalid.is_empty()
            && self.revoked.is_empty()
            && self.servers.is_empty()
            && !self.deny_all
            && self.changes.is_empty()
    }

    // Deletions and media removals become unreadable before any network I/O.
    // Keep unrelated history available if the following refresh is interrupted.
    fn apply(&self, copy: &mut CopyInfo, todo: &mut BTreeSet<Scope>) {
        let scope = copy.target().scope;
        if copy.peer.is_some() {
            return;
        }
        if self.deny_all
            || copy
                .device_id
                .as_ref()
                .is_some_and(|id| self.revoked.contains(id))
            || self.invalid.contains(&scope)
            || copy
                .target()
                .server()
                .is_some_and(|name| self.servers.contains(name))
        {
            copy.denied = true;
            todo.insert(scope);
        }
        if self.all || self.dirty.contains(&scope) {
            todo.insert(scope);
        }
        if let Some(change) = self.changes.get(&scope) {
            if copy.withdrawn.len()
                + copy.edits.len()
                + copy.removed_files.len()
                + change.withdrawn.len()
                + change.edits.len()
                + change.files.len()
                > 4096
            {
                copy.denied = true;
            } else {
                copy.withdrawn.extend(&change.withdrawn);
                copy.edits.extend(&change.edits);
                copy.removed_files.extend(&change.files);
            }
        }
    }
}

impl Retention {
    pub(crate) fn new(local: LocalAccount, vault: Arc<dyn StorageVault>) -> Self {
        Self { local, vault }
    }

    pub(crate) fn worker<'a>(
        &'a self,
        client: &'a Client,
    ) -> (Arc<Updates>, impl Future<Output = ()> + Send + 'a) {
        let updates = Arc::new(Updates {
            user: self.local.username.clone().unwrap_or_default(),
            ..Default::default()
        });
        (updates.clone(), self.run(client, updates))
    }

    fn existing(&self) -> Result<Option<Store<'_>>> {
        let (dir, _) = store::folder(&self.local)?;
        if !dir.try_exists().map_err(|_| Exit::Error)? {
            return Ok(None);
        }
        Store::open(&self.local, self.vault.as_ref()).map(Some)
    }

    fn apply(&self, batch: &Batch, todo: &mut BTreeSet<Scope>) -> Result<()> {
        let Some(mut store) = self.existing()? else {
            todo.clear();
            return Ok(());
        };
        let changes = store.copies.iter().any(|copy| {
            let scope = copy.target().scope;
            copy.peer.is_none()
                && (batch.deny_all
                    || copy
                        .device_id
                        .as_ref()
                        .is_some_and(|id| batch.revoked.contains(id))
                    || batch.invalid.contains(&scope)
                    || batch.changes.contains_key(&scope)
                    || copy
                        .target()
                        .server()
                        .is_some_and(|name| batch.servers.contains(name)))
        });
        if changes {
            store.update(|copy| batch.apply(copy, todo))?;
        } else {
            for copy in &mut store.copies {
                batch.apply(copy, todo);
            }
        }
        Ok(())
    }

    async fn refresh(
        &self,
        client: &Client,
        todo: &mut BTreeSet<Scope>,
        last: &mut Option<Scope>,
    ) -> Result<()> {
        let doc = client
            .api()
            .instance()
            .send()
            .await
            .map_err(|_| Exit::Unreachable)?
            .value;
        let origin = Origin::parse(client.origin()).ok_or(Exit::Refused)?;
        Instance::discover(
            &origin,
            self.local.instance_id.as_deref(),
            &serde_json::to_vec(&doc).map_err(|_| Exit::Error)?,
        )
        .map_err(|_| Exit::Refused)?;
        if doc.features.bulk != Some(true) {
            if let Some(mut store) = self.existing()? {
                store.disable_hosted()?;
            }
            todo.clear();
            return Err(Exit::Disabled);
        }
        let mut downloader =
            bulk::Downloader::new(client, doc.limits.bulk, bulk::blocked(client).await?, false)?;
        while let Some(scope) = next_scope(todo, *last) {
            *last = Some(scope);
            let Some(mut store) = self.existing()? else {
                todo.clear();
                break;
            };
            if store
                .copies
                .iter()
                .any(|c| c.target().scope == scope && c.peer.is_none())
            {
                store.background();
                match downloader.copy(&mut store, scope, None, None).await {
                    Ok(_) | Err(Exit::Missing | Exit::Refused | Exit::Disabled) => {}
                    Err(e) => return Err(e),
                }
            }
            todo.remove(&scope);
        }
        Ok(())
    }

    async fn run(&self, client: &Client, updates: Arc<Updates>) {
        let mut todo = BTreeSet::new();
        let mut last = None;
        let mut retry = Instant::now();
        let mut reconcile = Instant::now() + Duration::from_secs(1800);
        loop {
            let mut batch =
                std::mem::take(&mut *updates.batch.lock().unwrap_or_else(|e| e.into_inner()));
            if Instant::now() >= reconcile {
                batch.all = true;
                reconcile = Instant::now() + Duration::from_secs(1800);
            }
            if !batch.empty() {
                // A foreground operation can own the lock. Keep the identifiers
                // queued until the sealed index can record the withdrawal.
                while self.apply(&batch, &mut todo).is_err() {
                    sleep(Duration::from_secs(2)).await;
                }
            }
            if !todo.is_empty() && Instant::now() >= retry {
                tokio::select! {
                    biased;
                    _ = updates.wake.notified() => continue,
                    result = self.refresh(client, &mut todo, &mut last) => {
                        if let Err(exit) = result {
                            // Leave failed scopes queued. An urgent event can
                            // still withdraw rows during a network cooldown.
                            retry = Instant::now() + Duration::from_secs(
                                if exit == Exit::Limit { 1800 } else { 30 }
                            );
                        }
                    }
                }
            }
            tokio::select! {
                _ = updates.wake.notified() => {}
                _ = sleep_until(reconcile.min(Instant::now() + Duration::from_secs(30))) => {}
            }
        }
    }
}

// A broken page in one channel must not prevent checking later channels for
// new access restrictions. Wrap around once the later channels are handled.
fn next_scope(todo: &BTreeSet<Scope>, last: Option<Scope>) -> Option<Scope> {
    use std::ops::Bound::{Excluded, Unbounded};
    last.and_then(|scope| todo.range((Excluded(scope), Unbounded)).next())
        .or_else(|| todo.first())
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retries_do_not_starve_the_rest_of_the_account() {
        let a = Scope::Channel(9);
        let b = Scope::Dm(1);
        let todo = BTreeSet::from([a, b]);
        assert_eq!(next_scope(&todo, None), Some(a));
        assert_eq!(next_scope(&todo, Some(a)), Some(b));
        assert_eq!(next_scope(&todo, Some(b)), Some(a));
    }
    #[test]
    fn updates_retain_only_ids_and_scope_changes() {
        let updates = Updates::default();
        let event: WsEvent = serde_json::from_value(serde_json::json!({
            "type":"messages_deleted","channel_id":9,"thread_root_id":null,"ids":[1,2,3]
        }))
        .unwrap();
        updates.event(&event);
        let batch = updates.batch.lock().unwrap();
        assert!(batch.dirty.contains(&Scope::Channel(9)));
        assert_eq!(
            batch.changes[&Scope::Channel(9)].withdrawn,
            BTreeSet::from([1, 2, 3])
        );
        assert!(!batch.deny_all);
    }

    #[test]
    fn encrypted_updates_hide_old_rows_and_invalidate_only_our_revoked_device() {
        let mut batch = Batch::default();
        let revoke = |username: &str| WsEvent::E2eeDevice {
            username: username.into(),
            device_id: "laptop".into(),
            state: "revoked".into(),
            peers: vec![],
        };
        assert!(!batch.push(&revoke("other"), "ann"));
        assert!(batch.empty());
        assert!(batch.push(&revoke("ann"), "ann"));
        assert!(batch.revoked.contains("laptop"));
        let removed: WsEvent = serde_json::from_value(serde_json::json!({
            "type":"e2ee_annotation_removed","dm_id":9,"thread_root_id":null,"message_id":4,"id":5
        }))
        .unwrap();
        assert!(batch.push(&removed, "ann"));
        assert!(batch.dirty.contains(&Scope::Dm(9)));
        assert!(batch.changes[&Scope::Dm(9)].edits.contains(&4));
        assert!(!batch.deny_all);
    }

    #[test]
    fn permission_changes_only_invalidate_the_affected_account_and_scope() {
        let mut batch = Batch::default();
        let leave = |username: &str| WsEvent::MemberLeft {
            username: username.into(),
            server: "garden".into(),
        };
        assert!(!batch.push(&leave("other"), "ann"));
        assert!(batch.empty());
        assert!(batch.push(&leave("ann"), "ann"));
        assert!(batch.servers.contains("garden"));
        assert!(batch.push(
            &WsEvent::DmClosed {
                username: "ann".into(),
                dm_id: 9
            },
            "ann"
        ));
        assert!(batch.invalid.contains(&Scope::Dm(9)));
        assert!(!batch.invalid.contains(&Scope::Channel(9)));
        assert!(!batch.deny_all);
    }
}
