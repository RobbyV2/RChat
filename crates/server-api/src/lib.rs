#![forbid(unsafe_code)]
//! The typed interface for compiled-in server plugins.
//!
//! The only RChat crate a stable plugin depends on. It never depends on the server: the host
//! implements `Host` and drives the chains. Std only, so a plugin's build is fast and a
//! compile-fail fixture needs nothing from the registry.
//!
//! Every value a plugin is handed is built by the host with the process's `Seal` (no plugin
//! can make one up), an around handler on a store point can only pass on what `next` stored
//! (`Stored`, `Answer`), `OnFail::Refuse` lets a check fail closed, every use of a `Gated`
//! value checks that the host is polling its own call on this thread, after handlers keep
//! identities because every `After` point must say what they are, and engine plugins register
//! nothing but their engine.

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

#[cfg(any(doc, doctest))]
pub mod contracts;
pub mod dto;
#[cfg(any(feature = "lock", test))]
pub mod lock;
pub mod points;
pub mod seal;

pub use dto::{
    ALL_PERMS, AccountRef, Caller, ChannelCreated, ChannelDeleted, ChannelDraft, Deleted,
    DeletedBy, DomainId, EffectivePerms, MessageDraft, MessageDto, MessageEdit, OpBody, Perm,
    PlaceRef, Reaction, Refused, SafeBit, SettingChanged, SettingScope,
};
pub use seal::{Gated, Grant, Seal, Stored};

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiVersion {
    pub major: u32,
    pub minor: u32,
}

pub const API: ApiVersion = ApiVersion { major: 1, minor: 0 };

/// A named, versioned place in the server where plugins hook in.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a hook point of this server",
    note = "it was removed or never existed; `rchat-server-plugins check` names what replaced it"
)]
pub trait Point: 'static {
    const ID: &'static str;
    const MAJOR: u32;
    const DEADLINE: Duration;
    type Input: Send + 'static;
    type Output: Send + 'static;

    /// What a before handler handed on must still be within the point's bounds (for
    /// message.create@1: each plugin's extension data at most 2 KiB).
    fn input_ok(_input: &Self::Input) -> bool {
        true
    }

    /// A handler may only return an input it was entitled to change.
    fn permits_input(_before: &Self::Input, after: &Self::Input, _plugin: &str) -> bool {
        Self::input_ok(after)
    }
}

#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `before` handlers",
    note = "the kinds each point takes are listed in docs/server-plugins/points.md"
)]
pub trait Before: Point {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `after` handlers",
    note = "the kinds each point takes are listed in docs/server-plugins/points.md"
)]
pub trait After: Point {
    /// After handlers return the host's value, changed only through its setters. Fields with
    /// no setter (ids, places, authors, the call an `OpBody` belongs to) must be what the host
    /// built; a value kept from another call fails this and the handler counts as failed.
    /// Required: a point that takes `after` and forgets it doesn't build.
    fn same_identity(before: &Self::Output, after: &Self::Output) -> bool;
}

#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `around` handlers",
    note = "the kinds each point takes are listed in docs/server-plugins/points.md"
)]
pub trait Around: Point {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `replace` handlers",
    note = "the kinds each point takes are listed in docs/server-plugins/points.md"
)]
pub trait Replace: Point {}

#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `event` handlers",
    note = "the kinds each point takes are listed in docs/server-plugins/points.md"
)]
pub trait Event: Point {}

/// Points whose around handlers may answer with a value of their own (a cache in front of a
/// read). Store points don't have it: their arounds pass on what `next` stored, or refuse.
#[diagnostic::on_unimplemented(
    message = "`{Self}` lets an around pass on what `next` stored, or refuse; it can't answer itself",
    note = "store points answer only with `next`'s result: `Ok(Answer::pass(next.run(input).await?))`"
)]
pub trait AnswerSelf: Point {}

/// An access check that can only take away: the answer for each subject is `Allow` (no
/// objection), `Deny` or `Hide`. There is no value that grants.
#[diagnostic::on_unimplemented(
    message = "`{Self}` takes no `narrow` handlers",
    note = "only the gate.* points narrow access"
)]
pub trait Narrow: Point<Output = Vec<Narrowing>> {
    type Subject: Clone + Send + Sync + 'static;
}

#[derive(Clone, Debug)]
pub struct NarrowAsk<S> {
    pub viewer: Caller,
    pub subjects: Vec<S>,
}

/// On gate.view@1 `Deny` means the same as `Hide`: a place one may not view doesn't exist
/// for them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Narrowing {
    Allow,
    Deny,
    Hide,
}

impl Narrowing {
    /// The stricter of two answers: `Hide` over `Deny` over `Allow`.
    pub fn and(self, other: Narrowing) -> Narrowing {
        self.max(other)
    }
}

/// What a failed handler (panic, CPU overrun, late, a wrong answer) answers.
/// - `Deny`: narrow only, and its default: the subjects answer `Deny`.
/// - `Allow`: no objection (narrow), or the input passes unchanged (before, the default).
/// - `Refuse`: before only: the call is refused with the host's "isn't answering" refusal.
///
/// A plugin with a `Deny` narrow or a `Refuse` before fails closed, and never turns itself
/// off: its failures raise an alert and the admin turns it off by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnFail {
    Deny,
    Allow,
    Refuse,
}

/// What a `before` handler returns.
pub enum Step<T> {
    Go(T),
    Refuse(Refusal),
}

/// A refusal a plugin gives. The host turns it into an API error of reason kind `rule`; it
/// can never produce the gate's uniform denials, which only the host makes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    status: u16,
    message: String,
}

impl Refusal {
    /// 400 with the plugin's message.
    pub fn rule(message: impl Into<String>) -> Refusal {
        Refusal {
            status: 400,
            message: message.into(),
        }
    }

    /// 409, for "someone else has it".
    pub fn conflict(message: impl Into<String>) -> Refusal {
        Refusal {
            status: 409,
            message: message.into(),
        }
    }

    /// What the caller asked for doesn't exist (an item id the plugin has no row for). The
    /// host answers it exactly as an unknown path, as it answers a place the caller can't see
    /// and an off plugin's route, so the three look the same.
    pub fn not_found() -> Refusal {
        Refusal {
            status: 404,
            message: String::new(),
        }
    }

    pub fn status(&self) -> u16 {
        self.status
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

/// The inner chain an `around` handler wraps. The host runs it at most once and hands back
/// what it stored as a `Stored` that only this call can produce.
type RunOnce<P> = Box<
    dyn FnOnce(<P as Point>::Input) -> BoxFut<Result<Stored<<P as Point>::Output>, Refusal>> + Send,
>;

pub struct Next<P: Point> {
    run: RunOnce<P>,
}

impl<P: Point> Next<P> {
    #[doc(hidden)]
    pub fn __new(
        _seal: &'static Seal,
        run: impl FnOnce(P::Input) -> BoxFut<Result<Stored<P::Output>, Refusal>> + Send + 'static,
    ) -> Next<P> {
        Next { run: Box::new(run) }
    }

    pub fn run(self, input: P::Input) -> BoxFut<Result<Stored<P::Output>, Refusal>> {
        (self.run)(input)
    }
}

/// What an around handler answers: what `next` stored, or (only on `AnswerSelf` points) a
/// value of its own.
pub struct Answer<P: Point>(Ans<P::Output>);

enum Ans<O> {
    Pass(Stored<O>),
    Own(O),
}

/// The host's view of an `Answer`.
pub enum Answered<O> {
    Pass(Stored<O>),
    Own(O),
}

impl<P: Point> Answer<P> {
    pub fn pass(stored: Stored<P::Output>) -> Answer<P> {
        Answer(Ans::Pass(stored))
    }

    pub fn own(value: P::Output) -> Answer<P>
    where
        P: AnswerSelf,
    {
        Answer(Ans::Own(value))
    }

    #[doc(hidden)]
    pub fn __into(self) -> Answered<P::Output> {
        match self.0 {
            Ans::Pass(s) => Answered::Pass(s),
            Ans::Own(o) => Answered::Own(o),
        }
    }
}

impl<P: Point> From<Stored<P::Output>> for Answer<P> {
    fn from(stored: Stored<P::Output>) -> Answer<P> {
        Answer::pass(stored)
    }
}

/// What the host gives every handler: the plugin's own view of the server. Only the host can
/// make one (it needs the seal), so a plugin can't act under another plugin's id.
#[derive(Clone)]
pub struct Ctx {
    plugin: &'static str,
    host: Arc<dyn Host>,
    request: Option<(u64, Caller)>,
}

impl Ctx {
    #[doc(hidden)]
    pub fn __new(_seal: &'static Seal, plugin: &'static str, host: Arc<dyn Host>) -> Ctx {
        Ctx {
            plugin,
            host,
            request: None,
        }
    }

    #[doc(hidden)]
    pub fn __for_call(mut self, _seal: &'static Seal, call: u64, viewer: Option<&Caller>) -> Self {
        self.request = viewer.map(|v| (call, v.clone()));
        self
    }

    fn viewer(&self) -> Option<&Caller> {
        let (call, viewer) = self.request.as_ref()?;
        (seal::polled() == Some(*call)).then_some(viewer)
    }

    /// The resolved domain of this request, only during its own handler polls.
    pub fn domain(&self) -> Option<DomainId> {
        self.viewer().map(Caller::domain)
    }

    pub fn plugin(&self) -> &'static str {
        self.plugin
    }

    /// One of this plugin's own controls; never another plugin's or core's.
    pub fn setting(&self, key: &str) -> Option<String> {
        if self.request.is_some() && self.viewer().is_none() {
            return None;
        }
        self.host.setting(self.plugin, key)
    }

    /// The current account's option on this domain, then the domain's value,
    /// then the site default. Another domain or an expired context gets none.
    pub fn domain_setting(&self, domain: DomainId, key: &str) -> Option<String> {
        let viewer = self.viewer().filter(|viewer| viewer.domain() == domain)?;
        self.host.request_setting(self.plugin, viewer, key)
    }

    /// A per-server setting of this plugin.
    pub fn server_setting(&self, server: &str, key: &str) -> Option<String> {
        self.host.server_setting(self.plugin, server, key)
    }

    /// Checks a `Gated` value's binding; a use outside its call is struck.
    fn bound<T>(&self, gated: &Gated<T>, what: &str) -> Result<(), Refused> {
        gated.bound().inspect_err(|e| {
            if *e == Refused::OtherCall {
                self.host.misused(self.plugin, what)
            }
        })
    }

    /// Messages of a channel the caller passed the gate for, only inside the call that issued
    /// `channel` (`None` elsewhere, and a strike when used from another call or a task of the
    /// plugin's own), and only while its viewer can still see the channel: the host checks the
    /// gate and the narrow chain again on every read.
    pub async fn recent_messages(
        &self,
        channel: &Gated<PlaceRef>,
        limit: usize,
    ) -> Option<Vec<MessageDto>> {
        self.bound(channel, "gated.read").ok()?;
        let mut read = self.host.recent_messages(
            self.plugin,
            channel.viewer().clone(),
            channel.value().clone(),
            limit.min(50),
        );
        std::future::poll_fn(|cx| {
            if self.bound(channel, "gated.read").is_err() {
                return std::task::Poll::Ready(None);
            }
            read.as_mut().poll(cx)
        })
        .await
    }

    /// Sends this plugin's own event `x.<id>.<name>` to the connections that may see `place`,
    /// inside the call that issued it. At most 16 KiB, every array at most 50 long.
    pub fn emit(&self, place: &Gated<PlaceRef>, name: &str, payload: &str) -> Result<(), Refused> {
        self.bound(place, "emit")?;
        self.host.emit(
            self.plugin,
            place.viewer().clone(),
            place.value().clone(),
            name,
            payload,
        )
    }

    /// Sends a message as the caller, with exactly the caller's rights, through the gate
    /// inside the call that issued `place`.
    pub fn act_send(
        &self,
        place: &Gated<PlaceRef>,
        text: &str,
    ) -> BoxFut<Result<MessageDto, Refused>> {
        let ctx = self.clone();
        let place = place.clone();
        let text = text.to_owned();
        Box::pin(async move {
            ctx.bound(&place, "act")?;
            let mut send = ctx.host.act_send(
                ctx.plugin,
                place.viewer().clone(),
                place.value().clone(),
                text,
            );
            std::future::poll_fn(|cx| {
                if let Err(denied) = ctx.bound(&place, "act") {
                    return std::task::Poll::Ready(Err(denied));
                }
                send.as_mut().poll(cx)
            })
            .await
        })
    }

    /// The plugin's narrow answers may have changed for `server` (its own data changed):
    /// cached answers and open connections are checked again. Changes the host knows about
    /// (the plugin's switch, controls and per-server settings) need no call.
    pub fn access_changed(&self, server: &str) {
        self.host.access_changed(self.plugin, server)
    }

    /// This plugin's stable key for an account: an HMAC of the account's id under a key of
    /// this plugin's own. A username can be registered again after its account is deleted;
    /// the key can't. It reveals no creation order, and differs between plugins.
    pub fn account_key(&self, account: &AccountRef) -> String {
        self.host.account_key(self.plugin, account)
    }

    /// Sets this plugin's extension data (`x.<id>`) on a message about to be stored. JSON
    /// text, at most 2 KiB per plugin (`TooBig`, a strike) and 16 KiB per message with what
    /// other plugins set (`Full`, no strike); carried in message answers over REST and WS.
    pub fn set_ext(
        &self,
        draft: &mut MessageDraft,
        json: impl Into<String>,
    ) -> Result<(), Refused> {
        let set = draft.__set_ext(self.plugin, json.into());
        if set == Err(Refused::TooBig) {
            self.host.misused(self.plugin, "message.create");
        }
        set
    }
}

/// The host side, implemented by the server. Object safe.
pub trait Host: Send + Sync + 'static {
    fn setting(&self, plugin: &str, key: &str) -> Option<String>;
    fn domain_setting(&self, plugin: &str, domain: DomainId, key: &str) -> Option<String>;
    /// Called only for the host-bound viewer. Hosts without account overrides
    /// can keep implementing domain_setting alone.
    fn request_setting(&self, plugin: &str, viewer: &Caller, key: &str) -> Option<String> {
        self.domain_setting(plugin, viewer.domain(), key)
    }
    fn server_setting(&self, plugin: &str, server: &str, key: &str) -> Option<String>;
    fn recent_messages(
        &self,
        plugin: &'static str,
        viewer: Caller,
        channel: PlaceRef,
        limit: usize,
    ) -> BoxFut<Option<Vec<MessageDto>>>;
    fn emit(
        &self,
        plugin: &'static str,
        viewer: Caller,
        place: PlaceRef,
        name: &str,
        payload: &str,
    ) -> Result<(), Refused>;
    fn act_send(
        &self,
        plugin: &'static str,
        viewer: Caller,
        place: PlaceRef,
        text: String,
    ) -> BoxFut<Result<MessageDto, Refused>>;
    fn access_changed(&self, plugin: &str, server: &str);
    fn account_key(&self, plugin: &str, account: &AccountRef) -> String;
    /// A plugin used something it may not (a `Gated` value outside its call, too much
    /// extension data): a strike.
    fn misused(&self, plugin: &str, what: &str);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Before,
    After,
    Around,
    Replace,
    Event,
    Narrow,
    Provide,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Before => "before",
            Kind::After => "after",
            Kind::Around => "around",
            Kind::Replace => "replace",
            Kind::Event => "event",
            Kind::Narrow => "narrow",
            Kind::Provide => "provide",
        }
    }
}

pub type BeforeFn<P> =
    Arc<dyn Fn(Ctx, <P as Point>::Input) -> BoxFut<Step<<P as Point>::Input>> + Send + Sync>;
pub type AroundFn<P> = Arc<
    dyn Fn(Ctx, <P as Point>::Input, Next<P>) -> BoxFut<Result<Answer<P>, Refusal>> + Send + Sync,
>;
pub type ReplaceFn<P> = Arc<
    dyn Fn(Ctx, <P as Point>::Input) -> BoxFut<Result<<P as Point>::Output, Refusal>> + Send + Sync,
>;
pub type AfterFn<P> =
    Arc<dyn Fn(Ctx, <P as Point>::Output) -> BoxFut<<P as Point>::Output> + Send + Sync>;

/// An after handler with its point's identity check, taken when it was registered (the
/// registrar knows `P: After`, so the chain needn't).
pub struct AfterHook<P: Point> {
    pub f: AfterFn<P>,
    pub same_identity: fn(&P::Output, &P::Output) -> bool,
}

impl<P: Point> Clone for AfterHook<P> {
    fn clone(&self) -> Self {
        AfterHook {
            f: self.f.clone(),
            same_identity: self.same_identity,
        }
    }
}
pub type EventFn<P> = Arc<dyn Fn(Ctx, Arc<<P as Point>::Output>) -> BoxFut<()> + Send + Sync>;
pub type NarrowFn<S> = Arc<dyn Fn(Ctx, NarrowAsk<S>) -> BoxFut<Vec<Narrowing>> + Send + Sync>;

/// One handler as registered. The host downcasts `handler` by the point's id and kind.
pub struct Entry {
    pub plugin: &'static str,
    pub marker: std::any::TypeId,
    pub point: &'static str,
    pub major: u32,
    pub kind: Kind,
    pub priority: i8,
    pub on_fail: OnFail,
    pub handler: Box<dyn Any + Send + Sync>,
}

impl Entry {
    pub fn label(&self) -> String {
        format!("{}@{}", self.point, self.major)
    }
}

// Plugins can write generic helpers over Point, but registration requires a
// marker declared in this crate. Repeating an ID cannot create a new handler.
mod declared {
    pub trait Marker {}
}

/// What a plugin's `register` gets.
pub struct Registrar {
    plugin: &'static str,
    entries: Vec<Entry>,
    widens: Vec<SafeBit>,
}

/// A registered handler, to set its priority (-100 to 100) and what a failure answers.
pub struct Hook<'a>(&'a mut Entry);

impl Hook<'_> {
    pub fn priority(self, p: i8) -> Self {
        self.0.priority = p;
        self
    }

    pub fn on_fail(self, f: OnFail) -> Self {
        self.0.on_fail = f;
        self
    }
}

// The closure that constructs a handler future is plugin code too. Invoke it
// only on the first poll, inside the host's panic guard, clock and call scope.
macro_rules! deferred {
    ($handler:ident, $($arg:ident),+) => {{
        let handler = Arc::new($handler);
        Arc::new(move |$($arg),+| {
            let handler = handler.clone();
            Box::pin(async move { handler($($arg),+).await })
        })
    }};
}

impl Registrar {
    #[doc(hidden)]
    pub fn __new(_seal: &'static Seal, plugin: &'static str) -> Registrar {
        Registrar {
            plugin,
            entries: Vec::new(),
            widens: Vec::new(),
        }
    }

    #[doc(hidden)]
    pub fn __entries(self, _seal: &'static Seal) -> Vec<Entry> {
        self.entries
    }

    #[doc(hidden)]
    pub fn __widens(&self, _seal: &'static Seal) -> Vec<SafeBit> {
        self.widens.clone()
    }

    /// The capabilities this plugin's perms.effective@1 handlers may add. Server settings show
    /// them before an owner turns the plugin on there; adding any other is a failure.
    pub fn widens(&mut self, caps: &[SafeBit]) {
        for c in caps {
            if !self.widens.contains(c) {
                self.widens.push(*c);
            }
        }
        self.widens.sort();
    }

    /// apps.engine@1: this plugin is an Apps engine; `manifest` is its `engine.json`. An engine plugin registers only this, its `EngineServer`, controls and
    /// secrets (the start refuses anything else).
    pub fn provide_engine(&mut self, manifest: &'static str) -> Hook<'_> {
        self.push::<points::apps::Engine1>(Kind::Provide, Box::new(manifest))
    }

    fn push<P: Point + declared::Marker>(
        &mut self,
        kind: Kind,
        handler: Box<dyn Any + Send + Sync>,
    ) -> Hook<'_> {
        let on_fail = match kind {
            Kind::Narrow => OnFail::Deny,
            Kind::Before
            | Kind::After
            | Kind::Around
            | Kind::Replace
            | Kind::Event
            | Kind::Provide => OnFail::Allow,
        };
        self.entries.push(Entry {
            plugin: self.plugin,
            point: P::ID,
            marker: std::any::TypeId::of::<P>(),
            major: P::MAJOR,
            kind,
            priority: 0,
            on_fail,
            handler,
        });
        Hook(self.entries.last_mut().expect("just pushed"))
    }

    pub fn before<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: Before + declared::Marker,
        F: Fn(Ctx, P::Input) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Step<P::Input>> + Send + 'static,
    {
        let f: BeforeFn<P> = deferred!(f, c, i);
        self.push::<P>(Kind::Before, Box::new(f))
    }

    pub fn around<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: Around + declared::Marker,
        F: Fn(Ctx, P::Input, Next<P>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<Answer<P>, Refusal>> + Send + 'static,
    {
        let f: AroundFn<P> = deferred!(f, c, i, n);
        self.push::<P>(Kind::Around, Box::new(f))
    }

    pub fn replace<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: Replace + declared::Marker,
        F: Fn(Ctx, P::Input) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<P::Output, Refusal>> + Send + 'static,
    {
        let f: ReplaceFn<P> = deferred!(f, c, i);
        self.push::<P>(Kind::Replace, Box::new(f))
    }

    pub fn after<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: After + declared::Marker,
        F: Fn(Ctx, P::Output) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = P::Output> + Send + 'static,
    {
        let f: AfterFn<P> = deferred!(f, c, o);
        let hook = AfterHook::<P> {
            f,
            same_identity: <P as After>::same_identity,
        };
        self.push::<P>(Kind::After, Box::new(hook))
    }

    pub fn event<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: Event + declared::Marker,
        P::Output: Sync,
        F: Fn(Ctx, Arc<P::Output>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let f: EventFn<P> = deferred!(f, c, o);
        self.push::<P>(Kind::Event, Box::new(f))
    }

    pub fn narrow<P, F, Fut>(&mut self, f: F) -> Hook<'_>
    where
        P: Narrow + declared::Marker,
        F: Fn(Ctx, NarrowAsk<P::Subject>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Vec<Narrowing>> + Send + 'static,
    {
        let f: NarrowFn<P::Subject> = deferred!(f, c, a);
        self.push::<P>(Kind::Narrow, Box::new(f))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PluginKind {
    Feature,
    Engine,
}

#[derive(Clone, Debug)]
pub struct About {
    pub name: &'static str,
    pub description: &'static str,
    pub kind: PluginKind,
}

impl About {
    pub fn feature(name: &'static str, description: &'static str) -> About {
        About {
            name,
            description,
            kind: PluginKind::Feature,
        }
    }

    pub fn engine(name: &'static str, description: &'static str) -> About {
        About {
            name,
            description,
            kind: PluginKind::Engine,
        }
    }
}

#[derive(Debug)]
pub struct Setup(pub String);

pub trait Plugin: Send + Sync + 'static {
    fn about(&self) -> About;
    fn register(&self, r: &mut Registrar) -> Result<(), Setup>;
}

/// What `plugin!` records next to the plugin, read by the generated set.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub id: &'static str,
    pub version: &'static str,
    pub api: ApiVersion,
}

/// `rchat_server_api::plugin!(Type, "id");` at the end of a plugin crate.
#[macro_export]
macro_rules! plugin {
    ($value:expr, $id:literal) => {
        pub static PLUGIN: &dyn $crate::Plugin = &$value;
        pub const META: $crate::Meta = $crate::Meta {
            id: $id,
            version: env!("CARGO_PKG_VERSION"),
            api: $crate::API,
        };
    };
}

pub mod prelude {
    pub use crate::{
        About, Answer, ChannelCreated, ChannelDeleted, ChannelDraft, Ctx, Gated, MessageDraft,
        MessageDto, MessageEdit, Narrowing, OnFail, PlaceRef, Plugin, Refusal, Refused, Registrar,
        SafeBit, SettingChanged, SettingScope, Setup, Step, Stored,
    };
}
