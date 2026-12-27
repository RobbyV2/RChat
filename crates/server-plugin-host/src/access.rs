//! Core resolves a server and its visible places first. This layer can remove
//! places from that answer. Nothing submitted by a handler can add a place.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hashlink::LinkedHashMap;
use rchat_server_api::{
    ALL_PERMS, AccountRef, AfterHook, BoxFut, Caller, ChannelCreated, ChannelDeleted, ChannelDraft,
    Deleted, DomainId, EffectivePerms, Gated, Grant, Kind, MessageDraft, MessageDto, MessageEdit,
    Narrowing, Perm, PlaceRef, Point, ReplaceFn, SafeBit,
    points::{channel, gate, message, perms, reaction, routes},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{ApiError, Clock, Live, chain, live::plain};

type Places = BTreeMap<i64, String>;

/// The embedding gate supplies exactly one route of access. Staff access has
/// no Caller, so neither plugin calls nor member permissions can be derived.
pub enum Audience {
    Member { viewer: Caller, member_bits: i64 },
    Reader(Caller),
    Staff,
}

impl Audience {
    fn viewer(&self) -> Option<&Caller> {
        match self {
            Self::Member { viewer, .. } | Self::Reader(viewer) => Some(viewer),
            Self::Staff => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Revision {
    epoch: u64,
    generation: u64,
}

#[derive(Hash, PartialEq, Eq)]
struct Key {
    gate: u64,
    domain: i64,
    viewer: i64,
}

#[derive(Clone)]
struct Cached {
    at: Revision,
    viewer: Caller,
    through: Option<i64>,
    prefix: [u8; 32],
    hidden: Arc<BTreeSet<i64>>,
    server_hidden: bool,
}

// The complete prefix is covered. A link, a newly visible low id or an
// unannounced rename cannot inherit an Allow from a different set of places.
fn digest(places: &Places, through: Option<i64>) -> [u8; 32] {
    let mut hash = Sha256::new();
    if let Some(through) = through {
        for (id, name) in places.range(..=through) {
            hash.update(id.to_be_bytes());
            hash.update((name.len() as u64).to_be_bytes());
            hash.update(name.as_bytes());
        }
    }
    hash.finalize().into()
}

/// Shared by the servers on one copy. Keep only the exclusions and a fixed
/// size fingerprint for a member. Guests and link readers do not share entries.
pub struct Views {
    live: Arc<Live>,
    cache: Mutex<LinkedHashMap<Key, Cached>>,
    capacity: usize,
}

impl Views {
    pub fn new(live: Arc<Live>) -> Arc<Self> {
        Self::with_capacity(live, 100_000)
    }

    pub fn with_capacity(live: Arc<Live>, capacity: usize) -> Arc<Self> {
        Arc::new(Self {
            live,
            cache: Mutex::new(LinkedHashMap::new()),
            capacity,
        })
    }

    pub fn server(self: &Arc<Self>, name: String) -> ServerGate {
        ServerGate {
            views: self.clone(),
            key: self.live.next_call(),
            name,
            epoch: Arc::new(AtomicU64::new(1)),
            builds: Semaphore::new(8),
        }
    }
}

/// One per server, shared by its REST requests and WS connections.
pub struct ServerGate {
    views: Arc<Views>,
    key: u64,
    name: String,
    epoch: Arc<AtomicU64>,
    builds: Semaphore,
}

impl ServerGate {
    /// Membership, roles, bans, settings, visible place data or plugin state changed.
    pub fn changed(&self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
    }

    fn revision(&self) -> Revision {
        Revision {
            epoch: self.epoch.load(Ordering::SeqCst),
            generation: self.views.live.generation(),
        }
    }

    /// Capture the revision before asking the core gate, so a changed answer
    /// while reading the database is discarded as well.
    pub fn begin(&self) -> Request<'_> {
        Request {
            gate: self,
            at: self.revision(),
        }
    }
}

pub struct Request<'a> {
    gate: &'a ServerGate,
    at: Revision,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Return the same core denial as a missing server or channel.
    Hidden,
    /// Return the gate's existing refusal for this action.
    Denied,
    /// Drop the result and start over with fresh core permissions.
    Changed,
}

impl<'a> Request<'a> {
    fn current(&self) -> Result<(), Refusal> {
        if self.at == self.gate.revision() {
            Ok(())
        } else {
            Err(Refusal::Changed)
        }
    }

    /// None means core already denied the server. The map must be the complete
    /// set of places core lets this viewer see, before paging or aggregation.
    pub async fn narrow(self, core: Option<(Audience, Places)>) -> Result<View<'a>, Refusal> {
        let (audience, places) = core.ok_or(Refusal::Hidden)?;
        self.current()?;
        let hidden = match audience.viewer() {
            None => Arc::default(),
            Some(viewer) => {
                let cache = matches!(&audience, Audience::Member { .. }) && !viewer.guest();
                self.exclusions(viewer, &places, cache).await?
            }
        };
        self.current()?;
        Ok(View {
            request: self,
            audience,
            places,
            hidden,
        })
    }

    async fn exclusions(
        &self,
        viewer: &Caller,
        places: &Places,
        member: bool,
    ) -> Result<Arc<BTreeSet<i64>>, Refusal> {
        let views = &self.gate.views;
        let live = &views.live;
        if !live.has_view_hooks() {
            return Ok(Arc::default());
        }
        let key = viewer
            .account()
            .filter(|_| member && views.capacity > 0)
            .map(|account| Key {
                gate: self.gate.key,
                domain: viewer.domain().id(),
                viewer: account.uid(live.seal),
            });
        let old = key
            .as_ref()
            .and_then(|k| {
                views
                    .cache
                    .lock()
                    .expect("views")
                    .to_back(k)
                    .map(|v| v.clone())
            })
            .filter(|old| {
                old.at == self.at
                    && old.viewer == *viewer
                    && old.prefix == digest(places, old.through)
            });
        if old.as_ref().is_some_and(|cached| cached.server_hidden) {
            return Err(Refusal::Hidden);
        }
        let through = old.as_ref().and_then(|cached| cached.through);
        let latest = places.last_key_value().map(|(id, _)| *id);
        if through == latest
            && let Some(cached) = &old
        {
            return Ok(cached.hidden.clone());
        }
        let _permit = self
            .gate
            .builds
            .acquire()
            .await
            .map_err(|_| Refusal::Changed)?;
        self.current()?;
        let ask_server = old.is_none();
        let mut hidden = old.map(|cached| cached.hidden).unwrap_or_default();
        let mut subjects = Vec::new();
        if ask_server {
            subjects.push(PlaceRef::issue(live.seal, &self.gate.name, None));
        }
        for (id, name) in places {
            if through.is_none_or(|last| *id > last) {
                subjects.push(PlaceRef::issue(
                    live.seal,
                    &self.gate.name,
                    Some((*id, name)),
                ));
            }
        }
        let answers = chain::narrow::<gate::View1>(live, viewer, &subjects).await;
        self.current()?;
        let server_hidden = ask_server && answers.got[0] != Narrowing::Allow;
        for (place, answer) in subjects.iter().zip(&answers.got) {
            if *answer != Narrowing::Allow
                && let Some(id) = place.channel()
            {
                Arc::make_mut(&mut hidden).insert(id);
            }
        }
        if let Some(key) = key
            && !answers.failed.contains(&true)
        {
            let entry = Cached {
                at: self.at,
                through: latest,
                prefix: digest(places, latest),
                viewer: viewer.clone(),
                hidden: hidden.clone(),
                server_hidden,
            };
            let mut cache = views.cache.lock().expect("views");
            cache.insert(key, entry);
            if cache.len() > views.capacity {
                cache.pop_front();
            }
        }
        if server_hidden {
            Err(Refusal::Hidden)
        } else {
            Ok(hidden)
        }
    }
}

/// No access by channel id alone. The id must belong to the same current core
/// view and have survived every narrow handler.
pub struct View<'a> {
    request: Request<'a>,
    audience: Audience,
    places: Places,
    hidden: Arc<BTreeSet<i64>>,
}

impl View<'_> {
    pub fn visible(&self, id: i64) -> bool {
        self.request.current().is_ok()
            && self.places.contains_key(&id)
            && !self.hidden.contains(&id)
    }

    /// Bind this exclusion set alongside the core visibility predicate to
    /// every query feeding the page, including cursor, counts and bounds.
    pub fn exclusions(&self) -> Result<&BTreeSet<i64>, Refusal> {
        self.request.current()?;
        Ok(&self.hidden)
    }

    /// Apply again after awaiting the database or just before a WS delivery.
    pub fn finish<T>(&self, result: T) -> Result<T, Refusal> {
        self.request.current().map(|()| result)
    }

    pub fn channels(&self) -> impl Iterator<Item = (i64, &str)> {
        self.places
            .iter()
            .filter_map(|(id, name)| self.visible(*id).then_some((*id, name.as_str())))
    }

    fn live(&self) -> &Arc<Live> {
        &self.request.gate.views.live
    }

    fn place(&self, id: i64) -> Result<PlaceRef, Refusal> {
        self.request.current()?;
        if !self.visible(id) {
            return Err(Refusal::Hidden);
        }
        Ok(PlaceRef::issue(
            self.live().seal,
            &self.request.gate.name,
            Some((id, &self.places[&id])),
        ))
    }

    pub async fn send(
        &self,
        id: i64,
        action: gate::SendAction,
        core_allowed: bool,
    ) -> Result<(), Refusal> {
        let place = self.place(id)?;
        if !core_allowed {
            return Err(Refusal::Denied);
        }
        let Some(viewer) = self.audience.viewer() else {
            return Ok(());
        };
        let subject = gate::SendSubject::issue(self.live().seal, place, action);
        let answers = chain::narrow::<gate::Send1>(self.live(), viewer, &[subject]).await;
        decide(self.finish(answers.got[0])?)
    }

    pub async fn join(&self, core_allowed: bool) -> Result<(), Refusal> {
        self.request.current()?;
        if !core_allowed {
            return Err(Refusal::Denied);
        }
        let Some(viewer) = self.audience.viewer() else {
            return Ok(());
        };
        let place = PlaceRef::issue(self.live().seal, &self.request.gate.name, None);
        let answers = chain::narrow::<gate::Join1>(self.live(), viewer, &[place]).await;
        decide(self.finish(answers.got[0])?)
    }

    /// Staff, guests and readers do not enter this chain. Per-server widening
    /// starts disabled. An operator enabling the plugin is insufficient.
    pub async fn rights(
        &self,
        enabled_by_owner: &BTreeSet<String>,
    ) -> Result<Option<Rights<'_>>, Refusal> {
        self.request.current()?;
        let Audience::Member {
            viewer,
            member_bits,
        } = &self.audience
        else {
            return Ok(None);
        };
        if viewer.account().is_none() || viewer.guest() {
            return Ok(None);
        }
        let live = self.live();
        let place = PlaceRef::issue(live.seal, &self.request.gate.name, None);
        let mut rights = EffectivePerms::issue(
            live.seal,
            viewer.clone(),
            place,
            *member_bits & ALL_PERMS,
            Vec::new(),
        );
        let mut granted = BTreeMap::new();
        for h in live.handlers::<perms::Effective1, AfterHook<perms::Effective1>>(Kind::After) {
            let allowed = live.widens(h.plugin);
            if !enabled_by_owner.contains(h.plugin) || allowed.is_empty() {
                continue;
            }
            let clock = Clock::new(perms::Effective1::DEADLINE);
            let call = live.next_call();
            let result = live
                .call(
                    call,
                    h.plugin,
                    perms::Effective1::ID,
                    Kind::After,
                    &clock,
                    (h.f.f)(
                        h.ctx.__for_call(live.seal, call, Some(viewer)),
                        rights.clone(),
                    ),
                )
                .await;
            self.request.current()?;
            let Some(next) = result else { continue };
            if !(h.f.same_identity)(&rights, &next)
                || next
                    .caps()
                    .iter()
                    .any(|c| !rights.can(*c) && !allowed.contains(c))
            {
                live.strike(h.plugin, perms::Effective1::ID);
                continue;
            }
            for capability in next.caps() {
                granted.entry(*capability).or_insert(h.plugin);
            }
            rights = next;
        }
        self.finish(Some(Rights {
            request: &self.request,
            member: MyPerms {
                bits: rights.bits(),
                caps: rights.caps().iter().map(|c| c.name()).collect(),
            },
            granted,
        }))
    }

    /// A grant is revoked even if the request future is cancelled.
    pub(crate) fn grant(&self, id: i64) -> Result<Call, Refusal> {
        let viewer = self.audience.viewer().ok_or(Refusal::Hidden)?;
        let place = self.place(id)?;
        let live = self.live();
        let grant = Grant::issue(live.seal, live.next_call());
        let gated = Gated::issue(live.seal, viewer.clone(), place, &grant);
        Ok(Call { grant, gated })
    }
}

fn decide(answer: Narrowing) -> Result<(), Refusal> {
    match answer {
        Narrowing::Allow => Ok(()),
        Narrowing::Deny => Err(Refusal::Denied),
        Narrowing::Hide => Err(Refusal::Hidden),
    }
}

pub(crate) struct Call {
    grant: Grant,
    pub(crate) gated: Gated<PlaceRef>,
}

impl Call {
    pub(crate) fn id(&self) -> u64 {
        self.grant.call()
    }
}

impl Drop for Call {
    fn drop(&mut self) {
        self.grant.revoke();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MyPerms {
    bits: i64,
    caps: Vec<&'static str>,
}

pub struct Rights<'a> {
    request: &'a Request<'a>,
    member: MyPerms,
    granted: BTreeMap<SafeBit, &'static str>,
}

impl Rights<'_> {
    pub fn answer(&self) -> Result<&MyPerms, Refusal> {
        self.request.current()?;
        Ok(&self.member)
    }

    /// Apply before core evaluates channel overrides. A plugin cannot bypass
    /// a channel denial, a missing Send right or an active timeout.
    pub fn before_channel(&self) -> Result<i64, Refusal> {
        self.request.current()?;
        Ok(if self.granted.contains_key(&SafeBit::Pin) {
            self.member.bits | Perm::PinMessages.bit()
        } else {
            self.member.bits
        })
    }

    /// Only an action that needed the extra capability names a plugin actor.
    pub fn pin_actor(&self, core_already_allowed: bool) -> Result<Option<&'static str>, Refusal> {
        self.request.current()?;
        Ok(if core_already_allowed {
            None
        } else {
            self.granted.get(&SafeBit::Pin).copied()
        })
    }
}

/// Passed only to the host's store. Recheck inside the transaction, alongside
/// core's gate, before making the write visible.
pub struct PendingMessage {
    draft: MessageDraft,
    live: Arc<Live>,
    epoch: Arc<AtomicU64>,
    at: Revision,
}

impl PendingMessage {
    pub fn current(&self) -> Result<&MessageDraft, ApiError> {
        if self.at.epoch != self.epoch.load(Ordering::SeqCst)
            || self.at.generation != self.live.generation()
        {
            return Err(ApiError::not_found());
        }
        Ok(&self.draft)
    }
}

impl View<'_> {
    /// The core route runs its existing authentication, role and rate checks
    /// before dispatch. All missing, off and invisible routes are indistinguishable.
    pub async fn route(&self, id: i64, plugin: &str) -> Result<serde_json::Value, ApiError> {
        let missing = ApiError::unknown_path;
        let call = self.grant(id).map_err(|_| missing())?;
        let live = self.live();
        let h = live
            .handlers::<routes::Place1, ReplaceFn<routes::Place1>>(Kind::Replace)
            .into_iter()
            .find(|h| h.plugin == plugin)
            .ok_or_else(missing)?;
        let clock = Clock::new(routes::Place1::DEADLINE);
        let result = live
            .call(
                call.id(),
                h.plugin,
                routes::Place1::ID,
                Kind::Replace,
                &clock,
                (h.f)(
                    h.ctx
                        .__for_call(live.seal, call.id(), self.audience.viewer()),
                    call.gated.clone(),
                ),
            )
            .await;
        drop(call);
        if !self.visible(id) || !live.is_on(plugin) {
            return Err(missing());
        }
        match result {
            Some(Ok(raw)) if raw.len() <= 1024 * 1024 => serde_json::from_str(&raw).map_err(|_| {
                live.strike(h.plugin, routes::Place1::ID);
                ApiError::route_unavailable(h.plugin)
            }),
            Some(Err(refused)) if refused.status() == 404 => Err(missing()),
            Some(Err(refused)) if plain(refused.message(), 200) => {
                Err(ApiError::rule(plugin, &refused))
            }
            other => {
                if other.is_some() {
                    live.strike(h.plugin, routes::Place1::ID);
                }
                Err(ApiError::route_unavailable(plugin))
            }
        }
    }

    async fn member_draft(
        &self,
        id: i64,
        action: gate::SendAction,
        text: Option<String>,
    ) -> Result<MessageDraft, ApiError> {
        let Audience::Member { viewer, .. } = &self.audience else {
            return Err(ApiError::not_found());
        };
        let author = viewer
            .account()
            .filter(|_| !viewer.guest())
            .ok_or_else(ApiError::not_found)?;
        self.send(id, action, true).await.map_err(|why| match why {
            Refusal::Denied => ApiError::cannot_send(),
            Refusal::Changed | Refusal::Hidden => ApiError::not_found(),
        })?;
        let live = self.live();
        Ok(MessageDraft::issue(
            live.seal,
            self.place(id).map_err(|_| ApiError::not_found())?,
            author.clone(),
            text,
        ))
    }

    /// The embedding server has authorized Manage Channels for this member.
    /// The narrow chain has already checked the parent server.
    pub async fn create_channel(
        &self,
        name: &str,
        kind: &'static str,
    ) -> Result<PendingChannel, ApiError> {
        let Audience::Member { viewer, .. } = &self.audience else {
            return Err(ApiError::not_found());
        };
        if viewer.guest() || viewer.account().is_none() {
            return Err(ApiError::not_found());
        }
        self.request.current().map_err(|_| ApiError::not_found())?;
        let live = self.live();
        let draft = ChannelDraft::issue(live.seal, &self.request.gate.name, name, kind);
        let draft = chain::before::<channel::Create1>(live, live.next_call(), Some(viewer), draft)
            .await
            .map_err(message_error)?;
        self.request.current().map_err(|_| ApiError::not_found())?;
        Ok(PendingChannel {
            draft,
            viewer: viewer.clone(),
            live: live.clone(),
            epoch: self.request.gate.epoch.clone(),
            at: self.request.at,
        })
    }

    /// The server has already authorized a member reacting to this message.
    /// Reactions need their own narrow check, never a new permission grant.
    pub async fn reaction(
        &self,
        channel: i64,
        message: i64,
        author: AccountRef,
        emoji: &str,
    ) -> Result<PendingReaction, ApiError> {
        let Audience::Member { viewer, .. } = &self.audience else {
            return Err(ApiError::not_found());
        };
        let actor = viewer
            .account()
            .filter(|_| !viewer.guest())
            .ok_or_else(ApiError::not_found)?;
        self.send(channel, gate::SendAction::React, true)
            .await
            .map_err(|why| match why {
                Refusal::Denied => ApiError::cannot_react(),
                Refusal::Changed | Refusal::Hidden => ApiError::not_found(),
            })?;
        let live = self.live();
        let call = live.next_call();
        let input = MessageDto::issue_reaction(
            live.seal,
            message,
            self.place(channel).map_err(|_| ApiError::not_found())?,
            author,
            actor.clone(),
            emoji.to_owned(),
        );
        let value = chain::before::<reaction::Add1>(live, call, Some(viewer), input)
            .await
            .map_err(message_error)?;
        self.request.current().map_err(|_| ApiError::not_found())?;
        Ok(PendingReaction {
            call,
            value,
            viewer: viewer.clone(),
            live: live.clone(),
            epoch: self.request.gate.epoch.clone(),
            at: self.request.at,
        })
    }

    /// An authorized edit. Core validates the final text and commits the edit
    /// in the supplied store. The event is dispatched only after that succeeds.
    pub async fn edit_message<F>(
        &self,
        channel: i64,
        id: i64,
        old: Option<String>,
        text: Option<String>,
        store: F,
    ) -> Result<MessageEdit, ApiError>
    where
        F: FnOnce(PendingMessage) -> BoxFut<Result<(), ApiError>> + Send + 'static,
    {
        let draft = self
            .member_draft(channel, gate::SendAction::Edit, text)
            .await?;
        let live = self.live();
        let edit = MessageEdit::issue(live.seal, id, old, draft);
        let at = self.request.at;
        let epoch = self.request.gate.epoch.clone();
        let once = Mutex::new(Some(store));
        let runtime = live.clone();
        let original: chain::Original<message::Edit1> = Arc::new(move |edit| {
            let pending = PendingMessage {
                draft: edit.__draft(runtime.seal).clone(),
                live: runtime.clone(),
                epoch: epoch.clone(),
                at,
            };
            let store = once.lock().expect("store").take();
            Box::pin(async move {
                let write = store.ok_or_else(|| chain::Stop::Core(ApiError::failed()))?;
                pending.current().map_err(chain::Stop::Core)?;
                write(pending).await.map_err(chain::Stop::Core)?;
                Ok(edit)
            })
        });
        chain::run_for::<message::Edit1>(live, self.audience.viewer(), edit, original)
            .await
            .map_err(message_error)
    }

    /// A member message, after core accepted the send. Private ciphertext stays
    /// in the host's store closure. The handler sees no text on that path.
    pub async fn create_message<V, F>(
        &self,
        id: i64,
        permitted: Result<Option<String>, ApiError>,
        validate: V,
        store: F,
    ) -> Result<MessageDto, ApiError>
    where
        V: Fn(&MessageDraft) -> Result<(), ApiError> + Send + Sync + 'static,
        F: FnOnce(PendingMessage) -> BoxFut<Result<i64, ApiError>> + Send + 'static,
    {
        let draft = self
            .member_draft(id, gate::SendAction::Send, permitted?)
            .await?;
        let live = self.live();
        validate(&draft)?;
        let at = self.request.at;
        let epoch = self.request.gate.epoch.clone();
        let once = Mutex::new(Some(store));
        let runtime = live.clone();
        let original: chain::Original<message::Create1> = Arc::new(move |mut draft| {
            let live = runtime.clone();
            let epoch = epoch.clone();
            let store = once.lock().expect("store").take();
            let bad: Vec<String> = draft
                .__ext_all()
                .iter()
                .filter(|(_, json)| serde_json::from_str::<serde_json::Value>(json).is_err())
                .map(|(owner, _)| owner.clone())
                .collect();
            for owner in bad {
                draft.__drop_ext(live.seal, &owner);
                live.strike_by(&owner, message::Create1::ID);
            }
            let checked = validate(&draft);
            Box::pin(async move {
                let write = store.ok_or_else(|| chain::Stop::Core(ApiError::failed()))?;
                checked.map_err(chain::Stop::Core)?;
                let pending = PendingMessage {
                    draft: draft.clone(),
                    live: live.clone(),
                    epoch,
                    at,
                };
                pending.current().map_err(chain::Stop::Core)?;
                let id = write(pending).await.map_err(chain::Stop::Core)?;
                Ok(MessageDto::issue(
                    live.seal,
                    id,
                    draft.place().clone(),
                    draft.author().clone(),
                    draft.text().map(str::to_owned),
                    draft.__ext_all().to_vec(),
                ))
            })
        });
        chain::run_for::<message::Create1>(live, self.audience.viewer(), draft, original)
            .await
            .map_err(message_error)
    }
}

/// Only core can supply the assigned id and the normalized, validated topic.
/// Dropping the ticket, including on a rollback, emits no creation event.
pub struct PendingChannel {
    draft: ChannelDraft,
    viewer: Caller,
    live: Arc<Live>,
    epoch: Arc<AtomicU64>,
    at: Revision,
}

impl PendingChannel {
    pub fn current(&self) -> Result<&ChannelDraft, ApiError> {
        if self.at.epoch != self.epoch.load(Ordering::SeqCst)
            || self.at.generation != self.live.generation()
        {
            return Err(ApiError::not_found());
        }
        Ok(&self.draft)
    }

    pub fn committed(self, id: i64, topic: Option<String>) {
        if self.current().is_ok() {
            let created = ChannelCreated::issue(self.live.seal, self.draft, id, topic);
            chain::dispatch_for::<channel::Create1>(&self.live, Some(&self.viewer), created);
        }
    }
}

/// Dropping the ticket on a duplicate, a full message or a rollback produces
/// no after call and no event. Only the store can confirm the actual change.
pub struct PendingReaction {
    call: u64,
    value: MessageDto,
    viewer: Caller,
    live: Arc<Live>,
    epoch: Arc<AtomicU64>,
    at: Revision,
}

impl PendingReaction {
    pub fn current(&self) -> Result<(), ApiError> {
        if self.at.epoch != self.epoch.load(Ordering::SeqCst)
            || self.at.generation != self.live.generation()
        {
            return Err(ApiError::not_found());
        }
        Ok(())
    }

    pub async fn committed(self) {
        if self.current().is_ok() {
            chain::after::<reaction::Add1>(&self.live, self.call, Some(&self.viewer), self.value)
                .await;
        }
    }
}

impl Live {
    pub fn channel_deleted(self: &Arc<Self>, domain: DomainId, server: &str, id: i64) {
        let anonymous = Caller::issue(self.seal, None, false, domain);
        let gone = ChannelDeleted::issue(self.seal, server, id);
        chain::dispatch_for::<channel::Deleted1>(self, Some(&anonymous), gone);
    }

    /// Only the operation kind is disclosed. Giving an event a moderator's
    /// settings would allow it to recover the identity withheld by Deleted.
    pub fn deleted(self: &Arc<Self>, domain: DomainId, deletion: Deleted) {
        let anonymous = Caller::issue(self.seal, None, false, domain);
        chain::dispatch_for::<message::Deleted1>(self, Some(&anonymous), deletion);
    }
}

fn message_error(why: chain::Stop) -> ApiError {
    match why {
        chain::Stop::Core(error) => error,
        chain::Stop::Refused { plugin, refusal } => ApiError::rule(plugin, &refusal),
        chain::Stop::Unavailable { plugin } => ApiError::unavailable(plugin),
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    use crate::tests::{Hooks, caller, start};
    use rchat_server_api::{OnFail, Refusal as Rule, Step};

    #[tokio::test(start_paused = true)]
    async fn edits_need_member_access_and_only_successful_writes_raise_an_event() {
        static EVENTS: AtomicU64 = AtomicU64::new(0);
        static CHECK: Hooks = Hooks(|r| {
            r.before::<message::Edit1, _, _>(|_, mut edit| async move {
                if edit.text() == Some("stop") {
                    return Step::Refuse(Rule::rule("Cannot edit this."));
                }
                edit.set_text("after");
                Step::Go(edit)
            })
            .on_fail(OnFail::Refuse);
            r.event::<message::Edit1, _, _>(|_, edit| async move {
                assert_eq!(edit.id(), 11);
                assert_eq!(edit.old_text(), Some("before"));
                assert_eq!(edit.text(), Some("after"));
                EVENTS.fetch_add(1, Ordering::Relaxed);
            });
        });
        let gate = Views::new(start(&CHECK)).server("garden".to_owned());
        let places = BTreeMap::from([(1, "books".to_owned())]);
        let staff = gate
            .begin()
            .narrow(Some((Audience::Staff, places.clone())))
            .await
            .unwrap();
        let denied = staff
            .edit_message(1, 11, None, None, |_| panic!("staff path"))
            .await
            .unwrap_err();
        assert_eq!(denied, ApiError::not_found());
        let member = Audience::Member {
            viewer: caller(1),
            member_bits: 0,
        };
        let view = gate.begin().narrow(Some((member, places))).await.unwrap();
        let refused = view
            .edit_message(1, 11, None, Some("stop".into()), |_| panic!("refusal"))
            .await
            .unwrap_err();
        assert_eq!(refused.status, 400);
        let failed = view
            .edit_message(1, 11, Some("before".into()), Some("edit".into()), |_| {
                Box::pin(async { Err(ApiError::bad("Store failed")) })
            })
            .await;
        assert!(failed.is_err());
        let changed = view
            .edit_message(1, 11, Some("before".into()), Some("edit".into()), |p| {
                Box::pin(async move {
                    assert_eq!(p.current()?.text(), Some("after"));
                    Ok(())
                })
            })
            .await
            .unwrap();
        assert_eq!(changed.text(), Some("after"));
        tokio::task::yield_now().await;
        assert_eq!(EVENTS.load(Ordering::Relaxed), 1);
    }
}
