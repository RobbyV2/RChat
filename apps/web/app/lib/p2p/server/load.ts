import { restoreTimers, type Timing } from './disappear'
import * as storageOps from './storage'
import * as receive from './receive'
import { configOf, memberRole } from './admission'
import * as devices from './devices'
import * as transfer from './transfer'
import * as views from './views'
import * as searchOps from './search'
import { restoreSealGaps, sealGapKey } from './seals'
import { quantumRules, RULES_VERSION, textOnlyRules } from '../acl/rules'
import type { ContentEv } from '../acl/visibility'
import {
  applySummary,
  emptySummary,
  fromStored,
  sameSummary,
  SUM_SHAPE,
  toStored,
  type Summary,
} from '../acl/summary'
import { IMPL, trimContent, type AclItem } from '../acl_room'
import {
  cacheKey,
  countOf,
  metaOf,
  moveCounts,
  readCache,
  resetHeld,
  storedSize,
  sumMemberKey,
  sumMembersOf,
  unindexAll,
} from '../dag'
import { serverWire, type RoomRecord, type ServerCache } from '../db'
import { CARD_KIND, cardRef } from '../../server_about'
import { evalKey } from '../eval_store'
import { contentEvOf, headerOk, SEAL, validate2, type CheckedWire2 } from '../event_v2'
import { cutOut } from '../flows'
import { cleanName } from '../keys'
import { roomExtras, sameExtras } from '../../profile_fields'
import { settleIntent } from '../../profile_reset'
import {
  chanFactsOf,
  channelPermsOf,
  channelsOf,
  memberOf,
  membershipOf,
  nameOf,
  P,
} from '../state'
import { indexEstimate } from '../search'
import { searchForm } from '../sealed_db'
import type { ServerCtx } from './context'
import { followStore } from './sealing'
import { heldBare, storeDue } from './storage'
import { modPart, syncPart, xferPart } from './rt'

export const cachedSummary = (kept: ServerCache | null | undefined) =>
  kept?.impl === IMPL && kept.shape === SUM_SHAPE ? fromStored(kept.sum) : null

// A room on start: what the cache says at once (when it is current), while the evaluator
// rebuilds from the stored events and their admission records (no event is decided again
// unless its record is missing).
export async function load(cx: ServerCtx, r: RoomRecord, records = true): Promise<void> {
  const rt = cx.ensureRt(r.id)
  const legacy = async () => {
    if (!r.legacy) await cx.updateRoom(r.id, cur => ({ ...cur, legacy: true }))
    syncPart(rt).sum = emptySummary()
    cx.changed(r.id)
  }
  if (r.legacy) return legacy()
  // Older builds kept the cache in the room record.
  const kept = await readCache(metaOf(cx.db), r.id, r.server)
  const cached = cachedSummary(kept)
  if (cached && records) syncPart(rt).sum = cached
  // Imported rows: the wire checks first (an import is trusted no more than a peer).
  const g = await cx.db.get('events', r.id)
  const gr = g?.room === r.id ? serverWire(g).c?.rules : undefined
  const rules = typeof gr === 'number' ? gr : RULES_VERSION
  const bad: string[] = []
  const acl: (AclItem & { order: number })[] = []
  const contents: ContentEv[] = []
  const timing = new Map<string, Timing>()
  const check: { id: string; w: CheckedWire2 }[] = []
  const bodiless: string[] = []
  // Bodies evicted for space: wanted back only when viewed, after a start too.
  const evicted: string[] = []
  const held = new Set<string>()
  const gaps = new Map<string, number>()
  const unmarked = new Set<string>()
  const imported: string[] = []
  const checkedContent = new Set<string>()
  const bodies = new Map<string, number>()
  let old = false
  // One record at a time: content goes to the evaluator trimmed to what it reads.
  rt.evictFrom.clear()
  xferPart(rt).migrated = undefined
  const tx = cx.db.transaction('events')
  const range = IDBKeyRange.bound([r.id, -Infinity], [r.id, Infinity])
  for (
    let cur = await tx.store.index('room_seq').openCursor(range);
    cur;
    cur = await cur.continue()
  ) {
    const x = cur.value
    // Deadlines and file hashes are available without the device key. Revoke
    // their grants even while the wire cannot be opened on this device.
    if (x.unreadable) {
      if (x.layer === 'c' && x.disappearAt !== undefined)
        timing.set(x.id, {
          id: x.id,
          type: x.type,
          receivedAt: x.receivedAt,
          disappearAt: x.disappearAt,
          chan: x.chan,
          thread: x.thread,
          target: x.target,
          sent: x.effTs,
          copyReceipt: x.copyReceipt,
        })
      continue
    }
    if (x.wire.ev.v === 1) {
      old = true
      break
    }
    held.add(x.id)
    if (x.layer === 'c' && !x.purged && !x.redacted)
      bodies.set(
        x.sender,
        (bodies.get(x.sender) ?? 0) + storedSize(x.wire) + indexEstimate(x, cx.local.search)
      )
    const w = serverWire(x)
    const content = w.ev.L === 'c'
    const unchecked =
      x.imp || (textOnlyRules(rules) && (content ? x.contentRules !== rules : !x.acl))
    let sound: CheckedWire2 | null = null
    if (unchecked) {
      imported.push(x.id)
      if (content && textOnlyRules(rules)) checkedContent.add(x.id)
      const v = x.id === r.id ? validate2(w, null) : validate2(w, r.id, rules)
      if (!v.ok || v.id !== x.id) {
        bad.push(x.id)
        continue
      }
      sound = v.wire
    }
    if (x.layer === 'c' || w.ev.L === 'c') {
      const { id, type, receivedAt, disappearAt, expired, thread, target, chan } = x
      if (
        type === 'msg' ||
        type === 'fcopy' ||
        type === 'fedit' ||
        disappearAt !== undefined ||
        target ||
        thread
      )
        timing.set(id, {
          id,
          type,
          receivedAt,
          disappearAt,
          expired,
          thread,
          target,
          chan,
          sent: w.ev.ts,
          copyReceipt: x.copyReceipt,
        })
      if (sound) check.push({ id: x.id, w: sound })
      else {
        // Without its body, it keeps its channel and target (the record's).
        const m = contentEvOf(x.id, w)
        if (m.c === null) {
          bodiless.push(x.id)
          if (x.evicted) evicted.push(x.id)
          if (x.chan !== undefined || x.target !== undefined)
            m.c = {
              ...(x.chan !== undefined ? { ch: x.chan } : {}),
              ...(x.target !== undefined ? { target: x.target } : {}),
              ...(x.thread !== undefined ? { thread: x.thread } : {}),
            }
        }
        if (x.vouched) gaps.delete(sealGapKey(m.dev, x.id))
        else if (quantumRules(rules)) unmarked.add(x.id)
        if (
          (m.t === SEAL || x.vouched) &&
          m.cprev &&
          (!held.has(m.cprev) || unmarked.has(m.cprev))
        ) {
          const key = sealGapKey(m.dev, m.cprev)
          gaps.set(key, Math.max(m.seq, gaps.get(key) ?? -1))
        }
        contents.push(trimContent(m))
      }
    } else
      acl.push({
        id: x.id,
        w,
        ...(records && x.acl ? { rec: x.acl } : {}),
        order: x.aseq ?? 1e15 + x.seq,
      })
  }
  await tx.done.catch(() => {})
  if (old) return legacy()
  // Dropped events whose header stays: evidence, restored from their records. A
  // record of an event stored whole (a merged import) goes; an imported header must check out.
  const stale: string[] = []
  const checked: string[] = []
  for (const d of await cx.db.getAllFromIndex('dropped', 'room', r.id)) {
    if (held.has(d.id) || (d.imp && d.hdr && !headerOk(d.id, d.hdr, r.id, rules))) {
      stale.push(d.id)
      continue
    }
    if (d.imp) checked.push(d.id)
    if (d.layer === 'a' && d.hdr)
      acl.push({ id: d.id, w: d.hdr, rec: d.acl, hdr: true, order: d.aseq ?? 1e15 })
  }
  if (stale.length || checked.length) {
    const tx = cx.db.transaction('dropped', 'readwrite')
    for (const id of stale) await tx.store.delete(id)
    for (const id of checked) {
      const d = await tx.store.get(id)
      if (d) {
        const { imp: _i, ...rest } = d
        await tx.store.put(rest)
      }
    }
    await tx.done
  }
  await resetHeld(cx.db, r.id, bodies)
  acl.sort((a, b) => a.order - b.order)
  // The evaluation stored last: taken only for exactly these events and records.
  const ev = records ? await cx.db.get('meta', evalKey(r.id)) : undefined
  const run = (async () => {
    const out = await cx.host.load(
      r.id,
      acl.map(({ order: _o, ...it }) => it),
      contents,
      check,
      bodiless,
      evicted,
      ev
    )
    heldBare(rt, bodiless)
    rt.want.clear()
    rt.views.clear()
    storeDue(rt)
    const before = rt.sum
    syncPart(rt).sum = applySummary(emptySummary(), out.delta)
    syncPart(rt).sumDirty = 'all'
    // A wrong restore shows in the state: the cache was written with these same events.
    if (
      records &&
      !out.mismatch &&
      cached &&
      kept?.count === rt.sum.count &&
      !sameSummary(cached, rt.sum)
    ) {
      syncPart(rt).sum = before
      return cx.load(r, false)
    }
    await followStore(cx, r.id)
    if (out.fresh.length) {
      const tx = cx.db.transaction('events', 'readwrite')
      for (const f of out.fresh) {
        const e = await tx.store.get(f.id)
        if (e) await tx.store.put({ ...e, aseq: f.aseq, acl: f.rec })
      }
      await tx.done
    }
    await dropRows(cx, r.id, [...bad, ...out.refused])
    // Headers that can't be read any more: only their ids stay.
    if (out.lost.length) {
      const tx = cx.db.transaction('dropped', 'readwrite')
      for (const id of out.lost) {
        const d = await tx.store.get(id)
        if (d) await tx.store.put({ id: d.id, room: d.room, layer: d.layer })
      }
      await tx.done
    }
    if (imported.length) {
      const tx = cx.db.transaction('events', 'readwrite')
      for (const id of imported) {
        const e = await tx.store.get(id)
        if (e) {
          const { imp: _i, ...rest } = e
          await tx.store.put(checkedContent.has(id) ? { ...rest, contentRules: rules } : rest)
        }
      }
      await tx.done
    }
    await restoreTimers(cx, r.id, timing, out.timers, out.receipts)
    await restoreSealGaps(cx, r.id, gaps, unmarked)
    await saveCache(cx, r.id)
    await afterState(cx, r.id, before)
  })()
  syncPart(rt).loading = run.catch(() => {})
  await run
}

// Stored events that turned out not to be admitted (an import): deleted, their space back.
export async function dropRows(cx: ServerCtx, room: string, ids: string[]) {
  if (!ids.length) return
  const tx = cx.db.transaction(['events', 'rooms', 'meta', 'search'], 'readwrite')
  const events = tx.objectStore('events')
  let n = 0
  let acl = 0
  let bytes = 0
  // Out of the index first, while everything is still stored.
  const form = searchForm(cx.db, cx.local.search.exact)
  bytes += await unindexAll(
    tx.objectStore('search'),
    events,
    null,
    room,
    ids,
    cx.local.search,
    form
  )
  for (const id of ids) {
    const e = await events.get(id)
    if (!e || e.room !== room) continue
    await events.delete(id)
    const k = countOf(e)
    n += k.n
    acl += k.acl
    bytes += storedSize(e.wire)
  }
  const rec = await tx.objectStore('rooms').get(room)
  if (rec)
    await tx
      .objectStore('rooms')
      .put(await moveCounts(tx.objectStore('meta'), rec, { n: -n, acl: -acl, bytes: -bytes }))
  await tx.done
}

export async function saveCache(cx: ServerCtx, room: string) {
  const sum = cx.sumOf(room)
  const rt = cx.ensureRt(room)
  const dirty = rt.sumDirty
  syncPart(rt).sumDirty = new Set()
  const cache: ServerCache = {
    impl: IMPL,
    shape: SUM_SHAPE,
    rules: sum.rules,
    count: sum.count,
    sum: toStored({ ...sum, members: {} }),
    split: true,
  }
  // The top fields, and the members that changed since the last write.
  const tx = cx.db.transaction('meta', 'readwrite')
  if (dirty === 'all')
    await tx.store.delete(IDBKeyRange.bound(sumMembersOf(room), `${sumMembersOf(room)}\uffff`))
  for (const ik of dirty === 'all' ? Object.keys(sum.members) : dirty) {
    const m = Object.hasOwn(sum.members, ik) ? sum.members[ik] : undefined
    if (m) await tx.store.put(toStored(m), sumMemberKey(room, ik))
    else await tx.store.delete(sumMemberKey(room, ik))
  }
  await tx.store.put(cache, cacheKey(room))
  await tx.done
  // The evaluation behind it, when it changed (eval_store.ts); in the background, the evaluator's
  // requests keep their order.
  void cx.host
    .evalOut(room)
    .then(ev => (ev ? cx.db.put('meta', ev, evalKey(room)) : undefined))
    .catch(() => {})
  const n = nameOf(sum, cx.local.display)?.name
  const r = cx.rooms.get(room)
  if (r && (r.server || (n && n !== r.name)))
    await cx.updateRoom(room, cur => ({ ...cur, server: null, ...(n ? { name: n } : {}) }))
}

// The whole card of a room we are in: the content of the event its `about` register names, once
// held here, and asked of the room's peers until then. Nobody else is served that event.
export async function readCard(cx: ServerCtx, room: string) {
  const rt = cx.ensureRt(room)
  const id = cx.myMembership(room) === 'join' ? cardRef(rt.sum.about) : null
  const rec = id ? await cx.db.get('events', id) : undefined
  const held =
    rec?.room === room &&
    rec.layer === 'c' &&
    rec.type === CARD_KIND &&
    !rec.redacted &&
    !rec.purged &&
    !rec.unreadable
      ? serverWire(rec).c
      : null
  if (id && !held) cx.sync.fetch(room, [id])
  if (JSON.stringify(held) === JSON.stringify(rt.card)) return
  syncPart(rt).card = held
  cx.changed(room)
}

// The roster and mention picker are synchronous. Resolve the gate while the room lock is
// held, including after the author of an onboarding doc gains or loses their authority.
// A room without docs only needs the index probe on load and when a doc arrives.
export async function readRoster(cx: ServerCtx, room: string, probe = false) {
  const rt = syncPart(cx.ensureRt(room))
  if (!probe && rt.roster === null) return
  rt.roster = undefined
  try {
    const key = await cx.db.getKeyFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, 'onb', ''], [room, 'onb', '\uffff'])
    )
    rt.roster = key === undefined ? null : { role: memberRole(await configOf(cx, room), rt.sum) }
  } catch {
    // Only owners can be listed until the signed docs can be resolved again.
  }
}

// What a state change means here: we were let in, or put out.
export async function afterState(cx: ServerCtx, room: string, before: Summary, changed?: string[]) {
  const was = membershipOf(before, cx.me)
  const now = cx.myMembership(room)
  const r = cx.rooms.get(room)
  maybeJoin(cx, room)
  const rt = cx.ensureRt(room)
  storeDue(rt)
  rt.views.clear()
  await readRoster(cx, room, changed === undefined)
  await readCard(cx, room)
  // A channel we may view now that we couldn't: what peers held back can come.
  const seen = (s: Summary) => {
    const F = chanFactsOf(s)
    return channelsOf(s, cx.local.display).filter(
      c => channelPermsOf(s, cx.me, c.id, F) & P.ViewChannel
    )
  }
  const previous = seen(before)
  const visible = seen(cx.sumOf(room))
  // Readers use the resolved ACL on disk. Publish visibility changes before notifying them.
  if (changed) {
    if (
      was !== now ||
      before.rules !== cx.sumOf(room).rules ||
      JSON.stringify(previous) !== JSON.stringify(visible)
    )
      await saveCache(cx, room)
    else receive.saveSoon(cx, room)
  }
  const had = new Set(previous.map(c => c.id))
  const opened = visible.filter(c => !had.has(c.id))
  if (now === 'join' && opened.length) cx.sync.retryGaps(room)
  // Its history that comes now isn't new to us: counted from here (stored).
  if (now === 'join' && was === 'join' && opened.length) {
    const at = cx.clock.now()
    await cx.updateRoom(room, cur => {
      const viewFrom = Object.assign(Object.create(null) as Record<string, number>, cur.viewFrom)
      for (const c of opened) viewFrom[c.id] = at
      return { ...cur, viewFrom }
    })
  }
  // In once a join of ours from after we set out is (not an old one the backfill brings
  // first); our own join clears it in postJoin.
  const mine = memberOf(cx.sumOf(room), cx.me)
  const back = r?.joining?.via === 'resync'
  if (now === 'join' && r?.joining && (back || (mine?.joinTs ?? 0) > r.joining.at))
    await cx.updateRoom(room, cur => ({
      ...cur,
      joining: null,
      since: cur.since ?? cx.clock.now(),
    }))
  // Out by a removal (our leave, a kick, a ban): what we set for ourselves here ends with the
  // membership. In with it kept (a new copy, back after a cascade): it is written again, and so
  // is what a join does not carry of the identity (how it asks to be answered).
  const ours = cx.rooms.get(room)
  if (was === 'join' && now !== 'join' && mine?.rem && (ours?.profile || ours?.profileGone))
    await cx.updateRoom(room, cur => {
      const { profile: _, profileGone: _g, ...rest } = cur
      return rest
    })
  if (
    now === 'join' &&
    was !== 'join' &&
    (cx.rooms.get(room)?.profile || cx.deps.node.replyPreference)
  )
    void storageOps.refreshMe(cx, room).catch(() => {})
  // What a reset that counts cleared of our profile goes out of what we set for ourselves here,
  // so nothing we write later brings it back; it comes back once no reset clears it.
  const written = roomExtras(mine?.profile, cleanName)
  const settled = (cur: RoomRecord) =>
    settleIntent(
      roomExtras(cur.profile, cleanName),
      roomExtras(cur.profileGone, cleanName),
      written,
      mine?.reset
    )
  const kept = cx.rooms.get(room)
  const next = now === 'join' && kept ? settled(kept) : null
  if (next) {
    await cx.updateRoom(room, cur => {
      const s = settled(cur)
      if (!s) return cur
      const { intent, gone } = s
      const { profile: _, profileGone: _g, ...rest } = cur
      return {
        ...rest,
        ...(Object.keys(intent).length ? { profile: intent } : {}),
        ...(Object.keys(gone).length ? { profileGone: gone } : {}),
      }
    })
    if (!sameExtras(next.intent, roomExtras(kept?.profile, cleanName)))
      void storageOps.refreshMe(cx, room).catch(() => {})
  }
  // We are in now: everything the gates held back may come.
  if (now === 'join' && was !== 'join') cx.sync.loadOlder(room)
  // A new copy: links are drawn again soon, once we know more of who is in.
  if (now === 'join' && was !== 'join' && r?.prev)
    for (const ms of cx.local.server.settleResample) cx.clock.set(() => cx.gossip.resample(), ms)
  // Out without a removal of our own (a cascade took our join): we keep syncing the
  // ACL with members, and join again by ourselves if someone invites us again.
  if (
    was === 'join' &&
    now === 'leave' &&
    !mine?.rem &&
    r &&
    !r.cascade &&
    cutOut(cx.sumOf(room), cx.me, cx.clock.now(), cx.local.misc)
  )
    await cx.updateRoom(room, cur => ({ ...cur, cascade: cx.clock.now() }))
  // Only after a cascade this device saw and recently: any other invite waits for the user.
  const lost = cx.rooms.get(room)
  if (
    now === 'invite' &&
    was !== 'invite' &&
    lost &&
    !lost.joining &&
    !lost.invite &&
    cx.lostByCascade(lost)
  ) {
    await cx.updateRoom(room, cur => ({
      ...cur,
      cascade: null,
      joining: { at: cx.clock.now(), via: 'invite' },
    }))
    syncPart(cx.ensureRt(room)).joinPosted = false
    maybeJoin(cx, room)
  }
  if (now === 'join' && r?.cascade) await cx.updateRoom(room, cur => ({ ...cur, cascade: null }))
  // An upgrade is followed; roles go to members who joined the new copy. What we
  // hold of the old copy then is its archive.
  if (cx.sumOf(room).upgraded && !cx.rooms.get(room)?.archive) await views.markArchive(cx, room)
  if (cx.sumOf(room).upgrades?.length) void transfer.follow(cx, room).catch(() => {})
  if (r?.carry) void transfer.carryRoles(cx, room).catch(() => {})
  if (r?.carry && r.carry.state !== 'done' && r.carry.state !== 'failed')
    void transfer.carryOver(cx, room).catch(() => {})
  if (r?.prev) {
    await cx.checkMigrated(room, r.prev)
    transfer.ackCarry(cx, room, rt)
  }
  // Evidence against this device stops it signing here.
  const dev = storageOps.myDev(cx)
  if (dev && cx.sumOf(room).forks?.includes(dev)) devices.conflicted(cx, room)
  // Our denies the state doesn't count that we may still make.
  modPart(rt).reapply = now === 'join' && !cx.frozen(room) ? await devices.reapplyOf(cx, room) : []
  // A change in an old copy can be one of ours the new copy didn't get.
  const nx = cx.rooms.get(room)?.next
  if (nx && cx.rooms.has(nx) && cx.myMembership(nx) === 'join' && !cx.frozen(nx)) {
    modPart(cx.ensureRt(nx)).reapply = await devices.reapplyOf(cx, nx)
    cx.changed(nx)
  }
  cx.sync.announce(room)
  if (was === 'join' && now !== 'join') {
    cx.gossip.leave(room)
    cx.voice.forget(room)
    syncPart(cx.ensureRt(room)).joinPosted = false
  }
  searchOps.checkVoice(cx, room)
  // Those someone else removed hear it from us.
  const s = cx.sumOf(room)
  for (const ik of changed ?? Object.keys(s.members)) {
    const m = s.members[ik]
    if (
      m &&
      (m.m === 'leave' || m.m === 'ban') &&
      m.by !== ik &&
      before.members[ik]?.m !== m.m &&
      ik !== cx.me
    )
      for (const sess of cx.deps.node.readySessions(ik)) receive.tellRemoved(cx, sess, room)
  }
  cx.gossip.tick()
  cx.changed(room)
}

// Invited while on our way in: we join once the invite is in the state we hold.
export function maybeJoin(cx: ServerCtx, room: string) {
  const r = cx.rooms.get(room)
  if (cx.myMembership(room) !== 'invite' || !r?.joining) return
  // Not while ACL events we know of are still missing, for at most `server.joinWaitMs`.
  if (cx.rt(room)?.queue.pending() && cx.clock.now() - r.joining.at < cx.local.server.joinWaitMs)
    return
  void storageOps.postJoin(cx, room).catch(() => {})
}
