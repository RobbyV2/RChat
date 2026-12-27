//! The hosted downloader uses the same history and eligibility rules as the
//! web download store. Never fall back to ordinary history on a bulk refusal.
use super::{
    Action, Client, CopyInfo, Destination, Download, Exit, Progress, Result, Scope, Store, Target,
    api, find,
    media::{self, MIB},
    requests, store,
};
use rchat_client::{Call, Error, encryption::Device};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use tokio::time::{Duration, Instant, sleep_until};
use zeroize::{Zeroize, Zeroizing};

#[cfg(test)]
#[path = "encrypted_tests.rs"]
mod encrypted_tests;

// Keep the verified text outside Message. In particular, the plaintext web
// backup reads Message directly from sealed pages and must see no DM body.
#[derive(Serialize, Deserialize)]
struct OpenedText {
    device_id: String,
    text: String,
}

impl Drop for OpenedText {
    fn drop(&mut self) {
        self.text.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct Saved {
    #[serde(flatten)]
    pub(super) message: api::Message,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) offline_file: Option<media::Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    forum: Option<api::BulkForumEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opened_dm: Option<OpenedText>,
    // Set only on the final local view, which cannot be appended again.
    #[serde(skip_deserializing, skip_serializing_if = "std::ops::Not::not")]
    encrypted: bool,
}

impl Saved {
    pub(super) fn text(message: api::Message) -> Self {
        Self {
            message,
            forum: None,
            offline_file: None,
            opened_dm: None,
            encrypted: false,
        }
    }

    fn opened(mut self, device_id: &str, text: String) -> Result<Self> {
        let scope = destination(&self.message).ok_or(Exit::Refused)?;
        if !encrypted_dm(scope, &self.message) {
            return Err(Exit::Refused);
        }
        // Discard the unverified placeholder, ciphertext, commitment and file
        // reference. No encrypted attachment is handed to the media fetcher.
        self.message.content.clear();
        self.message.e2ee = None;
        self.opened_dm = Some(OpenedText {
            device_id: device_id.to_owned(),
            text,
        });
        Ok(self)
    }

    pub(super) fn for_display(&mut self) {
        if let Some(mut opened) = self.opened_dm.take() {
            self.message.content = std::mem::take(&mut opened.text);
            self.encrypted = true;
        }
    }
}

impl store::Row for Saved {
    fn allowed(&self, scope: Scope) -> bool {
        let m = &self.message;
        !self.encrypted
            && destination(m) == Some(scope)
            && permanent(m)
            && m.reply_to.is_none()
            && m.media.as_ref().is_none_or(permanent_file)
            && self.opened_dm.as_ref().is_none_or(|opened| {
                matches!(scope, Scope::Dm(_))
                    && dm_text(m)
                    && m.content.is_empty()
                    && !opened.text.is_empty()
                    && self.offline_file.is_none()
                    && self.forum.is_none()
            })
    }

    fn device_id(&self) -> Option<&str> {
        self.opened_dm.as_ref().map(|dm| dm.device_id.as_str())
    }

    fn id(&self) -> i64 {
        self.message.id
    }
    fn root(&self) -> Option<i64> {
        self.message.thread_root_id
    }
    fn created(&self) -> i64 {
        self.message.created_at
    }
}

pub(super) fn destination(m: &api::Message) -> Option<Scope> {
    match (m.channel_id, m.dm_id) {
        (Some(id), None) if id > 0 => Some(Scope::Channel(id)),
        (None, Some(id)) if id > 0 => Some(Scope::Dm(id)),
        _ => None,
    }
}

// Check the entire unfiltered page, including rows the downloader must skip.
// A short page can still have a continuation, even if every row was omitted.
pub(super) fn validate(scope: Scope, before: Option<i64>, page: &api::BulkPage) -> Result<()> {
    if page.scope != scope.wire()
        || page.messages.len() > 5000
        || (page.next.is_some() && page.next != page.messages.first().map(|m| m.id))
    {
        return Err(Exit::Conflict);
    }
    let mut last = 0;
    for m in &page.messages {
        if destination(m) != Some(scope)
            || m.id <= last
            || before.is_some_and(|upper| m.id >= upper)
            || m.thread_root_id
                .is_some_and(|root| root <= 0 || root >= m.id)
        {
            return Err(Exit::Conflict);
        }
        last = m.id;
    }
    Ok(())
}

fn forum_entries(
    scope: Scope,
    rows: &[api::Message],
    forum: Option<api::BulkForum>,
) -> Result<BTreeMap<i64, api::BulkForumEntry>> {
    let mut entries = BTreeMap::new();
    let Some(forum) = forum else {
        return Ok(entries);
    };
    let Scope::Channel(channel) = scope else {
        return Err(Exit::Conflict);
    };
    for entry in forum.entries {
        let idx = rows
            .binary_search_by_key(&entry.id, |m| m.id)
            .map_err(|_| Exit::Conflict)?;
        let post = entry.post.as_ref().and_then(Option::as_ref);
        if post.is_some_and(|p| {
            p.id != entry.id || p.channel_id != channel || rows[idx].thread_root_id.is_some()
        }) || (post.is_none()
            && (matches!(entry.faq_question, Some(Some(_)))
                || matches!(entry.follow, Some(Some(_)))))
        {
            return Err(Exit::Conflict);
        }
        if entries.insert(entry.id, entry).is_some() {
            return Err(Exit::Conflict);
        }
    }
    Ok(entries)
}

pub(super) fn permanent(m: &api::Message) -> bool {
    m.e2ee.is_none() && lasting(m)
}

fn lasting(m: &api::Message) -> bool {
    !m.unreadable
        && m.expires_at.is_none()
        && m.annotations.is_empty()
        && !m.annotations_more
        && m.forward.is_none()
        && m.follow.is_none()
        && m.components.is_empty()
        && !m.author.username.starts_with("@auto:")
}

// Native decrypt_dm opens top-level user messages only. An encrypted edit
// cannot be projected by that API, so never save an older version in its place.
fn dm_text(m: &api::Message) -> bool {
    m.kind == "user"
        && m.thread_root_id.is_none()
        && m.edited_at.is_none()
        && m.media.is_none()
        && m.call.is_none()
        && m.poll.is_none()
        && m.webhook.is_none()
        && m.embeds.is_empty()
        && m.rich_embeds.is_empty()
        && m.reactions.is_empty()
        && m.group_mentions.is_empty()
}

fn encrypted_dm(scope: Scope, m: &api::Message) -> bool {
    matches!(scope, Scope::Dm(_))
        && destination(m) == Some(scope)
        && lasting(m)
        && dm_text(m)
        && m.e2ee.as_ref().is_some_and(|e| {
            e.timer == 0 && e.expires_at.is_none() && e.media.as_ref().is_none_or(permanent_file)
        })
}

fn permanent_file(media: &api::MediaRef) -> bool {
    media.expires_at.is_none() && !media.removed && !media.removed_by_author
}

pub(super) fn eligible(
    scope: Scope,
    page: api::BulkPage,
    blocked: &HashSet<String>,
) -> Result<Vec<Saved>> {
    // Backup imports only use this plain path. They cannot provide an opened
    // message or cause a device to be resumed.
    candidates(scope, page, blocked, false)
}

fn candidates(
    scope: Scope,
    page: api::BulkPage,
    blocked: &HashSet<String>,
    allow_encrypted: bool,
) -> Result<Vec<Saved>> {
    let mut forum = forum_entries(scope, &page.messages, page.forum.flatten())?;
    let mut saved = Vec::new();
    for mut message in page.messages.into_iter().rev() {
        if blocked.contains(&message.author.username)
            || !(permanent(&message) || (allow_encrypted && encrypted_dm(scope, &message)))
        {
            continue;
        }
        // A later edit or deletion of the quoted message may be outside
        // this copy. Removed or expiring files include sensitive metadata.
        message.reply_to = None;
        message.media = message.media.filter(permanent_file);
        saved.push(Saved {
            forum: forum.remove(&message.id),
            ..Saved::text(message)
        });
    }
    Ok(saved)
}

async fn scan<'a, T: 'a>(
    fetch: impl Fn(Option<String>) -> Call<'a, Vec<T>, true>,
    mut visit: impl FnMut(T) -> Result<()>,
) -> Result<()> {
    let mut seen = HashSet::new();
    let mut cursor = None;
    loop {
        let page = fetch(cursor).send().await.map_err(requests::failure)?;
        for item in page.value {
            visit(item)?;
        }
        let Some(next) = page.next_cursor else {
            return Ok(());
        };
        if next.is_empty() || next.len() > 4096 || seen.len() >= 4096 || !seen.insert(next.clone())
        {
            return Err(Exit::Conflict);
        }
        cursor = Some(next);
    }
}

pub(super) async fn blocked(client: &Client) -> Result<HashSet<String>> {
    let mut users = HashSet::new();
    scan(
        |cursor| {
            client.api().list_blocks(&api::ListBlocksParams {
                cursor,
                ..Default::default()
            })
        },
        |row| {
            if users.len() >= 100_000 || row.user.username.len() > 512 {
                return Err(Exit::Limit);
            }
            users.insert(row.user.username);
            Ok(())
        },
    )
    .await?;
    Ok(users)
}

type Jobs = BTreeMap<Scope, Option<(String, bool)>>;

async fn targets(
    client: &Client,
    store: &mut Store<'_>,
    action: Action,
    blocked: &HashSet<String>,
) -> Result<(Jobs, Option<Progress>, bool)> {
    let mut jobs = Jobs::new();
    let progress = match action {
        Action::Download { place, progress } => {
            jobs.insert(resolve(client, &place, None).await?, None);
            progress
        }
        Action::Set(Download::Channel { place, progress }) => {
            jobs.insert(resolve(client, &place, Some(false)).await?, None);
            progress
        }
        Action::Set(Download::Dm { place, progress }) => {
            let place = if place.bytes().all(|b| b.is_ascii_digit()) {
                format!("dm:{place}")
            } else {
                place
            };
            jobs.insert(resolve(client, &place, Some(true)).await?, None);
            progress
        }
        Action::Refresh { place, wait, .. } => {
            if let Some(place) = place {
                jobs.insert(find(&store.copies, &place)?.target().scope, None);
            } else {
                for copy in store.copies.iter().filter(|c| c.peer.is_none()) {
                    jobs.insert(copy.target().scope, None);
                }
            }
            return Ok((jobs, None, wait));
        }
        Action::Set(Download::Server { server, progress }) => {
            let room = match client.api().get_server(&server).send().await {
                Err(Error::Api(e)) if matches!(e.api.status, 403 | 404 | 410) => {
                    for copy in store.copies.clone() {
                        if copy
                            .target()
                            .server()
                            .is_some_and(|s| s.eq_ignore_ascii_case(&server))
                        {
                            store.deny(copy.target().scope)?;
                        }
                    }
                    return Err(requests::failure(Error::Api(e)));
                }
                value => value.map_err(requests::failure)?.value,
            };
            if !room.name.eq_ignore_ascii_case(&server) {
                return Err(Exit::Conflict);
            }
            for c in room.channels {
                if matches!(c.kind, api::ChannelKind::Text | api::ChannelKind::Forum) {
                    let label = format!("{}#{}", room.name, c.name);
                    if c.id <= 0
                        || jobs
                            .insert(Scope::Channel(c.id), Some((label, c.sensitive)))
                            .is_some()
                    {
                        return Err(Exit::Conflict);
                    }
                }
            }
            progress
        }
        Action::Set(Download::Dms(progress)) => {
            scan(
                |cursor| {
                    client.api().list_dms(&api::ListDmsParams {
                        cursor,
                        ..Default::default()
                    })
                },
                |dm| {
                    if dm.id <= 0 {
                        return Err(Exit::Conflict);
                    }
                    if !dm.closed && !blocked.contains(&dm.other.username) {
                        jobs.insert(
                            Scope::Dm(dm.id),
                            Some((format!("@{}", dm.other.username), false)),
                        );
                        if jobs.len() > super::store::MAX_COPIES {
                            return Err(Exit::Limit);
                        }
                    } else {
                        store.deny(Scope::Dm(dm.id))?;
                    }
                    Ok(())
                },
            )
            .await?;
            progress
        }
        _ => return Err(Exit::Usage),
    };
    let wait = progress.wait;
    Ok((jobs, Some(progress), wait))
}

async fn resolve(client: &Client, place: &str, dm: Option<bool>) -> Result<Scope> {
    let scope = Scope::from_place(Destination::parse(place)?.resolve(client, false).await?)?;
    if dm.is_some_and(|dm| dm != matches!(scope, Scope::Dm(_))) {
        return Err(Exit::Usage);
    }
    Ok(scope)
}

fn label_error(error: Error) -> Exit {
    let revoked = matches!(&error, Error::Api(e) if matches!(e.api.status, 403|410));
    let exit = requests::failure(error);
    if revoked { Exit::Refused } else { exit }
}

pub(super) async fn label(
    client: &Client,
    scope: Scope,
    blocked: &HashSet<String>,
) -> Result<(String, bool)> {
    match scope {
        Scope::Channel(id) => {
            let room = client
                .api()
                .channel_location(id)
                .send()
                .await
                .map_err(label_error)?
                .value;
            match room {
                api::LocatedRoom::Channel {
                    channel_id,
                    channel_name,
                    sensitive,
                    server,
                    ..
                } if channel_id == id => Ok((format!("{}#{channel_name}", server.name), sensitive)),
                _ => Err(Exit::Conflict),
            }
        }
        Scope::Peer(_) => Err(Exit::Usage),
        Scope::Dm(id) => {
            let query = api::ListDmsParams {
                ids: Some(id.to_string()),
                ..Default::default()
            };
            let rows = client
                .api()
                .list_dms(&query)
                .send()
                .await
                .map_err(label_error)?
                .value;
            match rows.as_slice() {
                [dm] if dm.id == id && !dm.closed && !blocked.contains(&dm.other.username) => {
                    Ok((format!("@{}", dm.other.username), false))
                }
                [] | [_] => Err(Exit::Missing),
                _ => Err(Exit::Conflict),
            }
        }
    }
}

// A live deletion can reach this device before a read replica sees it. Do
// not restore a deleted message or its replies, or fetch withdrawn bytes.
pub(super) fn reconcile(old: &CopyInfo, pending: &mut CopyInfo, rows: &mut Vec<Saved>) {
    rows.retain_mut(|row| {
        let message = &mut row.message;
        if let Some(id) = [Some(message.id), message.thread_root_id]
            .into_iter()
            .flatten()
            .find(|id| old.withdrawn.contains(id))
        {
            pending.withdrawn.insert(id);
            return false;
        }
        // A stale page can still lack the encrypted edit seen on the socket.
        if message.e2ee.is_some() && old.edits.contains(&message.id) {
            pending.edits.insert(message.id);
            return false;
        }
        if old.removed_files.contains(&message.id) && message.media.take().is_some() {
            pending.removed_files.insert(message.id);
            row.offline_file = None;
        }
        true
    });
}

// A rolling window counts roots, and only retains replies whose root made
// the cut. The manual path always streams through the final server cursor.
pub(super) struct Window {
    remaining: usize,
    bytes: u64,
    rows: Vec<Saved>,
    roots: HashSet<i64>,
}

impl Window {
    pub(super) fn new(remaining: usize) -> Self {
        Self {
            remaining,
            bytes: 0,
            rows: vec![],
            roots: HashSet::new(),
        }
    }

    pub(super) fn add(&mut self, rows: Vec<Saved>) -> Result<bool> {
        for row in rows {
            if self.remaining == 0 {
                break;
            }
            let encoded = Zeroizing::new(serde_json::to_vec(&row).map_err(|_| Exit::Error)?);
            self.bytes += encoded.len() as u64;
            if self.bytes > 32 * MIB || self.rows.len() >= 20_000 {
                return Err(Exit::Limit);
            }
            if row.message.thread_root_id.is_none() {
                self.roots.insert(row.message.id);
                self.remaining -= 1;
            }
            self.rows.push(row);
        }
        Ok(self.remaining == 0)
    }

    pub(super) fn finish(mut self) -> Vec<Saved> {
        self.rows.retain(|row| {
            row.message
                .thread_root_id
                .is_none_or(|root| self.roots.contains(&root))
        });
        self.rows
    }
}

pub(super) struct Downloader<'a> {
    client: &'a Client,
    device: Option<Device>,
    blocked: HashSet<String>,
    gap: Duration,
    limit: i64,
    next: Instant,
    progress: bool,
    files: media::Files,
}

impl<'a> Downloader<'a> {
    pub(super) fn new(
        client: &'a Client,
        limits: Option<api::BulkLimits>,
        blocked: HashSet<String>,
        progress: bool,
    ) -> Result<Self> {
        let (gap, limit) = match limits {
            Some(l)
                if (100..=60_000).contains(&l.gap_ms) && (1..=5000).contains(&l.page_messages) =>
            {
                (l.gap_ms as u64, l.page_messages.min(2000))
            }
            Some(_) => return Err(Exit::Conflict),
            None => (2000, 2000),
        };
        Ok(Self {
            client,
            device: None,
            blocked,
            gap: Duration::from_millis(gap),
            limit,
            next: Instant::now(),
            progress,
            files: media::Files::default(),
        })
    }

    async fn open_dm(
        &mut self,
        store: &mut Store<'_>,
        target: &Target,
        rows: Vec<Saved>,
    ) -> Result<Vec<Saved>> {
        // Resume only after page validation, expiry/block filtering and
        // reconciliation. A download must never enroll a device or create a DM.
        if self.device.is_none() {
            self.device = Some(match self.client.approved_encryption().await {
                Ok(device) => device,
                Err(error) => return device_failure(store, error),
            });
        }
        let device = self.device.as_ref().ok_or(Exit::Refused)?;
        let me = &self
            .client
            .account()
            .await
            .map_err(requests::failure)?
            .username;
        if !store.owns_device(self.client, me) {
            return Err(Exit::Refused);
        }
        // Invalidate copies tied to a replaced device even if paging later
        // fails or the new edition is cancelled before it can be committed.
        store.deny_other_devices(Some(device.id()))?;
        let other = target.label.strip_prefix('@').ok_or(Exit::Conflict)?;
        let mut saved = Vec::with_capacity(rows.len());
        for row in rows {
            let message = &row.message;
            if message.e2ee.is_none() {
                saved.push(row);
                continue;
            }
            if message.author.username != *me && message.author.username != other {
                return Err(Exit::Conflict);
            }
            // The SDK authenticates the sender, DM scope and inner timer.
            // A missing epoch or unsupported body must not expose the wire
            // placeholder or cause a fallback to another history endpoint.
            match device.decrypt_dm(message).await {
                Ok(text) if !text.is_empty() => saved.push(row.opened(device.id(), text)?),
                Ok(_) | Err(Error::Encrypted | Error::Decode | Error::Content) => {}
                Err(error) => return device_failure(store, error),
            }
        }
        Ok(saved)
    }

    fn blocked_dm(&self, label: &str) -> bool {
        label
            .strip_prefix('@')
            .is_some_and(|user| self.blocked.contains(user))
    }

    async fn recheck_dm(&mut self, store: &mut Store<'_>, target: &Target) -> Result<()> {
        // Opening older epochs can take many requests. Check both the current
        // participants and device approval again before publishing any text.
        let access = match blocked(self.client).await {
            Ok(fresh) => {
                self.blocked = fresh;
                if self.blocked_dm(&target.label) {
                    Err(Exit::Refused)
                } else {
                    label(self.client, target.scope, &self.blocked).await
                }
            }
            Err(e) => Err(e),
        };
        match access {
            Ok((name, _)) if name == target.label => {}
            Ok(_) | Err(Exit::Missing | Exit::Refused | Exit::Disabled | Exit::SignIn) => {
                store.deny(target.scope)?;
                return Err(Exit::Refused);
            }
            Err(exit) => return Err(exit),
        }
        let device = self.device.as_mut().ok_or(Exit::Refused)?;
        match device.ready().await {
            Ok(true) => Ok(()),
            Ok(false) => device_failure(store, Error::Credential),
            Err(error) => device_failure(store, error),
        }
    }

    pub(super) async fn copy(
        &mut self,
        store: &mut Store<'_>,
        scope: Scope,
        known: Option<(String, bool)>,
        options: Option<&Progress>,
    ) -> Result<CopyInfo> {
        let prior = store
            .copies
            .iter()
            .find(|c| c.target().scope == scope)
            .cloned();
        let old = prior.as_ref();
        let automatic_since = match options {
            None => old.ok_or(Exit::Missing)?.automatic_since,
            Some(p) if p.automatic => {
                if old.is_some_and(|c| c.automatic_since.is_none()) {
                    eprintln!(
                        "This conversation is already kept in full. Release it before choosing automatic retention."
                    );
                    return Err(Exit::Conflict);
                }
                Some(store::now()?)
            }
            Some(_) => None,
        };
        let (label, sensitive) = match known {
            Some((ref name, _)) if matches!(scope, Scope::Dm(_)) && self.blocked_dm(name) => {
                store.deny(scope)?;
                return Err(Exit::Refused);
            }
            Some(name) => name,
            None => match label(self.client, scope, &self.blocked).await {
                Err(e @ (Exit::Missing | Exit::Refused | Exit::Disabled)) => {
                    store.deny(scope)?;
                    return Err(e);
                }
                result => result?,
            },
        };
        let mut pending = store.start(Target { scope, label })?;
        pending.info.sensitive = Some(sensitive);
        pending.info.automatic_since = automatic_since;
        let mut media_room = 512 * MIB;
        let mut text_room = 256 * MIB;
        let mut window = if automatic_since.is_some() {
            let mut roots = 1500usize;
            for copy in store
                .copies
                .iter()
                .filter(|c| c.automatic_since.is_some() && c.target().scope != scope)
            {
                text_room = text_room.saturating_sub(copy.bytes.saturating_sub(copy.file_bytes));
                media_room = media_room.saturating_sub(copy.file_bytes);
                if copy.target().server().is_some()
                    && copy.target().server() == pending.info.target().server()
                {
                    roots = roots.saturating_sub(copy.roots);
                }
            }
            let (count, limit) = match scope {
                Scope::Channel(_) => (roots.min(300), 1),
                Scope::Dm(_) => (2000, 4),
                Scope::Peer(_) => return Err(Exit::Usage),
            };
            if count == 0 || text_room == 0 {
                return Err(Exit::Limit);
            }
            pending.info.file_limit_mib = limit;
            Some(Window::new(count))
        } else {
            pending.info.file_limit_mib = options
                .map(|p| p.file_limit_mib.unwrap_or(4))
                .or_else(|| old.map(|c| c.file_limit_mib))
                .unwrap_or(4);
            None
        };
        let mut previous = media::Previous::open(store, old)?;
        let mut used_device = false;
        let mut before = None;
        let mut hidden = None;
        for _ in 0..100_000 {
            sleep_until(self.next).await;
            // Bound automatic reads, but keep walking when a page contains
            // replies or skipped messages and no new eligible roots.
            let limit = window.as_ref().map_or(self.limit, |w| {
                // Replies and omitted messages do not consume root slots.
                // Avoid one request per reply near the end of a window.
                self.limit.min(w.remaining.max(50) as i64)
            });
            let query = api::BulkMessagesParams {
                before,
                limit: Some(limit),
            };
            self.next = Instant::now() + self.gap;
            let page = match self
                .client
                .api()
                .bulk_messages(&scope.wire(), &query)
                .send()
                .await
            {
                Err(Error::Api(e)) if matches!(e.api.status, 403 | 404 | 410) => {
                    store.deny(scope)?;
                    return Err(requests::failure(Error::Api(e)));
                }
                value => value.map_err(requests::failure)?.value,
            };
            validate(scope, before, &page)?;
            if page.messages.len() > limit as usize {
                return Err(Exit::Conflict);
            }
            let hide = page
                .forum
                .as_ref()
                .and_then(Option::as_ref)
                .is_some_and(|forum| forum.config.hide_downloads == Some(true));
            if hidden.replace(hide).is_some_and(|old| old != hide) {
                return Err(Exit::Conflict);
            }
            before = page.next;
            let count = page.messages.len();
            let mut rows = candidates(scope, page, &self.blocked, true)?;
            if let Some(old) = old {
                reconcile(old, &mut pending.info, &mut rows);
            }
            if rows.iter().any(|row| row.message.e2ee.is_some()) {
                used_device = true;
                rows = self.open_dm(store, pending.info.target(), rows).await?;
            }
            let omitted = count - rows.len();
            if let Some(active) = window.as_mut() {
                let complete = active.add(rows)?;
                if !complete && before.is_some() {
                    store.append::<Saved>(&mut pending, &[], omitted)?;
                    if self.progress {
                        pending.progress();
                    }
                    continue;
                }
                rows = window.take().ok_or(Exit::Error)?.finish();
                before = None;
            }
            if !hide {
                self.files
                    .save(
                        self.client,
                        store,
                        &mut pending,
                        &mut previous,
                        &mut rows,
                        media_room,
                    )
                    .await?;
            }
            store.append(&mut pending, &rows, omitted)?;
            if self.progress {
                pending.progress();
            }
            if before.is_none() {
                if automatic_since.is_some()
                    && pending.info.bytes.saturating_sub(pending.info.file_bytes) > text_room
                {
                    return Err(Exit::Limit);
                }
                drop(previous);
                if used_device {
                    self.recheck_dm(store, pending.info.target()).await?;
                }
                return store.commit(pending);
            }
        }
        Err(Exit::Limit)
    }
}

fn device_failure<T>(store: &mut Store<'_>, error: Error) -> Result<T> {
    if matches!(error, Error::Credential | Error::Encrypted)
        || matches!(&error, Error::Api(e) if matches!(e.api.status, 401 | 403 | 404 | 410))
    {
        store.deny_other_devices(None)?;
        eprintln!(
            "Encrypted DM history needs an approved local device. Run rchat-cli device status."
        );
        return Err(Exit::Refused);
    }
    Err(requests::failure(error))
}

pub(super) async fn download(
    client: &Client,
    store: &mut Store<'_>,
    action: Action,
    limits: Option<api::BulkLimits>,
) -> Result<(Vec<CopyInfo>, bool)> {
    let blocked = blocked(client).await?;
    let (jobs, options, progress) = targets(client, store, action, &blocked).await?;
    let mut downloader = Downloader::new(client, limits, blocked, progress)?;
    let mut updated = Vec::new();
    let mut failure = None;
    for (scope, known) in jobs {
        match downloader.copy(store, scope, known, options.as_ref()).await {
            Ok(copy) => updated.push(copy),
            Err(e) => {
                eprintln!("Could not save {}.", scope.place());
                failure = Some(e);
                if !matches!(e, Exit::Missing | Exit::Refused | Exit::Disabled) {
                    break;
                }
            }
        }
    }
    // A later job may have observed revocation of the device that just
    // opened an earlier DM. Do not report a denied or released copy as ready.
    if failure.is_some() {
        updated.retain(|copy| {
            copy.device_id.is_none()
                || store
                    .copies
                    .iter()
                    .any(|current| current.target().scope == copy.target().scope && !current.denied)
        });
    }
    if updated.is_empty()
        && let Some(e) = failure
    {
        return Err(e);
    }
    Ok((updated, failure.is_some()))
}
