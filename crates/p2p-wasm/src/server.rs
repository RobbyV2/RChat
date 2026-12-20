//! One room's local state and storage choices. Keep checked wires opaque so resuming a
//! held delivery cannot reconstruct or drop any fields in the host's original object.
use rchat_p2p::server::{bans, devices, guard, receive, storage, transfer};
use serde_json::{from_str, to_string};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(js_name=serverGuardText)]
pub fn guard_text(message: &str) -> Result<String, JsError> {
    Ok(guard::text(&from_str(message)?))
}

#[wasm_bindgen(js_name=serverGuardEvent)]
pub fn guard_event(draft: &str, facts: &str) -> Result<String, JsError> {
    Ok(to_string(&guard::event(
        &from_str(draft)?,
        &from_str(facts)?,
    ))?)
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerQueue(receive::Waiting<JsValue>);

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerTransferMarks(transfer::Marks);

#[wasm_bindgen]
impl ServerTransferMarks {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerTransferMarks {
        Self::default()
    }
    pub fn note(&mut self, dev: String, seq: f64) {
        self.0.note(dev, seq as i64)
    }
    pub fn chunks(self, members: &str, bans: &str, per: usize) -> Result<String, JsError> {
        Ok(to_string(&self.0.chunks(
            from_str(members)?,
            from_str(bans)?,
            per,
        ))?)
    }
}

#[wasm_bindgen(js_name=serverMigrated)]
pub fn migrated(owners: &str, records: &str) -> Result<String, JsError> {
    let owners: Vec<String> = from_str(owners)?;
    let records: Vec<(String, serde_json::Value)> = from_str(records)?;
    Ok(to_string(&transfer::read(&owners, &records))?)
}

#[wasm_bindgen(js_name=serverMigrationDiff)]
pub fn migration_diff(expected: &str, actual: &str) -> Result<String, JsError> {
    Ok(to_string(&transfer::changed(
        from_str(expected)?,
        from_str(actual)?,
    ))?)
}

#[wasm_bindgen(js_name=serverCarryAck)]
pub fn carry_ack(state: &str, now: f64) -> Result<String, JsError> {
    Ok(to_string(&transfer::acknowledgement(
        &from_str(state)?,
        now,
    ))?)
}

#[wasm_bindgen(js_name=serverCarryMember)]
pub fn carry_member(kind: &str, ik: &str, state: &str, now: f64) -> Result<String, JsError> {
    Ok(to_string(&transfer::member(
        kind,
        ik,
        &from_str(state)?,
        now,
    ))?)
}

#[wasm_bindgen]
impl ServerQueue {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerQueue {
        Self::default()
    }
    pub fn clear(&mut self) {
        *self = Self::default();
    }
    pub fn pending(&self) -> usize {
        self.0.pending()
    }
    pub fn held(&self) -> usize {
        self.0.held()
    }
    pub fn rejected(&self, id: &str) -> bool {
        self.0.rejected(id)
    }
    pub fn waiting(&self, id: &str) -> bool {
        self.0.waiting(id)
    }
    pub fn barrier(&self, id: &str) -> bool {
        self.0.barrier(id)
    }
    pub fn first(&self, id: &str, now: f64) -> f64 {
        self.0.first(id, now)
    }
    pub fn missing(&self) -> Result<String, JsError> {
        Ok(to_string(&self.0.missing())?)
    }
    pub fn park(
        &mut self,
        id: String,
        wire: JsValue,
        received: f64,
        request: &str,
    ) -> Result<(), JsError> {
        self.0.park(id, wire, received, from_str(request)?);
        Ok(())
    }
    pub fn reject(&mut self, id: String, keep: usize) {
        self.0.reject(id, keep);
    }
    pub fn release(&mut self, id: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.release(id))?)
    }
    pub fn take(&mut self, id: &str) -> Option<JsValue> {
        self.0.take(id)
    }
    pub fn hold(
        &mut self,
        id: String,
        wire: JsValue,
        received: f64,
        device: String,
        due: f64,
        max: usize,
    ) {
        self.0.hold(id, wire, received, device, due, max);
    }
    pub fn due(&self, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.due(now))?)
    }
    pub fn resume(&mut self, id: &str) -> Option<JsValue> {
        self.0.resume(id)
    }
}

#[wasm_bindgen(js_name=serverPurge)]
pub fn purge(
    hidden: &str,
    previous: &str,
    partial: bool,
    pressure: bool,
    now: f64,
    after: f64,
) -> Result<String, JsError> {
    Ok(to_string(&from_str::<storage::Hidden>(hidden)?.plan(
        from_str(previous)?,
        partial,
        pressure,
        now,
        after,
    ))?)
}
#[wasm_bindgen(js_name=serverRestore)]
pub fn restore(request: &str) -> Result<String, JsError> {
    Ok(to_string(&from_str::<storage::Restore>(request)?.plan())?)
}
#[wasm_bindgen(js_name=serverTick)]
pub fn tick(request: &str, now: f64, store_at: f64, want_at: f64) -> Result<String, JsError> {
    Ok(to_string(
        &from_str::<storage::Tick>(request)?.due(now, store_at, want_at),
    )?)
}

use rchat_p2p::server::{checkpoints, serve};
#[wasm_bindgen(js_name = serverGate, unchecked_return_type = "'all' | 'joined' | 'acl' | 'none'")]
pub fn gate(member: &str, passage: bool, joined_only: bool) -> String {
    serve::gate(member, passage, joined_only).into()
}
#[wasm_bindgen(js_name=serverPushable)]
pub fn pushable(gate: &str, acl: bool, visible: bool) -> bool {
    serve::pushable(gate, acl, visible)
}
#[wasm_bindgen(js_name=serverPage)]
pub fn page(rows: &str, bytes: f64, now: f64, more: bool) -> Result<String, JsError> {
    Ok(to_string(&serve::page(
        &from_str::<Vec<_>>(rows)?,
        bytes as usize,
        now,
        more,
    ))?)
}

#[wasm_bindgen(js_name=checkpointChunk)]
pub fn chunk() -> usize {
    checkpoints::CHUNK
}
#[wasm_bindgen(js_name=checkpointWanted)]
pub fn wanted(request: &str, now: f64, retry: f64) -> Result<bool, JsError> {
    Ok(from_str::<checkpoints::Request>(request)?.wanted(now, retry))
}
#[wasm_bindgen(js_name=checkpointOffer)]
pub fn offer(request: &str) -> Result<Option<String>, JsError> {
    Ok(from_str::<checkpoints::Offer>(request)?.key())
}
#[wasm_bindgen]
#[derive(Default)]
pub struct CheckpointFetch(checkpoints::Fetch);
#[wasm_bindgen]
impl CheckpointFetch {
    #[wasm_bindgen(constructor)]
    pub fn new() -> CheckpointFetch {
        Self::default()
    }
    pub fn take(&mut self, from: &str, at: usize, n: usize, size: usize, max: usize) -> i32 {
        match self.0.take(from, at, n, size, max) {
            checkpoints::Progress::Refuse => -1,
            checkpoints::Progress::More(i) => i as i32,
            checkpoints::Progress::Adopt => 0,
        }
    }
}

use rchat_p2p::server::{command, emit, load, seals};
use serde_json::json;

#[wasm_bindgen(js_name = serverRefusal, unchecked_return_type = "'conflict' | 'transferred' | 'verifying' | undefined")]
pub fn refusal(
    kind: &str,
    acl: bool,
    conflict: bool,
    upgraded: bool,
    verifying: bool,
) -> Option<String> {
    emit::refusal(kind, acl, conflict, upgraded, verifying).map(str::to_owned)
}
#[wasm_bindgen(js_name = serverAction, unchecked_return_type = "'unknown' | 'conflict' | 'sync' | 'mark' | 'sign'")]
pub fn action(plan: &str, chain: &str, content: bool) -> Result<String, JsError> {
    Ok(from_str::<emit::Plan>(plan)?
        .action(from_str::<Option<_>>(chain)?.as_ref(), content)
        .to_owned())
}
#[wasm_bindgen(js_name=serverPosition)]
pub fn position(plan: &str, chain: &str, heads: &str) -> Result<String, JsError> {
    let f = from_str::<emit::Plan>(plan)?.fields(from_str(chain)?, from_str(heads)?);
    let mut row = json!({"seq":f.seq,"ap":f.ap,"aprev":f.aprev,"iprev":f.iprev,"prev":f.prev,"cprev":f.cprev});
    row.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    Ok(row.to_string())
}
#[wasm_bindgen(js_name=serverSignedMs)]
pub fn signed_ms(now: f64, parent: f64, after: Option<f64>) -> f64 {
    emit::signed_ms(now, parent, after)
}
#[wasm_bindgen(js_name=serverCommand)]
pub fn command(request: &str, facts: &str) -> Result<String, JsError> {
    let cmd = from_str::<command::Command>(request)?;
    Ok(to_string(&cmd.resolve(from_str(facts)?))?)
}
#[wasm_bindgen(js_name=serverSeparator)]
pub fn separator(id: &str, row: &str) -> Result<String, JsError> {
    Ok(emit::separator(id, &from_str(row)?).to_string())
}
#[wasm_bindgen(js_name=serverRoleMeta)]
pub fn role_meta(id: &str, row: &str, patch: &str, max: usize) -> Result<String, JsError> {
    Ok(emit::role_meta(id, &from_str(row)?, &from_str(patch)?, max).to_string())
}

#[wasm_bindgen]
pub struct ServerOrder(seals::Order);
#[wasm_bindgen]
impl ServerOrder {
    #[wasm_bindgen(constructor)]
    pub fn new(parents: &str, device: Option<String>, kinds: &str) -> Result<ServerOrder, JsError> {
        Ok(Self(seals::Order::new(
            from_str(parents)?,
            device,
            from_str(kinds)?,
        )))
    }
    pub fn request(&mut self) -> Option<String> {
        self.0.request()
    }
    pub fn visit(
        &mut self,
        kind: Option<String>,
        own: bool,
        parents: &str,
        previous: Option<String>,
    ) -> Result<(), JsError> {
        self.0
            .visit(kind.as_deref(), own, from_str(parents)?, previous);
        Ok(())
    }
    pub fn finish(self) -> Result<String, JsError> {
        Ok(to_string(&self.0.finish())?)
    }
}
#[wasm_bindgen(js_name = serverSealState, unchecked_return_type = "'verified' | 'pending' | 'unverified' | undefined")]
pub fn seal_state(
    rules: Option<f64>,
    vouched: bool,
    received: f64,
    now: f64,
    wait: f64,
) -> Option<String> {
    seals::state(rules.map(|v| v as i64), vouched, received, now, wait).map(str::to_owned)
}
#[wasm_bindgen(js_name=serverSealCovers)]
pub fn seal_covers(raw: &str, room: &str, dev: &str, seq: f64) -> bool {
    from_str::<seals::Record>(raw).is_ok_and(|r| r.covered(room, dev, seq as i64))
}
#[wasm_bindgen(js_name=serverSealHead)]
pub fn seal_head(raw: &str, room: &str, dev: &str, me: &str, outbox: Option<String>) -> bool {
    from_str::<seals::Record>(raw).is_ok_and(|r| r.local_head(room, dev, me, outbox.as_deref()))
}
#[wasm_bindgen]
#[derive(Default)]
pub struct ServerSeals(seals::Seals);
#[wasm_bindgen]
impl ServerSeals {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerSeals {
        Self::default()
    }
    pub fn gap(&mut self, dev: String, id: String, seq: f64) {
        self.0.gap(dev, id, seq as i64);
    }
    pub fn covered(&self, dev: String, id: String) -> Option<f64> {
        self.0.covered(dev, id).map(|s| s as f64)
    }
    pub fn complete(&mut self, dev: String, id: String) {
        self.0.complete(dev, id);
    }
    pub fn restore(&mut self) -> Result<String, JsError> {
        Ok(to_string(&self.0.restore())?)
    }
    pub fn adopt(&mut self, loaded: ServerSeals) {
        self.0.adopt(loaded.0);
    }
    pub fn owed(&self) -> bool {
        self.0.owed()
    }
    pub fn resume(&mut self) {
        self.0.resume();
    }
    pub fn clear(&mut self) {
        self.0.clear();
    }
    #[wasm_bindgen(unchecked_return_type = "'now' | 'soon' | 'timer' | 'none'")]
    pub fn owe(&mut self, kind: &str, after: usize) -> String {
        self.0.owe(kind, after).to_owned()
    }
}

use rchat_p2p::server::views;
#[wasm_bindgen]
#[derive(Default)]
pub struct ServerRoster(views::Roster);
#[wasm_bindgen]
impl ServerRoster {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerRoster {
        Self::default()
    }
    pub fn apply(&mut self, changes: &str) -> Result<String, JsError> {
        self.0.apply(from_str(changes)?);
        Ok(to_string(&self.0.page(0, false))?)
    }
    pub fn page(&self, cursor: usize, full: bool) -> Result<String, JsError> {
        Ok(to_string(&self.0.page(cursor, full))?)
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerSection(views::Section);
#[wasm_bindgen]
impl ServerSection {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerSection {
        Self::default()
    }
    pub fn update(&mut self, rows: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.update(from_str(rows)?))?)
    }
}

#[wasm_bindgen]
pub struct ServerLoad(load::Load);
#[wasm_bindgen]
impl ServerLoad {
    #[wasm_bindgen(constructor)]
    pub fn new(room: String, rules: f64) -> ServerLoad {
        Self(load::Load::new(room, rules as i64))
    }
    pub fn record(
        &mut self,
        id: String,
        imported: bool,
        content: bool,
        under: Option<f64>,
        admitted: bool,
    ) -> bool {
        self.0.record(id, imported, content, under, admitted)
    }
    pub fn header(&mut self, id: String, imported: bool, header: Option<String>) -> bool {
        let parsed = header.map(|s| from_str(&s).unwrap_or(serde_json::Value::Null));
        self.0.header(id, imported, parsed.as_ref())
    }
    pub fn compact(&mut self, id: String, wire: &str, metadata: &str) -> Result<String, JsError> {
        let w = from_str(wire).unwrap_or(serde_json::Value::Null);
        Ok(self.0.compact(id, &w, from_str(metadata)?).to_string())
    }
    pub fn repairs(&self) -> Result<String, JsError> {
        Ok(to_string(&self.0.repairs)?)
    }
    pub fn seals(self) -> ServerSeals {
        ServerSeals(self.0.seals)
    }
}

use rchat_p2p::server::links::{Access, Links};

#[wasm_bindgen]
pub struct ServerLinks(Links);

#[wasm_bindgen]
impl ServerLinks {
    #[wasm_bindgen(constructor)]
    pub fn new(snapshot: &str) -> Result<ServerLinks, JsError> {
        Ok(Self(Links::new(from_str(snapshot)?)))
    }
    pub fn others(&self) -> Result<String, JsError> {
        Ok(to_string(self.0.others())?)
    }
    pub fn candidates(&self) -> Result<String, JsError> {
        Ok(to_string(&self.0.candidates().collect::<Vec<_>>())?)
    }
    pub fn settling(&self, now: f64, settle: f64) -> bool {
        self.0.settling(now, settle)
    }
    pub fn lost(&self, now: f64, cut: f64) -> bool {
        self.0.lost(now, cut)
    }
    pub fn active(&self, now: f64, cut: f64) -> bool {
        self.0.active(now, cut)
    }
    #[wasm_bindgen(js_name=cutOut)]
    pub fn cut_out(&self, ik: &str, now: f64, cut: f64) -> bool {
        self.0.cut_out(ik, now, cut)
    }
    #[wasm_bindgen(js_name=coMember)]
    pub fn co_member(&self, ik: &str, preferred: bool) -> bool {
        self.0.co_member(ik, preferred)
    }
    #[wasm_bindgen(unchecked_return_type = "'full' | 'state' | undefined")]
    pub fn access(
        &self,
        ik: &str,
        preferred: bool,
        redeeming: bool,
        now: f64,
        cut: f64,
    ) -> Option<String> {
        match self.0.access(ik, preferred, redeeming, now, cut) {
            Access::Full => Some("full".into()),
            Access::State => Some("state".into()),
            Access::None => None,
        }
    }
}

use rchat_p2p::server::roles::{Change, Draft, Refusal, new_position};

#[wasm_bindgen(js_name=serverUnbanWait)]
pub fn unban_wait(mine: bool, random: f64) -> f64 {
    bans::wait(mine, random) as f64
}

#[wasm_bindgen(js_name=serverDenyEnded)]
pub fn deny_ended(kind: &str, body: &str, version: Option<f64>, now: f64) -> Result<bool, JsError> {
    Ok(devices::ended(
        kind,
        &from_str(body)?,
        version.map(|v| v as i64),
        now,
    ))
}

#[wasm_bindgen]
pub struct ServerEffects(devices::Effects);

#[wasm_bindgen]
impl ServerEffects {
    #[wasm_bindgen(constructor)]
    pub fn new(summary: &str) -> Result<ServerEffects, JsError> {
        Ok(Self(devices::Effects(from_str(summary)?)))
    }
    pub fn holds(
        &self,
        kind: &str,
        content: &str,
        id: &str,
        me: &str,
        ts: f64,
        now: f64,
    ) -> Result<bool, JsError> {
        Ok(self
            .0
            .holds(kind, &from_str(content)?, id, me, ts as i64, now))
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerReplay(devices::Replay);

#[wasm_bindgen]
impl ServerReplay {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerReplay {
        Self::default()
    }
    pub fn renamed(&mut self, old: String, new: String) {
        self.0.renamed(old, new)
    }
    pub fn rewrite(&self, content: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.rewrite(from_str(content)?))?)
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerBanDeadlines(bans::Deadlines);

#[wasm_bindgen]
impl ServerBanDeadlines {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerBanDeadlines {
        Self::default()
    }
    pub fn sync(&mut self, rows: &str) -> Result<String, JsError> {
        Ok(to_string(&self.0.sync(from_str(rows)?))?)
    }
}

#[wasm_bindgen(js_name=serverRolePosition)]
pub fn role_position(positions: &str, cap: f64, step: f64) -> Result<Option<f64>, JsError> {
    Ok(new_position(from_str(positions)?, cap, step as i64).map(|n| n as f64))
}

#[wasm_bindgen]
pub struct ServerRoleWrite(Result<Draft, Refusal>);
#[wasm_bindgen]
impl ServerRoleWrite {
    #[wasm_bindgen(constructor)]
    pub fn new(request: &str, facts: &str) -> Result<ServerRoleWrite, JsError> {
        let change: Change = from_str(request)?;
        Ok(Self(change.resolve(from_str(facts)?)))
    }
    #[wasm_bindgen(
        unchecked_return_type = "'permission' | 'noSpace' | 'mention' | 'timer' | undefined"
    )]
    pub fn refusal(&self) -> Option<String> {
        self.0.as_ref().err().map(|e| {
            match e {
                Refusal::NoSpace => "noSpace",
                Refusal::Permission => "permission",
                Refusal::Timer => "timer",
                Refusal::Mention => "mention",
            }
            .to_owned()
        })
    }
    pub fn kind(&self) -> Result<String, JsError> {
        self.0
            .as_ref()
            .map(|v| v.kind.to_owned())
            .map_err(|_| JsError::new("refused"))
    }
    pub fn target(&self) -> Option<String> {
        self.0.as_ref().ok().and_then(|v| v.target.clone())
    }
    pub fn content(&self, seen: Option<String>, signed_ms: f64) -> Result<String, JsError> {
        let draft = self.0.as_ref().map_err(|_| JsError::new("refused"))?;
        Ok(draft
            .content(seen.as_deref().map(from_str).transpose()?, signed_ms as i64)
            .to_string())
    }
}

// These two calls also refuse synchronously at the facade, before a command is queued.
#[wasm_bindgen(js_name=serverSupportsTimeout)]
pub fn supports_timeout(version: Option<f64>) -> bool {
    rchat_p2p::acl::rules::timeouts(version.map(|v| v as i64))
}

#[wasm_bindgen(js_name=serverSupportsAdmin)]
pub fn supports_admin(version: Option<f64>) -> bool {
    rchat_p2p::acl::rules::admin_rules(version.map(|v| v as i64))
}

#[wasm_bindgen(js_name=serverLayout)]
pub fn layout(request: &str, state: &str) -> Result<String, JsError> {
    let state: rchat_p2p::server::layout::Layout = from_str(state)?;
    Ok(to_string(&state.resolve(from_str(request)?))?)
}

#[wasm_bindgen(js_name=serverPermissions)]
pub fn permissions(request: Option<String>, facts: &str) -> Result<String, JsError> {
    let state: rchat_p2p::server::permissions::Facts = from_str(facts)?;
    Ok(if let Some(request) = request {
        to_string(&state.plan(from_str(&request)?))?
    } else {
        to_string(&state.widened())?
    })
}

use rchat_p2p::server::codes;

#[wasm_bindgen(js_name=serverInviteParse)]
pub fn invite_parse(raw: &str, link: bool) -> Option<String> {
    codes::parse(raw, link).map(|v| v.to_string())
}

#[wasm_bindgen(js_name=serverInviteEncode)]
pub fn invite_encode(raw: &str, link: bool) -> Option<String> {
    codes::encode(&from_str(raw).ok()?, link)
}

#[wasm_bindgen(js_name=serverInviteHash)]
pub fn invite_hash(secret: &str) -> Option<String> {
    codes::hash(secret)
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerInvites(codes::Invites);

#[wasm_bindgen]
impl ServerInvites {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerInvites {
        Self::default()
    }
    pub fn waiting(&self) -> bool {
        self.0.waiting()
    }
    pub fn syncing(&self, ik: &str, now: f64) -> bool {
        self.0.syncing(ik, now)
    }
    pub fn paused(&self, code: &str, now: f64) -> bool {
        self.0.paused(code, now)
    }
    pub fn settle(&mut self, links: &ServerLinks) {
        self.0.settle(&links.0);
    }
    #[wasm_bindgen(
        unchecked_return_type = "'joined' | 'existing' | 'post' | 'used' | 'banned' | 'paused' | 'busy'"
    )]
    pub fn decide(
        &mut self,
        links: &ServerLinks,
        request: &str,
        now: f64,
    ) -> Result<String, JsError> {
        Ok(self.0.decide(&links.0, from_str(request)?, now).into())
    }
    pub fn posted(
        &mut self,
        ik: String,
        code: Option<String>,
        add: Option<String>,
        now: f64,
        ttl: f64,
    ) {
        self.0.posted(ik, code, add, now, ttl);
    }
    pub fn due(&self, now: f64) -> Option<String> {
        self.0.due(now).map(str::to_owned)
    }
    #[wasm_bindgen(unchecked_return_type = "'skip' | 'withdraw' | 'pause'")]
    pub fn lapse(
        &mut self,
        ik: &str,
        adds: &str,
        now: f64,
        limit: usize,
        pause: f64,
    ) -> Result<String, JsError> {
        Ok(self
            .0
            .lapse(ik, &from_str::<Vec<_>>(adds)?, now, limit, pause)
            .into())
    }
}

use rchat_p2p::server::timers;

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerTimers {
    scan: timers::Scan,
    queue: timers::Deadlines,
}

#[wasm_bindgen]
impl ServerTimers {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerTimers {
        Self::default()
    }
    pub fn record(&mut self, row: &str) -> Result<(), JsError> {
        self.scan.add(from_str(row)?);
        Ok(())
    }
    pub fn restore(&mut self, timers: &str, receipts: &str, now: f64) -> Result<String, JsError> {
        let changes = std::mem::take(&mut self.scan).restore(
            &mut self.queue,
            &from_str::<Vec<_>>(timers)?,
            from_str(receipts)?,
            now,
        );
        Ok(to_string(&changes)?)
    }
    pub fn note(&mut self, id: String, at: f64) -> f64 {
        self.queue.note(id, at)
    }
    pub fn sweep(&self, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.queue.sweep(now))?)
    }
    pub fn committed(&mut self, ids: &str) -> Result<(), JsError> {
        self.queue.committed(&from_str::<Vec<_>>(ids)?);
        Ok(())
    }
}

use rchat_p2p::server::{guests, notices};

#[wasm_bindgen(js_name=serverGuestStatus)]
pub fn guest_status(rows: &str, now: f64, voice: bool) -> Result<String, JsError> {
    Ok(to_string(&guests::active(
        &from_str::<Vec<_>>(rows)?,
        now,
        voice,
    ))?)
}

#[wasm_bindgen]
pub struct ServerGuests(guests::Roster);

#[wasm_bindgen]
impl ServerGuests {
    #[wasm_bindgen(constructor)]
    pub fn new(ttl: f64) -> ServerGuests {
        Self(guests::Roster::new(ttl))
    }
    pub fn apply(
        &mut self,
        room: String,
        frame: &str,
        via: String,
        now: f64,
    ) -> Result<bool, JsError> {
        Ok(self.0.apply(room, from_str(frame)?, via, now))
    }
    pub fn state(&self, room: &str, guest: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.state(room, guest, now))?)
    }
    pub fn channel(&self, room: &str, ch: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.channel(room, ch, now))?)
    }
    pub fn count(&self, room: &str, ch: &str, now: f64) -> usize {
        self.0.count(room, ch, now)
    }
    pub fn all(&self, room: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.all(room, now).collect::<Vec<_>>())?)
    }
    pub fn vias(&self, room: &str, ch: &str, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.vias(room, ch, now))?)
    }
    pub fn forget(&mut self, room: &str, guest: Option<String>) {
        self.0.forget(room, guest.as_deref());
    }
    pub fn prune(&mut self, now: f64) -> Result<String, JsError> {
        Ok(to_string(&self.0.prune(now))?)
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct ServerNotices(notices::Notices<JsValue>);

#[wasm_bindgen]
impl ServerNotices {
    #[wasm_bindgen(constructor)]
    pub fn new() -> ServerNotices {
        Self::default()
    }
    pub fn keep(&mut self, id: String, row: JsValue) -> bool {
        self.0.keep(id, row)
    }
    pub fn dismiss(&mut self, id: &str) -> bool {
        self.0.dismiss(id)
    }
    pub fn rows(&self) -> Vec<JsValue> {
        self.0.rows().cloned().collect()
    }
}

use rchat_p2p::server::admission;

#[wasm_bindgen(js_name=serverMemberPlan)]
pub fn member_plan(roster: &str, gate: &str) -> Result<String, JsError> {
    Ok(to_string(
        &from_str::<admission::Gate>(gate)?.plan(&from_str(roster)?),
    )?)
}

#[wasm_bindgen(js_name=serverWaiting)]
pub fn waiting_members(roster: &str, role: &str) -> Result<String, JsError> {
    Ok(to_string(
        &from_str::<admission::Roster>(roster)?.waiting(role),
    )?)
}

#[wasm_bindgen(js_name=serverAdmissionBatch)]
pub fn admission_batch() -> usize {
    admission::BATCH
}

#[wasm_bindgen(js_name=serverHeld)]
pub fn held_members(rows: &str) -> Result<String, JsError> {
    Ok(to_string(&admission::held(from_str(rows)?))?)
}

#[wasm_bindgen(js_name=serverAcceptsAnswers)]
pub fn accepts_answers(raw: &str, questions: usize, choices: usize) -> bool {
    from_str(raw).is_ok_and(|answers| admission::accepts(&answers, questions, choices))
}

use rchat_p2p::server::{moderation, reports};

#[wasm_bindgen(js_name=serverReportsPending)]
pub fn reports_pending(queue: &str, sent: &str, now: f64) -> Result<String, JsError> {
    Ok(to_string(&reports::pending(
        from_str(queue)?,
        &from_str(sent)?,
        now,
    ))?)
}

#[wasm_bindgen(js_name=serverReportsAdmit)]
pub fn reports_admit(rows: &str, from: &str) -> Result<String, JsError> {
    Ok(to_string(&reports::admit(from_str(rows)?, from))?)
}

#[wasm_bindgen(js_name=serverLogged)]
pub fn logged(kind: &str, version: Option<f64>) -> bool {
    moderation::logged(kind, version.map(|v| v as i64))
}

#[wasm_bindgen(js_name=serverRoleHistory)]
pub fn role_history(events: &str, page: &str) -> Result<String, JsError> {
    Ok(to_string(&moderation::history(
        from_str(events)?,
        from_str(page)?,
    ))?)
}

#[wasm_bindgen(js_name=serverPurgeFields)]
pub fn purge_fields(raw: &str, composing: bool) -> Option<String> {
    to_string(&moderation::purge_fields(from_str(raw).ok()?, composing)?).ok()
}

#[wasm_bindgen(js_name=serverPurgeAuthors)]
pub fn purge_authors(senders: &str, max: usize) -> Result<String, JsError> {
    Ok(to_string(&moderation::authors(from_str(senders)?, max))?)
}
