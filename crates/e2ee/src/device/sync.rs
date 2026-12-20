//! Keeps a device's encryption groups in step with the delivery service: it reads each group's
//! handshake log in order, joins from Welcomes, answers create and commit requests, joins again
//! when a group can't be read, renews its own keys on schedule and keeps its KeyPackage stock
//! up. Steps on one group run one after another.

use std::cell::RefCell;
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;

use super::api::{self, Directory, GroupView};
use super::core::{Core, Done, Fail};
use super::groups::{MemberLeaf, OwnCommit, StageOut};
use super::host::{Host, Net, NetError};
use super::policy::{Holds, PolicyCtx, PolicyLeaf, Rule, TrustView, Verdict, check_leaves};
use crate::client::Staged;
use crate::codec::{self, Audience, Kind, RChatGroup};

pub const SYNC_TRIES: u32 = 5;
pub const ROTATE_SECS: u64 = 7 * 86_400;
pub const LAST_RESORT_SECS: u64 = 14 * 86_400;
const PAGE: usize = 50;
const UPLOAD_MAX: u32 = 32;
const DECRYPT_FAILURES: u32 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupState {
    Live,
    Waiting,
    Paused,
    Resyncing,
    CatchingUp,
}

/// What the page shows of a group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroupStatus {
    pub epoch: u64,
    pub state: GroupState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub done: usize,
    pub total: usize,
}

/// What the sync tells the page as it goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    Status {
        gid: String,
        status: Option<GroupStatus>,
    },
    Progress(Option<Progress>),
    Holds {
        gid: String,
        holds: Holds,
    },
    /// The encrypted group of a DM, as the sync learns it.
    Dm {
        dm: i64,
        gid: String,
    },
    /// The device joined `gid` again past epochs it never read: fill them from elsewhere.
    Gap {
        gid: String,
    },
}

/// The instance's facts the sync reads: its host as groups are bound to it (lowercase), the
/// delivery service's key and the compliance key (base64url), and its limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Site {
    pub host: String,
    pub ds_key: Option<String>,
    pub compliance_key: Option<String>,
    pub catchup_max_mib: u64,
    pub keypackages_per_device: u32,
    pub keypackage_days: u32,
}

/// What the page gives the sync beyond the device: the instance's facts, what this device
/// trusts, the scheduler, and where the sync's news goes.
pub trait Hooks {
    type Trust: TrustView;
    fn site(&self) -> Site;
    /// Reads the instance's facts again: its delivery key appears once encryption is first used.
    fn refresh_site(&self) -> impl Future<Output = ()>;
    fn trust(&self) -> &Self::Trust;
    /// An account's directory entry as the sync read it.
    fn saw_directory(&self, username: &str, dir: &Directory) -> impl Future<Output = ()>;
    fn emit(&self, event: Event);
    /// A wait the scheduler ends.
    fn wait(&self, ms: u64) -> impl Future<Output = ()>;
    /// A number in `0..1`.
    fn random(&self) -> f64;
}

/// This device as the sync names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Me {
    pub username: String,
    pub device: String,
    /// base64url
    pub signature_pub: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Tracked {
    epoch: u64,
    after: u64,
    at: u64,
    own_at: Option<u64>,
    state: GroupState,
    failures: u32,
    /// When, in a random spot of the hour after its keys turn a week old, this device renews
    /// them.
    offset: u64,
    /// When the sync first took the group up, for groups equally recent.
    seq: u64,
}

#[derive(Default)]
struct State {
    groups: HashMap<String, Tracked>,
    views: HashMap<String, GroupView>,
    dms: HashMap<i64, String>,
    dirs: HashMap<String, Option<Directory>>,
    stopped: bool,
    taken: u64,
}

/// Why a step left the group to be joined again.
enum Step {
    OutOfSync,
    Fail(Fail),
}

impl From<Fail> for Step {
    fn from(f: Fail) -> Step {
        Step::Fail(f)
    }
}

impl From<NetError> for Step {
    fn from(e: NetError) -> Step {
        Step::Fail(e.into())
    }
}

fn audience_of(name: &str) -> Option<Audience> {
    match name {
        "dm" => Some(Audience::Dm),
        "everyone" => Some(Audience::Everyone),
        "viewset" => Some(Audience::Viewset),
        _ => None,
    }
}

fn policy_leaf(
    index: Option<u32>,
    kind: Kind,
    username: &str,
    device: &str,
    key: &[u8],
) -> PolicyLeaf {
    PolicyLeaf {
        leaf: index,
        kind,
        username: username.to_owned(),
        device: device.to_owned(),
        signature_pub: codec::b64u(key),
        changed_key: false,
    }
}

fn leaf_of(l: &MemberLeaf) -> PolicyLeaf {
    policy_leaf(
        Some(l.index),
        l.kind,
        &l.username,
        &l.device_id,
        &l.signature_pub,
    )
}

/// The leaves a commit brings or changes, as the policy reads them.
pub fn changed_leaves(staged: &Staged, before: &[MemberLeaf]) -> Vec<PolicyLeaf> {
    let mut out: Vec<PolicyLeaf> = staged
        .added
        .iter()
        .map(|h| {
            policy_leaf(
                None,
                h.identity.kind,
                &h.identity.username,
                &h.identity.device_id,
                &h.signature_pub,
            )
        })
        .collect();
    for u in &staged.updated {
        let leaf = policy_leaf(
            Some(u.index),
            u.identity.kind,
            &u.identity.username,
            &u.identity.device_id,
            &u.signature_pub,
        );
        match before.iter().find(|l| l.index == u.index) {
            None => out.push(leaf),
            Some(old)
                if old.kind != u.identity.kind
                    || old.username != u.identity.username
                    || old.device_id != u.identity.device_id
                    || old.signature_pub != u.signature_pub =>
            {
                out.push(PolicyLeaf {
                    changed_key: staged.committer.is_some(),
                    ..leaf
                });
            }
            Some(_) => {}
        }
    }
    out
}

pub struct Sync<H: Host, K: Hooks> {
    core: Rc<Core<H>>,
    hooks: K,
    me: Me,
    st: RefCell<State>,
}

impl<H: Host, K: Hooks> Sync<H, K> {
    pub fn new(core: Rc<Core<H>>, hooks: K, me: Me) -> Sync<H, K> {
        Sync {
            core,
            hooks,
            me,
            st: RefCell::new(State::default()),
        }
    }

    pub fn hooks(&self) -> &K {
        &self.hooks
    }

    pub fn core(&self) -> &Core<H> {
        &self.core
    }

    pub fn me(&self) -> &Me {
        &self.me
    }

    fn net(&self) -> &H::Net {
        self.core.host().net()
    }

    fn secs(&self) -> u64 {
        self.core.host().now_ms() / 1000
    }

    fn status_now(&self, gid: &str) {
        let status = self.status(gid);
        self.hooks.emit(Event::Status {
            gid: gid.to_owned(),
            status,
        });
    }

    fn track(&self, gid: &str, epoch: u64, after: u64, at: u64, own_at: Option<u64>) {
        let had = self.tracked(gid);
        let offset = had.map_or_else(|| (self.hooks.random() * 3_600.0) as u64, |g| g.offset);
        {
            let mut st = self.st.borrow_mut();
            st.taken += 1;
            let seq = had.map_or(st.taken, |g| g.seq);
            st.groups.insert(
                gid.to_owned(),
                Tracked {
                    epoch,
                    after,
                    at,
                    own_at,
                    state: match had.map(|g| g.state) {
                        Some(GroupState::Paused) => GroupState::Paused,
                        _ => GroupState::Live,
                    },
                    failures: 0,
                    offset,
                    seq,
                },
            );
        }
        self.status_now(gid);
    }

    fn set_state(&self, gid: &str, state: GroupState) {
        let changed = {
            let mut st = self.st.borrow_mut();
            match st.groups.get_mut(gid) {
                Some(g) if g.state != state => {
                    g.state = state;
                    true
                }
                _ => false,
            }
        };
        if changed {
            self.status_now(gid);
        }
    }

    fn update(&self, gid: &str, f: impl FnOnce(&mut Tracked)) {
        if let Some(g) = self.st.borrow_mut().groups.get_mut(gid) {
            f(g);
        }
        self.status_now(gid);
    }

    // Notes the last handshake read, without news for the page.
    fn read_up_to(&self, gid: &str, id: u64) {
        if let Some(g) = self.st.borrow_mut().groups.get_mut(gid) {
            g.after = id;
        }
    }

    fn tracked(&self, gid: &str) -> Option<Tracked> {
        self.st.borrow().groups.get(gid).copied()
    }

    fn forget(&self, gid: &str) {
        {
            let mut st = self.st.borrow_mut();
            st.groups.remove(gid);
            st.views.remove(gid);
            st.dms.retain(|_, g| g != gid);
        }
        self.hooks.emit(Event::Status {
            gid: gid.to_owned(),
            status: None,
        });
    }

    async fn view_of(&self, gid: &str, fresh: bool) -> Done<GroupView> {
        if !fresh && let Some(v) = self.st.borrow().views.get(gid).cloned() {
            return Ok(v);
        }
        let v = self.net().group(gid).await?;
        self.st.borrow_mut().views.insert(gid.to_owned(), v.clone());
        if let Some(dm) = v.dm_id {
            self.st.borrow_mut().dms.insert(dm, gid.to_owned());
            self.hooks.emit(Event::Dm {
                dm,
                gid: gid.to_owned(),
            });
        }
        Ok(v)
    }

    async fn directory(&self, username: String) -> Option<Directory> {
        if let Some(d) = self.st.borrow().dirs.get(&username).cloned() {
            return d;
        }
        let found = self.net().directory(&username).await.ok();
        if let Some(dir) = &found
            && username != self.me.username
        {
            self.hooks.saw_directory(&username, dir).await;
        }
        self.st.borrow_mut().dirs.insert(username, found.clone());
        found
    }

    // The site with the delivery service's key, read again when the one held is missing or not
    // of the profile's suite (a copy of the instance's document from before its keys changed).
    async fn site_with_key(&self) -> Site {
        let site = self.hooks.site();
        if !site
            .ds_key
            .as_deref()
            .is_some_and(super::core::profile_key_text)
        {
            self.hooks.refresh_site().await;
        }
        self.hooks.site()
    }

    async fn report(&self, gid: &str, kind: &str, epoch: u64, detail: Option<String>) {
        let body = api::ProblemReq {
            kind: kind.to_owned(),
            epoch,
            detail,
        };
        let _ = self.net().problem(gid, &body).await;
    }

    // The binding a joined group must carry: this instance, the group's space, generation and
    // audience, and the delivery service as its only external sender.
    fn binding_holds(site: &Site, v: &GroupView, ext: &RChatGroup, senders: &[Vec<u8>]) -> bool {
        let ds = site.ds_key.as_deref().and_then(codec::unb64u);
        ext.instance == site.host
            && codec::hex(&ext.space_id) == v.space_id
            && ext.generation == v.generation
            && audience_of(&v.audience) == Some(ext.audience)
            && ds.is_some_and(|ds| senders.len() == 1 && senders[0] == ds)
    }

    fn commit_leaves(&self, staged: &Staged, before: &[MemberLeaf]) -> Vec<PolicyLeaf> {
        let mut leaves = changed_leaves(staged, before);
        for member in before {
            if self.core.knows_application(&member.device_id)
                && !staged.removed.contains(&member.index)
                && !leaves.iter().any(|leaf| leaf.device == member.device_id)
            {
                leaves.push(leaf_of(member));
            }
        }
        leaves
    }

    async fn verdict(&self, gid: &str, leaves: &[PolicyLeaf]) -> Done<Verdict> {
        let v = self.view_of(gid, false).await?;
        let Ok((group, _)) = self.core.binding(gid).await else {
            return Ok(Verdict::Stop(Rule::Identity));
        };
        let dm = v.dm_id.map(|_| v.dm_users.clone());
        let ctx = PolicyCtx {
            gid,
            group: &group,
            dm_participants: dm.as_deref(),
            server_public_now: false,
            trust: self.hooks.trust(),
            self_username: &self.me.username,
            self_device: &self.me.device,
            self_key: &self.me.signature_pub,
        };
        Ok(check_leaves(&self.core, leaves, &ctx, |u| self.directory(u)).await)
    }

    async fn pause(&self, gid: &str, epoch: u64, rule: Rule) {
        self.set_state(gid, GroupState::Paused);
        self.report(gid, "policy", epoch, Some(format!("rule {}", rule as u8)))
            .await;
    }

    // Reads the group's log after the last handshake read, in order.
    async fn pull(&self, gid: &str) -> Result<(), Step> {
        let Some(g) = self.tracked(gid).filter(|g| g.state != GroupState::Paused) else {
            return Ok(());
        };
        let max = self.hooks.site().catchup_max_mib * 1024 * 1024;
        let mut read = 0u64;
        let (mut epoch, mut after) = (g.epoch, g.after);
        loop {
            let page = match self.net().handshakes(gid, after).await {
                Ok(page) => page,
                Err(NetError::Status(410)) => return Err(Step::OutOfSync),
                Err(e) => return Err(e.into()),
            };
            for h in &page {
                read += h.data.len() as u64;
                if read > max {
                    return Err(Step::OutOfSync);
                }
                if h.epoch < epoch {
                    after = h.id;
                    self.read_up_to(gid, h.id);
                    continue;
                }
                if h.epoch > epoch {
                    return Err(Step::OutOfSync);
                }
                let data = codec::unb64u(&h.data).ok_or(Step::OutOfSync)?;
                let out = self
                    .core
                    .stage(gid, &data)
                    .await
                    .map_err(|_| Step::OutOfSync)?;
                let (staged, leaves) = match out {
                    StageOut::Proposal { .. } => {
                        after = h.id;
                        self.read_up_to(gid, h.id);
                        continue;
                    }
                    StageOut::Commit { staged, leaves } => (staged, leaves),
                };
                match self
                    .verdict(gid, &self.commit_leaves(&staged, &leaves))
                    .await?
                {
                    Verdict::Stop(rule) => {
                        self.core.discard(gid).await?;
                        self.pause(gid, epoch, rule).await;
                        return Ok(());
                    }
                    Verdict::Ok(holds) => self.hooks.emit(Event::Holds {
                        gid: gid.to_owned(),
                        holds,
                    }),
                }
                let merged = self
                    .core
                    .merge(gid, h.created_at, h.id)
                    .await
                    .map_err(|_| Step::OutOfSync)?;
                epoch = merged;
                after = h.id;
                self.update(gid, |g| {
                    g.epoch = merged;
                    g.after = h.id;
                    g.at = h.created_at;
                    g.failures = 0;
                });
            }
            if page.len() < PAGE {
                return Ok(());
            }
        }
    }

    fn jitter(&self, attempt: u32) -> u64 {
        let base = (250u64 << attempt.min(16)).min(2_000) as f64;
        (base * (0.5 + self.hooks.random() / 2.0)) as u64
    }

    // Joins the group again with a commit of this device's own; `false` when the delivery
    // service no longer wants this device in it.
    async fn rejoin(&self, gid: &str) -> Done<bool> {
        self.set_state(gid, GroupState::Resyncing);
        for attempt in 0..SYNC_TRIES {
            let info = match self.net().group_info(gid, true).await {
                Ok(info) => info,
                Err(NetError::Status(404)) => {
                    self.core.drop_group(gid).await?;
                    self.forget(gid);
                    return Ok(false);
                }
                Err(e) => return Err(e.into()),
            };
            let (gi, tree) = match (codec::unb64u(&info.group_info), codec::unb64u(&info.tree)) {
                (Some(gi), Some(tree)) => (gi, tree),
                _ => return Err(Fail::Protocol(crate::Error::Message)),
            };
            let made = self.core.external_join(gid, &gi, &tree).await?;
            let body = api::ExternalReq {
                epoch: info.epoch,
                commit: codec::b64u(&made.commit),
                group_info: codec::b64u(&made.group_info),
            };
            let out = match self.net().external_commit(gid, &body).await {
                Ok(out) => out,
                Err(e) => {
                    self.core.discard(gid).await?;
                    match e.status() {
                        Some(404) => {
                            self.core.drop_group(gid).await?;
                            self.forget(gid);
                            return Ok(false);
                        }
                        Some(409) => {
                            self.hooks.wait(self.jitter(attempt)).await;
                            continue;
                        }
                        _ => {
                            self.set_state(gid, GroupState::Live);
                            return Err(e.into());
                        }
                    }
                }
            };
            let at = self.secs();
            let before = self.tracked(gid).map(|g| g.epoch);
            let epoch = self.core.confirm(gid, at, out.id).await?;
            self.track(gid, epoch, out.id, at, Some(at));
            if before.is_some_and(|b| b + 1 < epoch) {
                self.hooks.emit(Event::Gap {
                    gid: gid.to_owned(),
                });
            }
            let (ext, senders) = self.core.binding(gid).await?;
            let v = self.view_of(gid, true).await?;
            if !Self::binding_holds(&self.site_with_key().await, &v, &ext, &senders) {
                self.report(gid, "binding", epoch, None).await;
                self.core.drop_group(gid).await?;
                self.forget(gid);
                return Ok(false);
            }
            let leaves: Vec<PolicyLeaf> =
                self.core.members(gid).await?.iter().map(leaf_of).collect();
            match self.verdict(gid, &leaves).await? {
                Verdict::Stop(rule) => self.pause(gid, epoch, rule).await,
                Verdict::Ok(holds) => self.hooks.emit(Event::Holds {
                    gid: gid.to_owned(),
                    holds,
                }),
            }
            return Ok(true);
        }
        self.set_state(gid, GroupState::Live);
        Ok(true)
    }

    // Reads the log, and joins again when that fails.
    async fn catch_up_group(&self, gid: &str) -> Done<()> {
        match self.pull(gid).await {
            Ok(()) => Ok(()),
            Err(Step::Fail(f)) => Err(f),
            Err(Step::OutOfSync) => {
                let _ = self.core.discard(gid).await;
                self.rejoin(gid).await.map(|_| ())
            }
        }
    }

    async fn queued<T>(&self, gid: &str, step: impl Future<Output = T>) -> T {
        let _turn = self.core.turns().take(&format!("group {gid}")).await;
        step.await
    }

    // Joins every waiting Welcome, oldest first.
    async fn welcomes(&self) -> Done<()> {
        let list = self.net().welcomes().await?;
        for w in list {
            let gid = w.group_id.clone();
            self.queued(&gid, self.welcome(w)).await?;
        }
        Ok(())
    }

    async fn welcome(&self, w: api::Welcome) -> Done<()> {
        let gid = w.group_id.clone();
        if self.tracked(&gid).is_some_and(|g| g.epoch >= w.epoch) {
            self.net().delete_welcome(w.id).await?;
            return Ok(());
        }
        let v = self.view_of(&gid, true).await?;
        let joined = async {
            let tree = self.net().tree(&gid, w.epoch).await?;
            let data = codec::unb64u(&w.data).ok_or(Fail::Protocol(crate::Error::Message))?;
            self.core.join_welcome(&data, &tree).await
        };
        let joined = match joined.await {
            Ok(j) => j,
            Err(_) => {
                let _ = self.net().delete_welcome(w.id).await;
                self.rejoin(&gid).await?;
                return Ok(());
            }
        };
        let site = self.site_with_key().await;
        if joined.gid != gid
            || !Self::binding_holds(&site, &v, &joined.ext, &joined.external_senders)
        {
            // A group this device already kept stays as it was kept.
            match self.core.holds(&joined.gid).await? {
                true => self.core.restore_group(&joined.gid).await?,
                false => self.core.drop_group(&joined.gid).await?,
            }
            self.net().delete_welcome(w.id).await?;
            self.report(&gid, "binding", w.epoch, None).await;
            return Ok(());
        }
        let leaves: Vec<PolicyLeaf> = joined.leaves.iter().map(leaf_of).collect();
        let checked = self.verdict(&gid, &leaves).await?;
        let at = self.secs();
        let epoch = self.core.keep(&gid, at, 0).await?;
        self.track(&gid, epoch, 0, at, None);
        self.net().delete_welcome(w.id).await?;
        match checked {
            Verdict::Stop(rule) => self.pause(&gid, epoch, rule).await,
            Verdict::Ok(holds) => {
                self.hooks.emit(Event::Holds {
                    gid: gid.clone(),
                    holds,
                });
                self.catch_up_group(&gid).await?;
            }
        }
        Ok(())
    }

    // Commits `refs` at `epoch`, again after reading a newer log while that still applies.
    async fn commit_at(
        &self,
        gid: &str,
        epoch: u64,
        refs: &[String],
        path: bool,
        after: impl Fn(u64) -> u64,
    ) -> Done<bool> {
        for attempt in 0..SYNC_TRIES {
            let Some(g) = self
                .tracked(gid)
                .filter(|g| g.state == GroupState::Live && g.epoch == epoch)
            else {
                return Ok(false);
            };
            let Ok(made) = self.core.commit(gid, refs, path).await else {
                return Ok(false);
            };
            let OwnCommit {
                commit,
                group_info,
                welcome,
                staged,
            } = made;
            let before = self.core.members(gid).await?;
            match self
                .verdict(gid, &self.commit_leaves(&staged, &before))
                .await?
            {
                Verdict::Stop(rule) => {
                    self.core.discard(gid).await?;
                    self.report(gid, "policy", epoch, Some(format!("rule {}", rule as u8)))
                        .await;
                    return Ok(false);
                }
                Verdict::Ok(holds) => self.hooks.emit(Event::Holds {
                    gid: gid.to_owned(),
                    holds,
                }),
            }
            let body = api::CommitReq {
                epoch,
                after: after(g.after),
                refs: refs.to_vec(),
                commit: codec::b64u(&commit),
                group_info: codec::b64u(&group_info),
                welcome: welcome.map(|w| codec::b64u(&w)),
            };
            let out = match self.net().commit(gid, &body).await {
                Ok(out) => out,
                Err(e) => {
                    self.core.discard(gid).await?;
                    if e.status() != Some(409) {
                        return Ok(false);
                    }
                    self.catch_up_group(gid).await?;
                    self.hooks.wait(self.jitter(attempt)).await;
                    continue;
                }
            };
            let at = self.secs();
            let next = self.core.confirm(gid, at, out.id).await?;
            self.update(gid, |g| {
                g.epoch = next;
                g.after = out.id;
                g.at = at;
                g.own_at = Some(at);
                g.failures = 0;
            });
            return Ok(true);
        }
        Ok(false)
    }

    fn own(&self, device: &str) -> bool {
        device == self.me.device
    }

    /// Takes up the groups the device kept, and learns which DM each belongs to.
    pub async fn start(&self) -> Done<()> {
        self.core.invalidate_applications(None);
        let kept = self.core.groups().await?;
        for m in &kept {
            self.track(&m.gid, m.epoch, m.after, m.at, m.own_at);
        }
        for m in &kept {
            let _ = self.view_of(&m.gid, false).await;
            let _ = self.refresh_applications(&m.gid, None).await;
        }
        // Servers without application support need only the ordinary device.
        let _ = self
            .net()
            .announce_certificates(&self.me.device, super::application::VERSION)
            .await;
        Ok(())
    }

    pub fn stop(&self) {
        self.st.borrow_mut().stopped = true;
    }

    fn stopped(&self) -> bool {
        self.st.borrow().stopped
    }

    /// A handshake was logged in `gid`.
    pub async fn on_handshake(&self, gid: &str, id: u64) -> Done<()> {
        if !self.tracked(gid).is_some_and(|g| id > g.after) {
            return Ok(());
        }
        self.queued(gid, self.catch_up_group(gid)).await
    }

    /// The delivery service asks this device to commit `refs` at `epoch`.
    pub async fn on_commit_request(
        &self,
        gid: &str,
        epoch: u64,
        refs: &[String],
        reason: &str,
        device: &str,
    ) -> Done<bool> {
        if !self.own(device) {
            return Ok(false);
        }
        self.queued(gid, async {
            self.catch_up_group(gid).await?;
            self.commit_at(gid, epoch, refs, reason != "add", |after| after)
                .await
        })
        .await
    }

    /// The delivery service asks this device to start group `gid`.
    pub async fn on_create_request(
        &self,
        gid: &str,
        space: &str,
        audience: &str,
        compliance: bool,
        public: bool,
        device: &str,
    ) -> Done<bool> {
        if !self.own(device) {
            return Ok(false);
        }
        self.queued(gid, async {
            if self.tracked(gid).is_some() {
                return Ok(false);
            }
            let site = self.site_with_key().await;
            let key = match compliance {
                true => site.compliance_key.as_deref().map(codec::unb64u),
                false => Some(Some(Vec::new())),
            };
            let (Some(ds_key), Some(audience), Some(Some(compliance_key)), Some(space)) = (
                site.ds_key
                    .as_deref()
                    .filter(|k| super::core::profile_key_text(k)),
                audience_of(audience),
                key,
                codec::unhex(space).and_then(|s| <[u8; 16]>::try_from(s).ok()),
            ) else {
                return Ok(false);
            };
            let v = self.view_of(gid, true).await?;
            let ext = RChatGroup {
                instance: site.host.clone(),
                audience,
                space_id: space,
                generation: v.generation,
                compliance,
                public,
                compliance_key,
            };
            let ds = codec::unb64u(ds_key).ok_or(Fail::Invalid)?;
            let (gi, tree) = self.core.create(gid, &ext, &ds).await?;
            let body = api::GroupPut {
                group_info: codec::b64u(&gi),
                tree: codec::b64u(&tree),
            };
            if self.net().create_group(gid, &body).await.is_err() {
                self.core.drop_group(gid).await?;
                return Ok(false);
            }
            let at = self.secs();
            let epoch = self.core.keep(gid, at, 0).await?;
            self.track(gid, epoch, 0, at, Some(at));
            Ok(true)
        })
        .await
    }

    pub async fn on_welcome(&self, device: &str) -> Done<()> {
        match self.own(device) {
            true => self.welcomes().await,
            false => Ok(()),
        }
    }

    pub async fn on_key_packages_low(&self, device: &str, count: u32) -> Done<()> {
        match self.own(device) {
            true => self.top_up_from(count, false).await,
            false => Ok(()),
        }
    }

    // Directory changes do not advance the MLS epoch. Recheck existing application
    // leaves before sending again, while still accepting their security removal.
    async fn refresh_applications(&self, gid: &str, username: Option<&str>) -> Done<()> {
        let Some(group) = self.tracked(gid) else {
            return Ok(());
        };
        let members = self.core.members(gid).await?;
        let applications: Vec<_> = members
            .iter()
            .filter(|m| {
                self.core.knows_application(&m.device_id)
                    && username.is_none_or(|u| u == m.username)
            })
            .map(leaf_of)
            .collect();
        if applications.is_empty() {
            return Ok(());
        }
        match self.verdict(gid, &applications).await? {
            Verdict::Stop(rule) => {
                let own: Vec<_> = applications
                    .into_iter()
                    .filter(|l| l.username == self.me.username)
                    .collect();
                if !own.is_empty() {
                    self.hooks.emit(Event::Holds {
                        gid: gid.to_owned(),
                        holds: Holds {
                            own_unapproved: own,
                            ..Holds::default()
                        },
                    });
                }
                self.report(
                    gid,
                    "policy",
                    group.epoch,
                    Some(format!("rule {}", rule as u8)),
                )
                .await;
            }
            Verdict::Ok(holds) => self.hooks.emit(Event::Holds {
                gid: gid.to_owned(),
                holds,
            }),
        }
        Ok(())
    }

    /// Immediately invalidate cached selections for this account.
    pub async fn directory_changed(&self, username: &str) -> Done<()> {
        self.core.invalidate_applications(Some(username));
        self.st.borrow_mut().dirs.remove(username);
        let groups: Vec<_> = self.st.borrow().groups.keys().cloned().collect();
        for gid in groups {
            self.queued(&gid, self.refresh_applications(&gid, Some(username)))
                .await?;
        }
        Ok(())
    }

    /// Joins `gid` again; `false` when the delivery service no longer wants this device in it.
    pub async fn resync(&self, gid: &str) -> Done<bool> {
        self.queued(gid, self.rejoin(gid)).await
    }

    /// Walks every group's log, most recently active first, then the Welcome queue.
    pub async fn catch_up(&self) -> Done<()> {
        self.core.invalidate_applications(None);
        self.st.borrow_mut().dirs.clear();
        let mut order: Vec<(String, u64, u64)> = self
            .st
            .borrow()
            .groups
            .iter()
            .map(|(gid, g)| (gid.clone(), g.at, g.seq))
            .collect();
        order.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
        let total = order.len();
        self.hooks
            .emit(Event::Progress(Some(Progress { done: 0, total })));
        for (done, (gid, _, _)) in order.iter().enumerate() {
            if self.stopped() {
                break;
            }
            self.set_state(gid, GroupState::CatchingUp);
            let _ = self
                .queued(gid, async {
                    self.catch_up_group(gid).await?;
                    self.refresh_applications(gid, None).await
                })
                .await;
            if self
                .tracked(gid)
                .is_some_and(|g| g.state == GroupState::CatchingUp)
            {
                self.set_state(gid, GroupState::Live);
            }
            self.hooks.emit(Event::Progress(Some(Progress {
                done: done + 1,
                total,
            })));
        }
        self.hooks.emit(Event::Progress(None));
        let _ = self.welcomes().await;
        Ok(())
    }

    /// Tops the KeyPackage stock back up at sign-in and on reconnect.
    pub async fn top_up(&self) -> Done<()> {
        let me = self.net().me().await?;
        match me.device.filter(|d| self.own(&d.id)) {
            Some(d) => {
                let renew = d.keypackages < self.hooks.site().keypackages_per_device
                    && d.last_resort_at
                        .is_none_or(|at| self.secs().saturating_sub(at) >= LAST_RESORT_SECS);
                self.top_up_from(d.keypackages, renew).await
            }
            None => Ok(()),
        }
    }

    async fn top_up_from(&self, usable: u32, resort: bool) -> Done<()> {
        let site = self.hooks.site();
        let (stock, days) = (site.keypackages_per_device, site.keypackage_days);
        let now = self.secs();
        let mut need = match u64::from(usable) * 2 < u64::from(stock) {
            true => stock - usable,
            false => 0,
        };
        if need == 0 && !resort {
            return Ok(());
        }
        let mut last = match resort {
            true => self.core.key_packages(1, true, now, days).await?.pop(),
            false => None,
        };
        while need > 0 || last.is_some() {
            let n = need.clamp(1, UPLOAD_MAX);
            let made = self.core.key_packages(n, false, now, days).await?;
            let body = api::KeyPackagesUp {
                keypackages: made,
                last_resort: last.take(),
            };
            self.net()
                .upload_key_packages(&self.me.device, &body)
                .await?;
            need = need.saturating_sub(n);
        }
        Ok(())
    }

    /// When this device renews its keys in a group: a week after its last commit there, at a
    /// random time in the following hour.
    pub fn self_update_due(&self, gid: &str) -> Option<u64> {
        let g = self.tracked(gid).filter(|g| g.state == GroupState::Live)?;
        Some(g.own_at.unwrap_or(g.at) + ROTATE_SECS + g.offset)
    }

    /// Renews this device's keys in every group where that is due.
    pub async fn upkeep(&self) {
        let gids: Vec<String> = self.st.borrow().groups.keys().cloned().collect();
        for gid in gids {
            let due = self.self_update_due(&gid);
            if due.is_none_or(|d| d > self.secs()) || self.stopped() {
                continue;
            }
            let _ = self.queued(&gid, self.renew(&gid)).await;
        }
    }

    /// Renews this device's keys in the group now.
    pub async fn rotate_now(&self, gid: &str) -> Done<()> {
        if self.tracked(gid).is_none() || self.stopped() {
            return Ok(());
        }
        self.queued(gid, self.renew(gid)).await
    }

    async fn renew(&self, gid: &str) -> Done<()> {
        let Ok(slot) = self.net().self_update(gid).await else {
            return Ok(());
        };
        self.catch_up_group(gid).await?;
        self.commit_at(gid, slot.epoch, &slot.refs, true, |after| {
            after.max(slot.after)
        })
        .await?;
        Ok(())
    }

    /// A message of the group's current epoch opened or failed to; past three failures in a row
    /// the device joins again. Answers whether it should.
    pub fn note_decrypt(&self, gid: &str, ok: bool) -> bool {
        let mut st = self.st.borrow_mut();
        let Some(g) = st.groups.get_mut(gid) else {
            return false;
        };
        g.failures = match ok {
            true => 0,
            false => g.failures + 1,
        };
        if g.failures > DECRYPT_FAILURES {
            g.failures = 0;
            return true;
        }
        false
    }

    pub async fn leave(&self, gid: &str) -> Done<()> {
        self.net().leave(gid).await?;
        self.core.drop_group(gid).await?;
        self.forget(gid);
        Ok(())
    }

    pub fn paused(&self, gid: &str) -> bool {
        self.tracked(gid)
            .is_some_and(|g| g.state == GroupState::Paused)
    }

    pub fn status(&self, gid: &str) -> Option<GroupStatus> {
        self.tracked(gid).map(|g| GroupStatus {
            epoch: g.epoch,
            state: g.state,
        })
    }

    /// The encrypted group of a place scope: `d:<dm id>`.
    pub fn group_of(&self, scope: &str) -> Option<String> {
        let (kind, id) = scope.split_once(':')?;
        let id: i64 = id.parse().ok()?;
        match kind {
            "d" => self.st.borrow().dms.get(&id).cloned(),
            _ => None,
        }
    }

    pub fn note_dm(&self, dm: i64, gid: &str) {
        self.st.borrow_mut().dms.insert(dm, gid.to_owned());
        self.hooks.emit(Event::Dm {
            dm,
            gid: gid.to_owned(),
        });
    }
}
