import { pingOf } from '../ping_records'
import { durableEvents, noteDeadline } from './disappear'
import { expired } from '../disappear'
import * as loader from './load'
import * as storageOps from './storage'
import * as emitter from './emit'
import * as moderation from './moderation'
import * as devices from './devices'
import * as transfer from './transfer'
import * as codes from './codes'
import * as views from './views'
import { noteStored } from './out_hooks'
import { sealsStored } from './seals'
import { notePresses } from './press_runs'
import { restoreOn } from './memory_runs'
import { runNotices, runStored } from './triggers'
import { filesExpired, parseFileKeep } from '../file_expiry'
import { isRecord } from '../../bytes'
import { checkedUnder, knownRules, richMessage, RULES_VERSION, textOnlyRules } from '../acl/rules'
import { applySummary, type SumDelta } from '../acl/summary'
import type { Judged } from '../acl_room'
import {
  chainKey,
  contentCounts,
  getEvents,
  insertServer,
  insertPeerRows,
  peerRowsReady,
  type PeerRow,
  SERVER_TOTAL_BYTES,
  withinShareNow,
  type DevChain,
  type Inserted,
} from '../dag'
import { serverWire, type ChanCounts, type EventRecord } from '../db'
import { CARD_KIND } from '../../server_about'
import { claimedId2, validate2, type CheckedWire2 } from '../event_v2'
import { copyFiles, replyPings, shownReaction, type Attachment, type MsgContent } from '../content'
import { addressedGroups, countedInRoom, shownGroups } from '../group_mentions'
import { isLate, type CheckedWire } from '../event_v1'
import { reachedBy } from '../flows'
import type { Message } from '../frames'
import { isKeyId, verifyCert, verifyProfile, type Cert, type Profile } from '../keys'
import type { Session } from '../session'
import { chanFactsOf, channelPermsOf, isOwner, memberOf, membershipOf, P } from '../state'
import type { Check, Delivery, InsertBatch } from '../sync'
import type { ServerCtx } from './context'
import { followStore } from './sealing'
import { storeDue } from './storage'
import { holdRefused, verifying } from './checkpoints'
import { sizeOfWire, type ServerArrival } from './types'
import { type Rt, syncPart } from './rt'
import { malformed, unentitled } from '../strike'
import { refusedFor, type Refused } from '../refused'

// The wire checks: schema, sizes, id, `ch` and the device's signature. Everything else is
// admission's (insert). Malformed: a strike.
export async function checkWire(
  cx: ServerCtx,
  room: string,
  raw: unknown
): Promise<{ ok: true; id: string; wire: CheckedWire2 } | Refused> {
  const id = claimedId2(raw)
  const r = cx.rooms.get(room)
  if (!r || r.legacy) return { ok: false, later: true, id }
  const genesis = isRecord(raw) && isRecord(raw.ev) && raw.ev.t === 'genesis'
  // Before the genesis its rules version is unknown: nothing else is judged yet (no strike).
  if (!genesis && cx.sumOf(room).rules === null) return { ok: false, later: true, id }
  const rules = cx.sumOf(room).rules ?? RULES_VERSION
  const v = genesis ? validate2(raw, null) : validate2(raw, room, rules)
  if (!v.ok) return refusedFor(v.why, id)
  if (genesis && v.id !== room) return { ok: false, later: false, id }
  return { ok: true, id: v.id, wire: v.wire }
}

// The same answer in the terms the sync layer carries events in.
export async function check(cx: ServerCtx, room: string, raw: unknown): Promise<Check> {
  const v = await checkWire(cx, room, raw)
  return v.ok ? { ...v, wire: v.wire as unknown as CheckedWire, revoked: false } : v
}

// The checks of a whole answer, made by the room's evaluator off the page (null: not held there
// yet, checked here one by one).
export async function checkAll(
  cx: ServerCtx,
  room: string,
  raws: unknown[]
): Promise<Check[] | null> {
  const r = cx.rooms.get(room)
  if (!r || r.legacy) return null
  await cx.ensureRt(room).loading
  const out = await cx.host.check(room, raws)
  return (
    out &&
    out.map(v => (v.ok ? { ...v, wire: v.wire as unknown as CheckedWire, revoked: false } : v))
  )
}

export function insert(
  cx: ServerCtx,
  room: string,
  id: string,
  wire: CheckedWire | CheckedWire2,
  receivedAt: number
): Promise<Inserted> {
  return cx.locked(room, () => cx.take(room, id, wire as unknown as CheckedWire2, receivedAt, true))
}

// A run of ACL events decided one by one whose summary the page takes once (`settle`): the
// time the first of them was left out of the page's copy, and the invites among them.
export interface Arrivals {
  room: string
  owed: number | null
  invites: [string, string][]
}

// The events of one answer from a peer, each decided and stored in turn as if it came alone;
// the page's copy of the state follows when the answer is in. Deciding an ACL event reads the
// copy only for the rules (a genesis is never left out of it); content, and a run left out for
// `server.copyLagMs`, bring it up to date first.
export function batch(cx: ServerCtx, room: string): InsertBatch {
  const b: Arrivals = { room, owed: null, invites: [] }
  return {
    many: (checks, now) => cx.locked(room, () => receiveRun(cx, b, checks, now)),
    insert: (id, wire, now) =>
      cx.locked(room, () => cx.take(room, id, wire as unknown as CheckedWire2, now, true, b)),
    done: () => cx.locked(room, () => settle(cx, b)),
  }
}

// A contiguous run whose events have no intervening page-side effects. The worker admits
// in wire order. Storage owns the final parent, duplicate, budget and share checks.
async function receiveRun(cx: ServerCtx, b: Arrivals, checks: Check[], now: number) {
  const { room } = b
  const rt = cx.ensureRt(room)
  await rt.loading
  const single = (n: number) => ({ stored: [], singles: Math.max(1, n) })
  if (!knownRules(rt.sum.rules) || verifying(cx, room) || !cx.local.server.copyLagMs)
    return single(checks.length)
  const first = checks[0]
  if (
    first?.ok &&
    b.owed !== null &&
    ((first.wire as unknown as CheckedWire2).ev.L === 'c' ||
      cx.clock.now() - b.owed >= cx.local.server.copyLagMs)
  )
    await settle(cx, b)
  const items: Pick<PeerRow, 'id' | 'wire'>[] = []
  for (const v of checks) {
    if (!v.ok || v.revoked) break
    const w = v.wire as unknown as CheckedWire2
    const ev = w.ev
    if (
      ev.L !== (items[0]?.wire.ev.L ?? ev.L) ||
      (ev.a === cx.me && ev.dev === storageOps.myDev(cx)) ||
      rt.waits.has(v.id) ||
      rt.pending.has(v.id) ||
      rt.held.has(v.id) ||
      rt.rejected.has(v.id) ||
      ev.ap?.some(p => rt.rejected.has(p))
    )
      break
    if (ev.L === 'a') {
      if (['genesis', 'migrate', 'add', 'join', 'device_add', 'store'].includes(ev.t)) break
    } else if (ev.t !== 'msg' || membershipOf(rt.sum, ev.a) !== 'join') break
    items.push({ id: v.id, wire: w })
  }
  if (items.length < 2 || !(await peerRowsReady(cx.db, room, items).catch(() => false)))
    return single(items.length)
  const acl = items[0].wire.ev.L === 'a'
  const start = cx.clock.now()
  const run = await cx.host.storeRun(
    room,
    async judge => {
      const rows: PeerRow[] = []
      for (const item of items) {
        if (rows.length && cx.clock.now() - (b.owed ?? start) >= cx.local.server.copyLagMs) break
        const verdict = await judge(item.id, item.wire, now)
        if (verdict.s !== 'A' && verdict.s !== 'C') break
        rows.push({ ...item, verdict })
      }
      if (!rows.length) return single(1)
      const out = await insertPeerRows(cx.db, room, rows, now, {
        me: cx.me,
        lim: cx.storeLimits(),
        ...checkedUnder(rows[0].verdict.s, rt.sum.rules),
      })
      if (!out) throw new Error('Room storage changed')
      const last = out[out.length - 1].rec.seq
      const cached = cx.rooms.get(room)
      if (cached && cached.lastSeq < last) cx.rooms.set(room, { ...cached, lastSeq: last })
      for (const added of out) {
        const { rec } = added
        noteDeadline(cx, added)
        rt.need.delete(rec.id)
        if (!acl) evictBelow(cx, room, rec)
      }
      storeDue(rt)
      if (acl) b.owed ??= start
      return { stored: out, singles: 0 }
    },
    () => emitter.reload(cx, room)
  )
  return run ?? single(items.length)
}

// The page's copy takes what a run changed; its invites are vouched for by what it shows.
export async function settle(cx: ServerCtx, b: Arrivals) {
  if (b.owed !== null) {
    b.owed = null
    const delta = await cx.host.delta(b.room)
    if (delta) await applyDelta(cx, b.room, delta)
  }
  const rt = cx.ensureRt(b.room)
  for (const [id, by] of b.invites.splice(0)) if (!isOwner(rt.sum, by)) rt.vouch.set(id, by)
}

// A peer's event (now, or released once its parents are here). One signed with this
// device's key (checked by `check`), admitted and stored here, past this device's own chain:
// another copy of this device (a profile restored from a backup) signs too.
async function decidePeer(
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  now: number,
  b?: Arrivals
) {
  const mine = w.ev.a === cx.me && w.ev.dev === storageOps.myDev(cx)
  const chain = mine
    ? ((await cx.db.get('meta', chainKey(room, w.ev.dev))) as DevChain | undefined)
    : undefined
  const out = await decide(cx, room, id, w, now, false, b)
  if (mine && out.status === 'new' && w.ev.seq > (chain?.seq ?? -1)) devices.conflicted(cx, room)
  return out
}

// ACL ids the room waits for: missing parents of pending events.
export function wanted(cx: ServerCtx, room: string) {
  const rt = cx.rt(room)
  if (!rt) return []
  return [...rt.need, ...rt.waits.keys()].slice(0, cx.local.dag.missing)
}

export async function admittedHere(cx: ServerCtx, room: string, id: string) {
  const r = await cx.db.get('events', id)
  return !!r && r.room === room && (r.aseq !== undefined || r.layer === 'a')
}

// One received event, within the room's lock: pending while an ACL parent isn't held, refused
// after a rejected parent, otherwise decided and (admitted) stored, then whatever waited on it.
export async function take(
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  now: number,
  peer = false,
  b?: Arrivals
): Promise<Inserted> {
  const rt = cx.ensureRt(room)
  await rt.loading
  const have = await cx.db.get('events', id)
  // One stored sealed that didn't open here is taken again like a new one.
  if (have && !have.unreadable) {
    // A purged body that shows again, fetched back.
    if (
      have.purged &&
      !expired(have, cx.clock.now()) &&
      (rt.want.has(id) || rt.viewed.has(id)) &&
      w.c !== null &&
      have.room === room
    ) {
      // Only while it still shows: what was hidden again stays purged.
      const [ok] = await cx.host.restorable(room, [id], rt.viewed.has(id))
      if (ok) {
        if (!textOnlyRules(cx.sumOf(room).rules) || w.ev.t !== 'msg' || !richMessage(w.c))
          return storageOps.restoreBody(cx, room, id, w)
        const verdict = await cx.host.content(room, id, w, Infinity)
        if (verdict.s === 'C') return storageOps.restoreBody(cx, room, id, w)
      }
      rt.want.delete(id)
      rt.viewed.delete(id)
    }
    return { status: 'dup', rec: have }
  }
  // Dropped here: an ACL event is taken again only when something cites it.
  const gone = await cx.db.get('dropped', id)
  if (gone?.room === room && !(gone.layer === 'a' && (rt.waits.has(id) || rt.need.has(id)))) {
    if ((await cx.deps.store.room(room))?.missing.includes(id))
      await cx.updateRoom(room, cur => ({ ...cur, missing: cur.missing.filter(m => m !== id) }))
    return { status: 'dropped' }
  }
  if (rt.rejected.has(id)) return { status: 'rejected', why: 'known' }
  // Don't let a duplicate in a batch or from a different peer reset first receipt.
  now = Math.min(
    now,
    rt.pending.get(id)?.receivedAt ?? Infinity,
    rt.held.get(id)?.receivedAt ?? Infinity
  )
  const ap = w.ev.ap ?? []
  if (ap.some(p => rt.rejected.has(p))) return reject(cx, room, id, 'parent')
  const missing: string[] = []
  for (const p of ap) if (!(await admittedHere(cx, room, p))) missing.push(p)
  if (missing.length) {
    park(cx, room, id, w, missing, now)
    return { status: 'quota' }
  }
  const res = peer
    ? await decidePeer(cx, room, id, w, now, b)
    : await decide(cx, room, id, w, now, false, b)
  if (res.status === 'new') {
    rt.need.delete(id)
    await release(cx, room, id, b)
  }
  return res
}

export function reject(cx: ServerCtx, room: string, id: string, why: string): Inserted {
  const rt = cx.ensureRt(room)
  rt.rejected.add(id)
  if (rt.rejected.size > cx.local.server.rejectedKept)
    rt.rejected.delete(rt.rejected.values().next().value as string)
  // What waited on it is refused with it.
  const q = [id]
  while (q.length) {
    const p = q.pop() as string
    for (const c of rt.waits.get(p) ?? []) {
      unpark(rt, c)
      rt.rejected.add(c)
      q.push(c)
    }
    rt.waits.delete(p)
  }
  return { status: 'rejected', why }
}

// The pending store: bounded per room; the oldest goes first.
function park(
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  missing: string[],
  receivedAt: number
) {
  const rt = cx.ensureRt(room)
  if (rt.pending.has(id)) return
  const size = sizeOfWire(w)
  rt.pending.set(id, { wire: w, receivedAt, missing: new Set(missing), size })
  syncPart(rt).pendingBytes += size
  for (const p of missing) {
    const s = rt.waits.get(p) ?? new Set<string>()
    s.add(id)
    rt.waits.set(p, s)
  }
  const lim = cx.local.server
  while (
    rt.pending.size > lim.pendingEvents ||
    (rt.pendingBytes > lim.pendingBytes && rt.pending.size > 1)
  )
    unpark(rt, rt.pending.keys().next().value as string)
}

function unpark(rt: Rt, id: string) {
  const p = rt.pending.get(id)
  if (!p) return
  rt.pending.delete(id)
  syncPart(rt).pendingBytes -= p.size
  for (const m of p.missing) {
    const s = rt.waits.get(m)
    s?.delete(id)
    if (s && !s.size) rt.waits.delete(m)
  }
}

// Events that waited on `id` and now have every ACL parent: decided in turn.
export async function release(cx: ServerCtx, room: string, id: string, b?: Arrivals) {
  const rt = cx.ensureRt(room)
  const queue = [id]
  const added: Inserted[] = []
  while (queue.length) {
    const p = queue.shift() as string
    const ws = [...(rt.waits.get(p) ?? [])]
    rt.waits.delete(p)
    for (const c of ws) {
      const x = rt.pending.get(c)
      if (!x) continue
      x.missing.delete(p)
      if (x.missing.size) continue
      unpark(rt, c)
      const res = await decidePeer(cx, room, c, x.wire, x.receivedAt, b)
      if (res.status === 'new') {
        added.push(res)
        queue.push(c)
      }
    }
  }
  if (added.length) {
    if (b) await settle(cx, b)
    void stored(cx, room, added, 'sync').catch(() => {})
    cx.sync.announce(room)
  }
}

// Decides an event whose ACL parents are all held, and stores it if admitted.
async function decide(
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  receivedAt: number,
  retried = false,
  b?: Arrivals
): Promise<Inserted> {
  // Admission and storage budgets run now. Retention starts on original receipt,
  // even after waiting for parents, clock skew or checkpoint verification.
  const now = Math.max(receivedAt, cx.clock.now())
  const rt = cx.ensureRt(room)
  const due = b?.owed != null && cx.clock.now() - b.owed >= cx.local.server.copyLagMs
  const barrier = w.ev.t === 'genesis' || w.ev.t === 'store'
  if (b && (w.ev.L === 'c' || barrier || due)) await settle(cx, b)
  // Someone else's content past its share of the budgets: not now, no strike.
  if (
    w.ev.L === 'c' &&
    w.ev.a !== cx.me &&
    !(await withinShareNow(
      cx.db,
      room,
      w.ev.a,
      sizeOfWire(w),
      now,
      cx.storeLimits(),
      w.ev.t === 'purge'
    ))
  )
    return { status: 'quota' }
  if (w.ev.L === 'c') {
    const full = await contentFull(cx, room, w)
    if (full) {
      const why = (await cx.deps.store.room(room))?.fullWhy ?? 'events'
      if ((await cx.evictForSpace(room, sizeOfWire(w), full === 'total')) > 0)
        return decide(cx, room, id, w, receivedAt, false, b)
      return { status: 'full', why }
    }
  }
  let out: Judged
  let delta = null
  const later = !!b && w.ev.L === 'a' && !barrier
  if (w.ev.L === 'a') ({ out, delta } = await cx.host.acl(room, id, w, now, later))
  else out = await cx.host.content(room, id, w, now)
  if (b && later && (out.s === 'A' || out.s === 'U')) b.owed ??= cx.clock.now()
  switch (out.s) {
    case 'M':
      return { status: 'invalid', why: 'auth' }
    case 'R':
      // Against a checkpoint not verified yet: offered again when verification ends.
      if (out.prov) {
        holdRefused(cx, room, id, w, receivedAt)
        return { status: 'quota' }
      }
      return reject(cx, room, id, out.why)
    case 'P': {
      // Parents stored here that the evaluator doesn't hold (it lost the room): load it again.
      const stored = await getEvents(cx.db, room, out.missing)
      if (!retried && stored.length === out.missing.length) {
        await emitter.reload(cx, room)
        return decide(cx, room, id, w, receivedAt, true, b)
      }
      park(cx, room, id, w, out.missing, receivedAt)
      return { status: 'quota' }
    }
    case 'H':
      return hold(cx, room, id, w, receivedAt)
  }
  let res
  // The evaluator took it but storage didn't: an ACL event (its state and the page's copy moved)
  // makes both start again from what is stored; content is let go of. An unknown-rules event
  // only counted.
  const undo = async () => {
    if (out.s === 'A') await emitter.reload(cx, room)
    else if (out.s === 'C') await cx.host.unhold(room, [id])
  }
  try {
    res = await insertServer(cx.db, room, id, w, now, {
      me: cx.me,
      ...checkedUnder(out.s, cx.sumOf(room).rules),
      verdict: out,
      firstSeen: receivedAt,
      lim: cx.storeLimits(),
    })
  } catch (e) {
    await undo()
    throw e
  }
  if (res.status !== 'new' && res.status !== 'dup') await undo()
  if (res.status === 'stale') return { status: 'quota' }
  if (res.status === 'rejected') return reject(cx, room, id, res.why)
  if (res.status !== 'new') return res
  noteDeadline(cx, res)
  const cached = cx.rooms.get(room)
  if (cached && cached.lastSeq < res.rec.seq)
    cx.rooms.set(room, { ...cached, lastSeq: res.rec.seq })
  storeDue(rt)
  // Stored without its body (an edit of a message purged here).
  if (res.rec.purged) {
    rt.bodiless.add(id)
    await cx.host.bodies(room, [id], false, !!res.rec.evicted)
  }
  if (w.ev.L === 'a') {
    if (w.ev.t === 'migrate') transfer.migrateArrived(cx, rt)
    await cx.db.delete('dropped', id)
    await learnFrom(cx, res.rec)
    const to = w.c?.to
    if (w.ev.t === 'add' && w.ev.a !== cx.me && to !== cx.me) {
      if (b) b.invites.push([id, w.ev.a])
      else if (!isOwner(rt.sum, w.ev.a)) rt.vouch.set(id, w.ev.a)
    }
    if (delta) await applyDelta(cx, room, delta)
  } else {
    evictBelow(cx, room, res.rec)
    await purgeRedacted(cx, room, res.rec)
    if (res.rec.type === CARD_KIND || res.rec.type === 'redact') await loader.readCard(cx, room)
  }
  return res
}

// A body stored below where its sender's eviction walk starts moves the start back.
export function evictBelow(cx: ServerCtx, room: string, rec: EventRecord) {
  const starts = cx.ensureRt(room).evictFrom
  const at = starts.get(rec.sender)
  if (at !== undefined && rec.sortKey < at) starts.delete(rec.sender)
}

// Purges at arrival: a counted redaction by its target's author strips the target at
// once, asked when the redaction or the target arrives, whichever comes last (any such
// redaction, whatever else came first); content of someone out of the server whose cause is
// already due goes at once too. A moderator's redaction we applied gets acknowledged.
export async function purgeRedacted(cx: ServerCtx, room: string, rec: EventRecord) {
  const ids =
    rec.type === 'redact'
      ? rec.target
        ? [rec.target]
        : []
      : (await cx.db.getAllFromIndex('events', 'room_target', [room, rec.id])).some(
            x => x.type === 'redact'
          )
        ? [rec.id]
        : []
  if (membershipOf(cx.sumOf(room), rec.sender) !== 'join') ids.push(rec.id)
  if (rec.type === 'purge') {
    // What a purge names is worked out from what is held: the whole room is looked at.
    await storageOps.purgePass(cx, room, false)
    if (rec.sender !== cx.me) storageOps.noteRedaction(cx, room)
    return
  }
  if (ids.length) await storageOps.purgePass(cx, room, false, ids)
  if (rec.type === 'redact' && rec.target && rec.sender !== cx.me) {
    const t = await cx.db.get('events', rec.target)
    const [sh] = await cx.host.display(room, [rec.target])
    if (t && t.sender !== rec.sender && sh?.hidden?.why === 'redacted' && sh.hidden.by === rec.id)
      storageOps.noteRedaction(cx, room)
  }
}

// The page's copy takes a delta from the evaluator; what follows from it runs for the members
// it changed, and the cache is written soon after.
export async function applyDelta(cx: ServerCtx, room: string, delta: SumDelta) {
  const rt = cx.ensureRt(room)
  const before = rt.sum
  syncPart(rt).sum = applySummary(rt.sum, delta)
  if (rt.sumDirty !== 'all')
    for (const ik of [...Object.keys(delta.put?.members ?? {}), ...(delta.del?.members ?? [])])
      rt.sumDirty.add(ik)
  if (before.features !== rt.sum.features || before.channelFeatures !== rt.sum.channelFeatures) {
    cx.gossip.clearClosedTyping(room)
    cx.voice.refreshMedia(room)
    cx.gossip.tellHiding()
  }

  if (delta.top && 'store' in delta.top) await followStore(cx, room)
  // Only removals of the last day, and not from an empty copy (a start without a cache).
  const reached = before.count ? reachedBy(before, rt.sum, cx.me, cx.clock.now()) : []
  if (reached.length) moderation.noteReached(cx, rt, reached)
  await loader.afterState(cx, room, before, [
    ...Object.keys(delta.put?.members ?? {}),
    ...(delta.del?.members ?? []),
  ])
}

export function saveSoon(cx: ServerCtx, room: string) {
  if (cx.saving.has(room)) return
  cx.saving.add(room)
  cx.clock.set(() => {
    cx.saving.delete(room)
    if (cx.rooms.has(room)) void loader.saveCache(cx, room).catch(() => {})
  }, cx.local.server.saveMs)
}

// Whether content of `w`'s size fits: no ('room' or 'total', the budget it doesn't fit) or yes.
export async function contentFull(
  cx: ServerCtx,
  room: string,
  w: CheckedWire2
): Promise<'room' | 'total' | null> {
  const r = await cx.deps.store.room(room)
  if (!r) return 'room'
  const size = sizeOfWire(w)
  const bytes = ((await cx.db.get('meta', SERVER_TOTAL_BYTES)) as number | undefined) ?? 0
  const cc = await contentCounts({ get: k => cx.db.get('meta', k) }, r)
  const dag = cx.storeLimits().dag
  if (cc.room >= dag.roomCap || (r.bytes ?? 0) + size > dag.roomBytes) return 'room'
  if (cc.total >= dag.serverCap || bytes + size > dag.serverBytes) return 'total'
  return null
}

// The hold store: admitted, dated more than 5 minutes ahead of our clock; kept
// until our clock reaches it, at most `heldPerDevice` per device.
function hold(
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  receivedAt: number
): Inserted {
  const rt = cx.ensureRt(room)
  const lim = cx.local.server
  const n = [...rt.held.values()].filter(h => h.wire.ev.dev === w.ev.dev).length
  if (n < lim.heldPerDevice)
    rt.held.set(id, { wire: w, receivedAt, due: w.ev.ts - lim.heldEarlyMs })
  return { status: 'quota' }
}

// The vouching mark (see Rt.vouch).
export function vouch(cx: ServerCtx, room: string, rt: Rt, now: number) {
  if (cx.myMembership(room) !== 'join' || cx.frozen(room)) return
  const lim = cx.local.server
  if (now - rt.vouchedAt < lim.vouchRoomMs) return
  const s = rt.sum
  const live = [...rt.vouch].filter(([add, by]) => {
    const to = Object.entries(s.members).find(([, m]) => m.adds?.includes(add))
    return !!to && membershipOf(s, by) === 'join'
  })
  syncPart(rt).vouch = new Map(live)
  const due = live.filter(
    ([, by]) => now - (cx.vouchedBy.get(by) ?? -Infinity) >= lim.vouchInviterMs
  )
  if (!due.length) return
  syncPart(rt).vouchedAt = now
  for (const [add, by] of due) {
    cx.vouchedBy.set(by, now)
    rt.vouch.delete(add)
  }
  void cx.emit(room, 'mark', () => ({})).catch(() => {})
}

// Whether someone else put `ik` out of a room we are in (a kick or a ban).
export function removed(cx: ServerCtx, room: string, ik: string) {
  if (cx.myMembership(room) !== 'join') return false
  const m = memberOf(cx.sumOf(room), ik)
  return !!m && m.by !== undefined && m.by !== ik && (m.m === 'leave' || m.m === 'ban')
}

// A session that is only up so a removed member hears it: told, then closed.
export function farewell(cx: ServerCtx, s: Session) {
  const ik = s.remote?.ik
  if (!ik || cx.deps.node.contact(ik)?.state === 'mutual') return
  const rooms = [...cx.rooms.keys()]
  if (rooms.some(room => cx.may(room, ik))) return
  const gone = rooms.filter(room => removed(cx, room, ik))
  if (!gone.length) return
  for (const room of gone) tellRemoved(cx, s, room)
  cx.clock.set(() => {
    if (![...cx.rooms.keys()].some(room => cx.may(room, ik))) s.close('refused')
  }, 5_000)
}

// Someone we no longer serve hears why: the removal someone else made. Nothing else of the
// room goes to them.
export function tellRemoved(cx: ServerCtx, s: Session, room: string) {
  const ik = s.remote?.ik
  if (!ik) return
  const m = memberOf(cx.sumOf(room), ik)
  if (!m?.rem || m.by === ik || (m.m !== 'leave' && m.m !== 'ban')) return
  void cx.db.get('events', m.rem).then(rec => {
    if (rec && !rec.unreadable) void s.send({ t: 'gmember', room, ev: rec.wire }).catch(() => {})
  })
}

export async function onMember(cx: ServerCtx, m: Message, s: Session) {
  const room = m.room
  if (typeof room !== 'string' || !cx.rooms.has(room)) return
  const ev = (m.ev as { ev?: { t?: unknown } } | null)?.ev
  const c = (m.ev as { c?: { to?: unknown } } | null)?.c
  if (typeof ev?.t !== 'string') return s.strike(malformed('ev'))
  // A removal of a kind this version does not know: dropped, at no cost.
  if (ev?.t !== 'kick' && ev?.t !== 'ban') return
  if (c?.to !== cx.me) return s.strike(unentitled('removed'))
  const seen = cx.memberFrames.get(s) ?? new Set<string>()
  cx.memberFrames.set(s, seen)
  const mine = cx.myMembership(room)
  if (seen.has(room) || (mine !== 'join' && mine !== 'invite')) return
  seen.add(room)
  const v = await cx.check(room, m.ev)
  if (!v.ok) {
    if (!v.later && !v.newer) s.strike(v.unentitled ? unentitled('event') : malformed('event'))
    return
  }
  await insert(cx, room, v.id, v.wire, cx.clock.now()).catch(() => {})
}

// Devices and profiles from introductions (genesis, join, device_add).
export async function learnFrom(cx: ServerCtx, rec: EventRecord) {
  const w = serverWire(rec)
  const c = w.c
  if (!c || !['genesis', 'join', 'device_add'].includes(w.ev.t)) return
  const ik = w.ev.a
  if (!isKeyId(ik) || ik === cx.me) return
  const certs = verifyCert(c.cert, ik) ? [c.cert as Cert] : []
  const profile = verifyProfile(c.profile, ik) ? (c.profile as Profile) : null
  if (certs.length || profile) await cx.learn(ik, certs, [], profile)
  if (c.binding !== undefined) cx.deps.node.heardBinding(ik, c.binding)
}

// Counts, pings and alerts for stored messages that show, and files.
export async function stored(cx: ServerCtx, room: string, added: Inserted[], via: Delivery) {
  const fresh = added.flatMap(a => (a.status === 'new' ? [a.rec] : []))
  const ready = await sealsStored(cx, room, fresh)
  cx.aimed(ready)
  const keep = await durableEvents(cx, ready, fresh)
  const durable = ready.filter(r => keep.has(r))
  const lasting = fresh.filter(r => keep.has(r))
  noteStored(cx, room, durable)
  void runStored(cx, room, durable).catch(() => {})
  void notePresses(cx, room, lasting).catch(() => {})
  void runNotices(cx, room, durable).catch(() => {})
  void restoreOn(cx, room, lasting).catch(() => {})
  if (cx.rt(room)?.mods.length) void moderation.runMods(cx, room)
  const r = cx.rooms.get(room)
  const s = cx.sumOf(room)
  const since = r?.since ?? Infinity
  if (r?.joining) {
    if (r.joining.ev) void cx.locked(room, () => codes.takeInvite(cx, room)).catch(() => {})
    loader.maybeJoin(cx, room)
  }
  // One current ballot per voter. Keep this identity's authored history for a peer that
  // later learns of an earlier close or a moderator losing their role.
  const touched = new Set(
    added.flatMap(a =>
      a.status === 'new' &&
      ['ballot', 'poll_opt', 'poll_state'].includes(a.rec.type) &&
      a.rec.target
        ? [a.rec.target]
        : []
    )
  )
  if (touched.size)
    await cx.locked(room, async () => {
      for (const id of touched) {
        const source = await cx.db.get('events', id)
        if (
          !source ||
          source.room !== room ||
          !source.chan ||
          !views.canViewCh(cx, room, source.chan)
        )
          continue
        const [row] = await views.rows(cx, room, [source])
        if (row?.poll?.superseded.length) await cx.purge(room, row.poll.superseded, 'evict')
      }
    })
  const news = added.flatMap(a =>
    a.status === 'new' && a.rec.layer === 'c' && a.rec.sender !== cx.me ? [a.rec] : []
  )
  for (const a of added)
    if (a.status === 'new' && a.rec.type === 'redact' && a.freed.length) {
      const mine = a.rec.sender === cx.me
      void cx.deps.dms.blobs
        .release(a.freed, x => !mine || x.room !== room || x.sender === cx.me)
        .catch(() => {})
    }
  if (!news.length) return cx.changed(room)
  // An old copy counts and announces nothing new (what shows of it is its archive).
  if (s.upgraded) return cx.changed(room)
  const shown = await cx.host.display(
    room,
    news.map(x => x.id)
  )
  const counts = new Map<string, ChanCounts>()
  const from = r?.viewFrom ?? {}
  const arrivals: ServerArrival[] = []
  let F: ReturnType<typeof chanFactsOf> | undefined
  for (let i = 0; i < news.length; i++) {
    const rec = news[i]
    if (expired(rec, cx.clock.now()) || (!keep.has(rec) && rec.disappearAt === undefined)) continue
    const sh = shown[i]
    if (!sh || sh.hidden) continue
    const c = serverWire(rec).c
    let ch: string | null = null
    let ping: ServerArrival['ping'] = null
    let groups: ServerArrival['groups']
    let addressed: ServerArrival['addressed']
    const blocked = cx.deps.node.contact(rec.sender)?.state === 'blocked'
    let unread = false
    let thread: string | null = null
    if (rec.type === 'msg' && c && rec.chan) {
      ch = rec.chan
      // Thread replies aren't unread in the channel; their pings count, per thread too.
      thread = await cx.rootOf(rec)
      unread = thread === null
      const m = c as unknown as MsgContent
      cx.gossip.stopTyping(room, ch, rec.sender, thread)
      if (!blocked && !m.fwd) {
        if (m.mentions?.includes(cx.me)) ping = 'mention'
        else if (m.reply && replyPings(m)) {
          const t = await cx.db.get('events', m.reply)
          if (
            t &&
            t.room === room &&
            t.type === 'msg' &&
            t.sender === cx.me &&
            !expired(t, cx.clock.now())
          )
            ping = 'reply'
        }
        if (!ping && !rec.thread && !thread && (sh.groups || sh.everyone)) {
          const targets = shownGroups(m.body, sh.groups, m.everyone === true && sh.everyone)
          if (targets.here && isLate(rec.effTs, rec.receivedAt)) targets.here = false
          if (targets.everyone || targets.here || targets.roles.length) {
            groups = targets
            addressed = addressedGroups(targets, true, memberOf(s, cx.me)?.roles ?? [])
            ping = addressed[0] ?? null
          }
        }
      }
    } else if (rec.type === 'react' && c?.on === true && rec.target && shownReaction(c)) {
      const t = await cx.db.get('events', rec.target)
      if (
        t?.type === 'msg' &&
        t.room === room &&
        t.sender === cx.me &&
        t.chan &&
        t.chan === rec.chan
      ) {
        ch = t.chan
        if (!blocked) ping = 'reaction'
        thread = await cx.rootOf(t)
      }
    }
    if (
      rec.type === 'fcopy' &&
      sh.follow &&
      rec.chan &&
      !blocked &&
      channelPermsOf(s, cx.me, rec.chan, (F ??= chanFactsOf(s))) & P.ViewChannel
    )
      autoFetch(cx, rec, copyFiles(c))
    if (!ch || !(channelPermsOf(s, cx.me, ch, (F ??= chanFactsOf(s))) & P.ViewChannel)) continue
    if (!blocked && rec.type === 'msg' && c) {
      const m = c as unknown as MsgContent
      autoFetch(cx, rec, [...(m.att ?? []), ...(m.fwd?.att ?? [])])
    }
    if (rec.effTs < since || membershipOf(s, cx.me) !== 'join') continue
    // A channel we may view lately: what was held back from us before isn't new (no unread,
    // pings or alerts for it).
    if (Object.hasOwn(from, ch) && rec.effTs < from[ch]) continue
    // Visitors without history need the live event. A transient alert must
    // never leave a permanent unread count after its source has disappeared.
    if (rec.disappearAt !== undefined) {
      if (!blocked)
        arrivals.push({ room, ch, rec, ping, unread: false, thread, groups, addressed, via })
      continue
    }
    const cur = counts.get(ch) ?? { unread: 0, pings: 0, readSeq: 0 }
    const next: ChanCounts = {
      ...cur,
      unread: cur.unread + (unread ? 1 : 0),
      pings: cur.pings + (ping && countedInRoom(groups) ? 1 : 0),
    }
    if (ping && thread)
      next.threads = Object.assign(Object.create(null) as Record<string, number>, cur.threads, {
        [thread]: (cur.threads?.[thread] ?? 0) + 1,
      })
    counts.set(ch, next)
    if (!blocked)
      arrivals.push({
        room,
        ch,
        rec,
        ping,
        unread,
        thread,
        via,
        ...(groups ? { groups, addressed } : {}),
      })
  }
  if (counts.size)
    await cx.updateRoom(
      room,
      cur => {
        const chans = Object.assign(Object.create(null) as Record<string, ChanCounts>, cur.chans)
        for (const [ch, n] of counts) {
          const old = Object.hasOwn(chans, ch) ? chans[ch] : { unread: 0, pings: 0, readSeq: 0 }
          const next: ChanCounts = {
            ...old,
            unread: old.unread + n.unread,
            pings: old.pings + n.pings,
          }
          if (n.threads) {
            const threads = Object.assign(
              Object.create(null) as Record<string, number>,
              old.threads
            )
            for (const [t, k] of Object.entries(n.threads))
              threads[t] = (Object.hasOwn(threads, t) ? threads[t] : 0) + k
            next.threads = threads
          }
          chans[ch] = next
        }
        return { ...cur, chans }
      },
      arrivals.flatMap(a => {
        if (!keep.has(a.rec) || (!a.ping && !a.groups) || cx.deps.listPing?.(room, a.ch) === false)
          return []
        return [
          pingOf(room, a.ch, a.ping ?? 'role', a.rec, a.thread, a.groups, !countedInRoom(a.groups)),
        ]
      })
    )
  for (const a of arrivals)
    if (!expired(a.rec, cx.clock.now())) for (const fn of cx.arriveFns) fn(a)
  cx.changed(room)
}

// Images up to the server limit are fetched by themselves.
export function autoFetch(cx: ServerCtx, rec: EventRecord, files: Attachment[]) {
  const max = cx.deps.autoMax?.() ?? 0
  // Background downloads can run long after the record disappears. Timed files
  // are fetched on demand, while the reader can still open the message.
  if (rec.disappearAt !== undefined || max <= 0 || cx.deps.attachments?.() === false) return
  if (filesExpired(parseFileKeep(cx.sumOf(rec.room).files), rec.effTs, cx.clock.now())) return
  const seen = new Set<string>()
  for (const f of files) {
    if (f.size > max || !f.mime.startsWith('image/') || seen.has(f.h)) continue
    seen.add(f.h)
    cx.deps.dms.autoFetch(rec.sender, f)
  }
}
