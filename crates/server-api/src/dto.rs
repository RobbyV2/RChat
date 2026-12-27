//! Plugin-facing types. Inputs are `#[non_exhaustive]` with getters, so a new field is an
//! additive change; the fields a point lets a handler change have setters, nothing else.
//! Every constructor takes the host's `Seal`, so no plugin can make one up (an author, a
//! place, a stored message, a caller to send events to). Every enum here is
//! `#[non_exhaustive]` (a test over this file pins it), so a new variant never breaks a
//! plugin's `match`.
//!
//! None of them carries tokens, password hashes, keys, the site admin flag, account ids or
//! creation times, P2P content or encrypted plaintext.

use crate::Seal;

/// Why the host refused something a plugin asked of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refused {
    /// A `Gated` value used outside the call that issued it: from another call, a task the
    /// plugin spawned or a thread of its own. A strike.
    OtherCall,
    /// A `Gated` value whose call ended. Only the call's own late handler can get here; the
    /// host aborts late handlers, so this is never struck.
    Ended,
    /// Over the plugin's own limit (2 KiB of extension data, a 16 KiB event, an array over
    /// 50). A strike.
    TooBig,
    /// The message already carries 16 KiB of other plugins' extension data. No strike.
    Full,
    /// The gate refused the action for the caller (as it would refuse the caller).
    Denied,
}

/// The domain a request came on (the site's domain id): read-only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DomainId(i64);

impl DomainId {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, id: i64) -> DomainId {
        DomainId(id)
    }

    pub fn id(&self) -> i64 {
        self.0
    }
}

/// Who is asking, and on which domain. No admin flag exists here.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Caller {
    account: Option<AccountRef>,
    guest: bool,
    domain: DomainId,
}

impl Caller {
    #[doc(hidden)]
    pub fn issue(
        _seal: &'static Seal,
        account: Option<AccountRef>,
        guest: bool,
        domain: DomainId,
    ) -> Caller {
        Caller {
            account,
            guest,
            domain,
        }
    }

    pub fn account(&self) -> Option<&AccountRef> {
        self.account.as_ref()
    }

    pub fn guest(&self) -> bool {
        self.guest
    }

    pub fn domain(&self) -> DomainId {
        self.domain
    }
}

/// An account as plugins see it. Its id is private: plugins key people with
/// `ctx.account_key(..)`, never by username (usernames are freed when accounts are deleted).
/// No `Hash` and a `Debug` without the id: either would let a plugin recover the id.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AccountRef {
    uid: i64,
    username: String,
    display_name: String,
}

impl AccountRef {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, uid: i64, username: &str, display_name: &str) -> AccountRef {
        AccountRef {
            uid,
            username: username.to_string(),
            display_name: display_name.to_string(),
        }
    }

    /// Host only: the account id, for the account key.
    pub fn uid(&self, _seal: &'static Seal) -> i64 {
        self.uid
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn display_name(&self) -> &str {
        &self.display_name
    }
}

impl std::fmt::Debug for AccountRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountRef")
            .field("username", &self.username)
            .field("display_name", &self.display_name)
            .finish()
    }
}

/// An authorized channel creation. Only its initial topic can be changed.
/// The host applies the same checks as a topic edit before saving it.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct ChannelDraft {
    identity: std::sync::Arc<()>,
    server: String,
    name: String,
    kind: &'static str,
    topic: Option<String>,
}

impl ChannelDraft {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, server: &str, name: &str, kind: &'static str) -> Self {
        Self {
            identity: std::sync::Arc::new(()),
            server: server.to_owned(),
            name: name.to_owned(),
            kind,
            topic: None,
        }
    }

    pub(crate) fn same_creation(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.identity, &other.identity)
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn topic(&self) -> Option<&str> {
        self.topic.as_deref()
    }

    /// An empty topic clears the previous proposal.
    pub fn set_topic(&mut self, topic: impl Into<String>) {
        let topic = topic.into();
        self.topic = (!topic.is_empty()).then_some(topic);
    }
}

/// The committed channel and its validated initial topic.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelCreated {
    place: PlaceRef,
    kind: &'static str,
    topic: Option<String>,
}

impl ChannelCreated {
    #[doc(hidden)]
    pub fn issue(seal: &'static Seal, draft: ChannelDraft, id: i64, topic: Option<String>) -> Self {
        Self {
            place: PlaceRef::issue(seal, &draft.server, Some((id, &draft.name))),
            kind: draft.kind,
            topic,
        }
    }

    pub fn place(&self) -> &PlaceRef {
        &self.place
    }

    pub fn kind(&self) -> &'static str {
        self.kind
    }

    pub fn topic(&self) -> Option<&str> {
        self.topic.as_deref()
    }
}

/// Only the two cache keys survive a channel deletion.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChannelDeleted {
    server: String,
    id: i64,
}

impl ChannelDeleted {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, server: &str, id: i64) -> Self {
        Self {
            server: server.to_owned(),
            id,
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn id(&self) -> i64 {
        self.id
    }
}

/// An account-scoped change invalidates the key on its domain without
/// disclosing which account changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SettingScope {
    Site,
    Domain(DomainId),
    Account(DomainId),
}

/// A plugin's own control changed. No old value, new value or actor is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingChanged {
    key: String,
    scope: SettingScope,
}

impl SettingChanged {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, key: &str, scope: SettingScope) -> Self {
        Self {
            key: key.to_owned(),
            scope,
        }
    }

    pub fn key(&self) -> &str {
        &self.key
    }

    pub fn scope(&self) -> SettingScope {
        self.scope
    }
}

/// A server, or a channel in one.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct PlaceRef {
    server: String,
    channel: Option<i64>,
    channel_name: Option<String>,
}

impl PlaceRef {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, server: &str, channel: Option<(i64, &str)>) -> PlaceRef {
        PlaceRef {
            server: server.to_string(),
            channel: channel.map(|(id, _)| id),
            channel_name: channel.map(|(_, n)| n.to_string()),
        }
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn channel(&self) -> Option<i64> {
        self.channel
    }

    pub fn channel_name(&self) -> Option<&str> {
        self.channel_name.as_deref()
    }
}

/// Extension data per plugin (`x.<id>`), JSON text, and per message in all.
pub const EXT_MAX_BYTES: usize = 2048;
pub const EXT_MAX_TOTAL: usize = 16384;

/// A message about to be stored (message.create@1). `text` and the plugin's own extension
/// data can change; nothing else.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MessageDraft {
    identity: std::sync::Arc<()>,
    place: PlaceRef,
    author: AccountRef,
    text: Option<String>,
    encrypted: bool,
    ext: Vec<(String, String)>,
}

impl MessageDraft {
    #[doc(hidden)]
    pub fn issue(
        _seal: &'static Seal,
        place: PlaceRef,
        author: AccountRef,
        text: Option<String>,
    ) -> MessageDraft {
        MessageDraft {
            identity: std::sync::Arc::new(()),
            place,
            author,
            encrypted: text.is_none(),
            text,
            ext: Vec::new(),
        }
    }

    pub fn place(&self) -> &PlaceRef {
        &self.place
    }

    pub fn author(&self) -> &AccountRef {
        &self.author
    }

    /// `None` when the server only holds ciphertext.
    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    pub fn encrypted(&self) -> bool {
        self.encrypted
    }

    pub(crate) fn changed_by(&self, plugin: &str, next: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.identity, &next.identity)
            && self
                .ext
                .iter()
                .filter(|(p, _)| p != plugin)
                .eq(next.ext.iter().filter(|(p, _)| p != plugin))
    }

    /// Ignored for encrypted messages, which the server can't read or change.
    pub fn set_text(&mut self, text: impl Into<String>) {
        if !self.encrypted {
            self.text = Some(text.into());
        }
    }

    /// A plugin's extension data, by plugin id.
    pub fn ext(&self, plugin: &str) -> Option<&str> {
        self.ext
            .iter()
            .find(|(p, _)| p == plugin)
            .map(|(_, v)| v.as_str())
    }

    /// Only through `Ctx::set_ext`, which knows which plugin is asking. Past the plugin's own
    /// 2 KiB it is `TooBig` (the plugin's fault: a strike); past the message's 16 KiB with
    /// what other plugins set it is `Full` (nobody's fault: no strike). Either way nothing is
    /// written.
    pub(crate) fn __set_ext(&mut self, plugin: &str, json: String) -> Result<(), Refused> {
        if json.len() > EXT_MAX_BYTES {
            return Err(Refused::TooBig);
        }
        let others: usize = self
            .ext
            .iter()
            .filter(|(p, _)| p != plugin)
            .map(|(_, v)| v.len())
            .sum();
        if others + json.len() > EXT_MAX_TOTAL {
            return Err(Refused::Full);
        }
        match self.ext.iter_mut().find(|(p, _)| p == plugin) {
            Some(slot) => slot.1 = json,
            None => self.ext.push((plugin.to_string(), json)),
        }
        Ok(())
    }

    #[doc(hidden)]
    pub fn __drop_ext(&mut self, _seal: &'static Seal, plugin: &str) {
        self.ext.retain(|(p, _)| p != plugin);
    }

    #[doc(hidden)]
    pub fn __ext_all(&self) -> &[(String, String)] {
        &self.ext
    }
}

/// An authorized edit. Before handlers can change only the new text. The
/// event contains the same edit after the core store has committed it.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct MessageEdit {
    id: i64,
    old: Option<String>,
    draft: MessageDraft,
}

impl MessageEdit {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, id: i64, old: Option<String>, draft: MessageDraft) -> Self {
        Self {
            id,
            old: if draft.encrypted() { None } else { old },
            draft,
        }
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn place(&self) -> &PlaceRef {
        self.draft.place()
    }

    pub fn author(&self) -> &AccountRef {
        self.draft.author()
    }

    pub fn old_text(&self) -> Option<&str> {
        self.old.as_deref()
    }

    pub fn text(&self) -> Option<&str> {
        self.draft.text()
    }

    pub fn encrypted(&self) -> bool {
        self.draft.encrypted()
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.draft.set_text(text);
    }

    pub(crate) fn same_edit(&self, other: &Self) -> bool {
        std::sync::Arc::ptr_eq(&self.draft.identity, &other.draft.identity)
            && self.id == other.id
            && self.old == other.old
    }

    #[doc(hidden)]
    pub fn __draft(&self, _seal: &'static Seal) -> &MessageDraft {
        &self.draft
    }
}

/// The member and canonical emoji of a reaction.add call. Only the host
/// constructs this metadata. No message body or attachment is needed.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reaction {
    identity: std::sync::Arc<()>,
    actor: AccountRef,
    emoji: String,
}

impl Reaction {
    pub fn actor(&self) -> &AccountRef {
        &self.actor
    }

    pub fn emoji(&self) -> &str {
        &self.emoji
    }
}

/// A stored message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct MessageDto {
    id: i64,
    place: PlaceRef,
    author: AccountRef,
    text: Option<String>,
    ext: Vec<(String, String)>,
    reaction: Option<Reaction>,
}

impl MessageDto {
    #[doc(hidden)]
    pub fn issue(
        _seal: &'static Seal,
        id: i64,
        place: PlaceRef,
        author: AccountRef,
        text: Option<String>,
        ext: Vec<(String, String)>,
    ) -> MessageDto {
        MessageDto {
            id,
            place,
            author,
            text,
            ext,
            reaction: None,
        }
    }

    #[doc(hidden)]
    pub fn issue_reaction(
        seal: &'static Seal,
        id: i64,
        place: PlaceRef,
        author: AccountRef,
        actor: AccountRef,
        emoji: String,
    ) -> Self {
        Self {
            reaction: Some(Reaction {
                identity: std::sync::Arc::new(()),
                actor,
                emoji,
            }),
            ..Self::issue(seal, id, place, author, None, Vec::new())
        }
    }

    /// Present only at reaction.add. The message's own author is unchanged.
    pub fn reaction(&self) -> Option<&Reaction> {
        self.reaction.as_ref()
    }

    pub(crate) fn same_reaction(&self, other: &Self) -> bool {
        match (&self.reaction, &other.reaction) {
            (Some(a), Some(b)) => std::sync::Arc::ptr_eq(&a.identity, &b.identity),
            (None, None) => self == other,
            _ => false,
        }
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn place(&self) -> &PlaceRef {
        &self.place
    }

    pub fn author(&self) -> &AccountRef {
        &self.author
    }

    pub fn text(&self) -> Option<&str> {
        self.text.as_deref()
    }

    /// Extension data a plugin set when the message was created (`x.<id>` in answers).
    pub fn ext(&self, plugin: &str) -> Option<&str> {
        self.ext
            .iter()
            .find(|(p, _)| p == plugin)
            .map(|(_, v)| v.as_str())
    }
}

/// An operation's JSON body (http.op@1), projected through the operation's documented
/// schema before any handler sees it: undocumented fields never reach a plugin.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct OpBody {
    call: u64,
    json: String,
}

impl OpBody {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, call: u64, json: String) -> OpBody {
        OpBody { call, json }
    }

    pub fn json(&self) -> &str {
        &self.json
    }

    /// Checked against the response schema again after the handler; undocumented fields are
    /// dropped.
    pub fn set_json(&mut self, json: impl Into<String>) {
        self.json = json.into();
    }

    #[doc(hidden)]
    pub fn __call(&self) -> u64 {
        self.call
    }
}

/// A server permission bit, in the layout roles store and server answers carry
/// (`my_perms.bits`). The values never change; a new permission takes the next free bit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
#[repr(i64)]
pub enum Perm {
    ManageChannels = 1,
    DeleteMessages = 2,
    Kick = 4,
    DeleteServer = 8,
    ManageAdmins = 16,
    MentionEveryone = 32,
    ViewAuditLog = 64,
    TimeoutMembers = 128,
    ManageWebhooks = 256,
    ManageReports = 512,
    MoveMembers = 1 << 10,
    ManageAutomations = 2048,
    ManageServer = 4096,
    ManageInvites = 8192,
    ManageRoles = 16384,
    AssignRoles = 32768,
    ManageProfiles = 65536,
    PinMessages = 1 << 29,
    BypassSlowmode = 1 << 30,
    ManageApps = 1 << 32,
    BanMembers = 1 << 33,
    CreateInvites = 1 << 34,
}

/// Server management bits as assigned by the shared role registry. A role
/// may hold other rights too, including rights everyone starts with.
pub const ALL_PERMS: i64 = 14_495_645_695;

impl Perm {
    pub fn bit(self) -> i64 {
        self as i64
    }
}

/// A capability perms.effective@1 may add in a server. Each is a right core checks on its own,
/// so adding one relaxes that one check and nothing else:
///
/// - `Pin`: add Pin messages before channel overrides and the send and timeout checks.
///
/// Nothing here lets anyone see more, send where they can't, delete others' messages,
/// moderate, ban, manage roles or administer: those rights have no `SafeBit`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum SafeBit {
    Pin,
}

impl SafeBit {
    /// Its name in `my_perms.caps`.
    pub fn name(self) -> &'static str {
        match self {
            SafeBit::Pin => "pin",
        }
    }

    #[doc(hidden)]
    pub fn all() -> &'static [SafeBit] {
        &[SafeBit::Pin]
    }
}

/// A member's rights in a server (perms.effective@1): their permission bits from their own
/// roles (never instance powers) and the capabilities plugins added. A handler can add
/// capabilities and nothing else; narrowing is gate.send@1's job.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct EffectivePerms {
    viewer: Caller,
    place: PlaceRef,
    bits: i64,
    caps: Vec<SafeBit>,
}

impl EffectivePerms {
    #[doc(hidden)]
    pub fn issue(
        _seal: &'static Seal,
        viewer: Caller,
        place: PlaceRef,
        bits: i64,
        caps: Vec<SafeBit>,
    ) -> EffectivePerms {
        let mut caps = caps;
        caps.sort();
        caps.dedup();
        EffectivePerms {
            viewer,
            place,
            bits,
            caps,
        }
    }

    pub fn viewer(&self) -> &Caller {
        &self.viewer
    }

    /// The server.
    pub fn place(&self) -> &PlaceRef {
        &self.place
    }

    pub fn has(&self, perm: Perm) -> bool {
        self.bits & perm.bit() != 0
    }

    pub fn can(&self, cap: SafeBit) -> bool {
        self.caps.contains(&cap)
    }

    pub fn add(&mut self, cap: SafeBit) {
        if !self.caps.contains(&cap) {
            self.caps.push(cap);
            self.caps.sort();
        }
    }

    pub fn bits(&self) -> i64 {
        self.bits
    }

    pub fn caps(&self) -> &[SafeBit] {
        &self.caps
    }
}

/// Who deleted a message. A site admin acting through instance powers runs no plugin point,
/// so it is never one of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DeletedBy {
    Author,
    Moderator,
    Automation,
}

/// message.deleted@1.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deleted {
    id: i64,
    place: PlaceRef,
    by: DeletedBy,
}

impl Deleted {
    #[doc(hidden)]
    pub fn issue(_seal: &'static Seal, id: i64, place: PlaceRef, by: DeletedBy) -> Deleted {
        Deleted { id, place, by }
    }

    pub fn id(&self) -> i64 {
        self.id
    }

    pub fn place(&self) -> &PlaceRef {
        &self.place
    }

    pub fn by(&self) -> DeletedBy {
        self.by
    }
}
