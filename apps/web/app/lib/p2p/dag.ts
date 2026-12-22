import { dmCounts } from './counts'
import { answer, core } from './core_load'
import { expired, expiresMs, shorten } from './disappear'
import { FORUMS_ENABLED } from '../forum/rules'
import type { Admitted, Drops } from './acl_room'
import type { Summary } from './acl/summary'
import { LOCAL, type Local } from './limits'
import { PURGE_PER_DAY, purgeNames, readPurge } from './purge'
import { headerContent } from './acl/records'
import {
  purgeShareKey,
  shareAdd,
  shareKey,
  shareLive,
  shareTotal,
  withinShare,
  type Share,
} from './shares'
import { filesOf, isEventId, replyPings, shownReaction, TARGETED, POLL_EVENTS } from './content'
import {
  authorizeTarget,
  effTsOf,
  redacted,
  sortKeyOf,
  targetOf,
  type CheckedWire,
  type Wire,
} from './event_v1'
import { headerOf, type CheckedWire2, type WireV2 } from './event_v2'
import type { IDBPTransaction } from 'idb'
import {
  indexEvent,
  unindex,
  unindexEdit,
  type Cut,
  type EventRead,
  type IndexCut,
  type SearchWrite,
} from './search'
import {
  deleteFile,
  dmRootOf,
  KEPT_DM_BYTES,
  KEPT_DM_TOTAL,
  KEPT_SERVER_BYTES,
  KEPT_SERVER_TOTAL,
  keptRoomBytesKey,
  keptRoomKey,
  serverWire,
  SERVER_TOTAL_BYTES,
  withFiles,
  type DroppedRecord,
  type EventRecord,
  type P2pDatabase,
  type P2pSchema,
  type RoomRecord,
  type ServerCache,
} from './db'
import {
  decideKept,
  moveKept,
  moveKeptSets,
  policy as keptPolicyFromRows,
  releaseKept,
  type KeptPolicy,
} from './kept'
import { appendPings, pingOf } from './ping_records'
import { PLAIN_FORM, searchForm, sealingOf, type SearchForm } from './sealed_db'

// The room DAG on disk: heads (events without known children), the children index, parents we
// still miss, and bounded walks over prev links. Inserting an event is one transaction, so the
// heads, counters and redactions never disagree with the events stored.

// limits.ts `dag` and `share`: what this device stores of rooms (heads, missing parents, walks,
// the event and byte budgets, unknown-rules servers) and each sender's share of a budget.
export type DagLimits = Local['dag']
export type StoreLimits = Pick<Local, 'dag' | 'share' | 'search'>

// Budgets an owner may set apart from the account's (`dag`); unset ones keep it.
export type Caps = Partial<
  Pick<DagLimits, 'roomCap' | 'totalCap' | 'roomBytes' | 'totalBytes' | 'serverCap' | 'serverBytes'>
>

export const capped = (dag: DagLimits, c: Caps): DagLimits => ({
  ...dag,
  roomCap: c.roomCap ?? dag.roomCap,
  totalCap: c.totalCap ?? dag.totalCap,
  roomBytes: c.roomBytes ?? dag.roomBytes,
  totalBytes: c.totalBytes ?? dag.totalBytes,
  serverCap: c.serverCap ?? dag.serverCap,
  serverBytes: c.serverBytes ?? dag.serverBytes,
})

export type PingKind = 'mention' | 'reply' | 'reaction'

// Messages whose text, embeds or visibility may have changed.
export const aimedAt = (recs: readonly Pick<EventRecord, 'type' | 'target'>[]) =>
  recs.flatMap(r =>
    (r.type === 'edit' || r.type === 'redact' || r.type === 'unembed') && r.target ? [r.target] : []
  )

export type Inserted =
  // `freed`: files of a message this insert redacted (they may be deleted here now). `unread`: a
  // message from the other side; `thread`: the root of the conversation thread it replies in.
  | {
      status: 'new'
      rec: EventRecord
      // Already held replies and effects that inherited this message's deadline.
      shortened?: [string, number][]
      ping: PingKind | null
      unread: boolean
      freed: string[]
      thread: string | null
    }
  | { status: 'dup'; rec: EventRecord }
  | { status: 'invalid'; why: 'depth' | 'auth' }
  | { status: 'full'; why: FullWhy }
  // P2P servers: not stored for now (pending, held, or past a local limit): no strike.
  | { status: 'quota' }
  // P2P servers: refused by the rules (Reject): never stored or relayed, no strike.
  | { status: 'rejected'; why: string }
  // P2P servers: dropped from storage here before and not wanted again: taken as
  // had, so the sender's push is done.
  | { status: 'dropped' }

export type FullWhy = 'events' | 'bytes'

export interface InsertCtx {
  me: string
  peer: string
  lim: DagLimits
  // Our own new event: its display time doesn't follow parents shown in the future.
  own?: boolean
  // Fields to store with the record (an import keeps what the exporting device decided).
  mark?: Pick<EventRecord, 'chan'>
  // Active explicit kept sets. When omitted, the writer reads the sets from the database.
  kept?: KeptPolicy
}

// Server rooms count against their own totals; the ACL events among them apart.
export const SERVER_TOTAL = 'sevents'
export const SERVER_ACL = 'sacl'
export { SERVER_TOTAL_BYTES }

// What a stored server record counts: an event that isn't purged; an ACL one apart.
export const countOf = (e: Pick<EventRecord, 'layer' | 'purged'>) => ({
  n: e.purged ? 0 : 1,
  acl: !e.purged && e.layer === 'a' ? 1 : 0,
})

type MetaRW = { get(k: string): Promise<unknown>; put(v: unknown, k: string): Promise<unknown> }

// Every change to a server room's counts and bytes, and to every server's together, goes through
// here; returns the room record to put.
export const moveCounts = async (
  meta: MetaRW,
  r: RoomRecord,
  d: {
    n?: number
    acl?: number
    bytes?: number
    kept?: number
    keptBytes?: number
    keptSender?: string
    keptTs?: number
  }
): Promise<RoomRecord> => {
  const num = async (k: string) => ((await meta.get(k)) as number | undefined) ?? 0
  const move = async (k: string, by = 0) => {
    if (by) await meta.put(Math.max(0, (await num(k)) + by), k)
  }
  await move(SERVER_TOTAL, d.n)
  await move(SERVER_ACL, d.acl)
  await move(SERVER_TOTAL_BYTES, d.bytes)
  const kept =
    d.kept || d.keptBytes
      ? await moveKept(meta, r, d.keptSender, d.keptTs, d.kept ?? 0, d.keptBytes ?? 0)
      : null
  return {
    ...r,
    count: Math.max(0, r.count + (d.n ?? 0)),
    acount: Math.max(0, (r.acount ?? 0) + (d.acl ?? 0)),
    bytes: Math.max(0, (r.bytes ?? 0) + (d.bytes ?? 0)),
    ...(kept ?? {}),
  }
}

// Content events of a room and of every server, as the content budgets count them.
export const contentCounts = async (meta: { get(k: string): Promise<unknown> }, r: RoomRecord) => {
  const num = async (k: string) => ((await meta.get(k)) as number | undefined) ?? 0
  return {
    room: Math.max(0, r.count - (r.acount ?? 0) - (r.keptCount ?? 0)),
    total: Math.max(
      0,
      (await num(SERVER_TOTAL)) - (await num(SERVER_ACL)) - (await num(KEPT_SERVER_TOTAL))
    ),
  }
}

export const blankRoom = (id: string, peer: string, now: number): RoomRecord => ({
  id,
  kind: 'dm',
  peer,
  heads: [],
  missing: [],
  maxDepth: -1,
  count: 0,
  lastSeq: 0,
  readSeq: 0,
  unread: 0,
  pings: 0,
  lastTs: 0,
  full: false,
  created: now,
})

// Totals in the meta store.
export const TOTAL = 'events'
export const TOTAL_BYTES = 'bytes'

export const dmPollTarget = (id: string, wire: Wire) => {
  if (!wire.c) return null
  if (wire.ev.type === 'msg' && 'poll' in wire.c) return id
  const target = POLL_EVENTS.includes(wire.ev.type) ? targetOf(wire) : null
  return isEventId(target) ? target : null
}
const pollCheckPrefix = 'dm-poll-check\n'
export const dmPollCheck = (room: string, target: string) => pollCheckPrefix + room + '\n' + target

// Each outstanding poll has one small marker. Devices normally remove it immediately; a
// reopened device reads just these keys, without scanning its message history.
export async function unfinishedDmPolls(db: P2pDatabase) {
  const range = IDBKeyRange.bound(pollCheckPrefix, pollCheckPrefix + '\uffff')
  const checks = new Map<string, string[]>()
  for (const key of await db.getAllKeys('meta', range)) {
    if (typeof key !== 'string') continue
    const [, room, id] = key.split('\n')
    const ids = checks.get(room)
    if (ids) ids.push(id)
    else checks.set(room, [id])
  }
  return checks
}

export const storedSize = (w: Wire) => utf8Length(JSON.stringify(w))

const utf8Length = (s: string) => new TextEncoder().encode(s).length

interface Position {
  effTs: number
  depth: number
  sortKey: string
}

const position = (
  id: string,
  sent: number,
  received: number,
  own: boolean,
  parentCount: number,
  parents: EventRecord[],
  depth?: number,
  admission?: number
) => {
  const plan = core().historyPosition(
    JSON.stringify({
      id,
      sent,
      received,
      own,
      parentCount,
      depth,
      admission,
      parents: parents.map(({ depth, effTs }) => ({ depth, effTs })),
    })
  )
  return plan === undefined ? null : answer<Position>(plan)
}

const budget = (
  counts: [number, number],
  bytes: [number, number],
  events: [number, number],
  space: [number, number],
  incoming?: number
): FullWhy | null =>
  (core().historyFull(JSON.stringify({ counts, bytes, events, space }), incoming) as
    FullWhy | undefined) ?? null

type Frontier = Pick<RoomRecord, 'heads' | 'missing'>

const frontier = (
  { heads, missing }: Frontier,
  id: string,
  depth: number,
  prev: string[],
  known: Set<string>,
  hasChild: boolean,
  limits: Pick<DagLimits, 'heads' | 'missing'>,
  acl = false
): Frontier =>
  answer(
    core().historyFrontier(
      JSON.stringify({ heads, missing }),
      JSON.stringify({
        id,
        depth,
        prev,
        known: [...known],
        hasChild,
        maxHeads: limits.heads,
        maxMissing: limits.missing,
        acl,
      })
    )
  )

// Heads after an arrival, also used to rebuild a frontier after a history change.
export const nextHeads = (
  heads: RoomRecord['heads'],
  id: string,
  depth: number,
  prev: string[],
  hasChild: boolean,
  max: number
) =>
  frontier({ heads, missing: [] }, id, depth, prev, new Set(prev), hasChild, {
    heads: max,
    missing: 0,
  }).heads

// The stored form of a redacted event: no content, and no files to serve.
export const stripped = (r: EventRecord): EventRecord => {
  return { ...withFiles(r, []), wire: redacted(r.wire), redacted: true }
}

const childRange = (id: string) => IDBKeyRange.bound([id, ''], [id, '￿'])

export type InsertTx = IDBPTransaction<
  P2pSchema,
  ('rooms' | 'events' | 'children' | 'meta' | 'kept')[],
  'readwrite'
>

export const insertEvent = async (
  db: P2pDatabase,
  id: string,
  wire: CheckedWire,
  receivedAt: number,
  ctx: InsertCtx,
  inbox = LOCAL.inbox
): Promise<Inserted> => {
  const tx = db.transaction(['rooms', 'events', 'children', 'meta', 'kept'], 'readwrite')
  tx.done.catch(() => {})
  try {
    let res = await insertInto(tx, id, wire, receivedAt, ctx)
    if (
      res.status === 'full' &&
      res.why === 'bytes' &&
      wire.ev.type === 'msg' &&
      wire.c !== null &&
      (await makeRoomForDmMessage(tx, wire, receivedAt, ctx))
    )
      res = await insertInto(tx, id, wire, receivedAt, ctx)
    if (res.status === 'new' && res.ping)
      await appendPings(
        tx.objectStore('meta'),
        sealingOf(db),
        [pingOf(res.rec.room, null, res.ping, res.rec, res.thread)],
        receivedAt,
        inbox
      )
    if (res.status === 'invalid') tx.abort()
    else await tx.done
    return res
  } catch (error) {
    await abortWrite(tx)
    throw error
  }
}

// Direct conversations preserve their messages. At the byte cap, received ballot bodies
// can make space for a message while their signed headers keep the hard event limit intact.
async function makeRoomForDmMessage(tx: InsertTx, wire: CheckedWire, now: number, ctx: InsertCtx) {
  const rooms = tx.objectStore('rooms')
  const room = await rooms.get(wire.ev.room)
  if (room?.kind !== 'dm') return false
  const meta = tx.objectStore('meta')
  const total = Math.max(
    0,
    (((await meta.get(TOTAL_BYTES)) as number | undefined) ?? 0) -
      (((await meta.get(KEPT_DM_BYTES)) as number | undefined) ?? 0)
  )
  const size = storedSize(wire)
  const needed = Math.max(
    Math.max(0, (room.bytes ?? 0) - (room.keptBytes ?? 0)) + size - ctx.lim.roomBytes,
    total + size - ctx.lim.totalBytes
  )
  const events = tx.objectStore('events')
  const range = IDBKeyRange.bound([room.id, 'ballot', ''], [room.id, 'ballot', '￿'])
  let cursor = await events.index('room_type_sort').openCursor(range)
  const headers: EventRecord[] = []
  let freed = 0
  for (
    let seen = 0;
    cursor && seen < ctx.lim.walk && headers.length < ctx.lim.oldestBodies;
    seen++
  ) {
    const record = cursor.value
    if (
      record.sender !== ctx.me &&
      !record.kept &&
      !record.redacted &&
      !record.unreadable &&
      (record.back === undefined || now - record.back >= ctx.lim.backGraceMs)
    ) {
      const header: EventRecord = { ...stripped(record), evicted: true, purged: true }
      freed += storedSize(record.wire) - storedSize(header.wire)
      headers.push(header)
      if (freed >= needed) break
    }
    cursor = await cursor.continue()
  }
  if (freed < needed || !headers.length) return false
  for (const header of headers) await events.put(header)
  await rooms.put({ ...room, bytes: Math.max(0, (room.bytes ?? 0) - freed) })
  await meta.put(
    Math.max(0, (((await meta.get(TOTAL_BYTES)) as number | undefined) ?? 0) - freed),
    TOTAL_BYTES
  )
  return true
}

// The same inside a transaction the caller owns (a device import writes many in one). Refusals
// happen before anything is written.
export const insertInto = async (
  tx: InsertTx,
  id: string,
  wire: Wire,
  receivedAt: number,
  ctx: InsertCtx
): Promise<Inserted> => {
  const events = tx.objectStore('events')
  const refuse = (why: 'depth' | 'auth'): Inserted => ({ status: 'invalid', why })
  const ev = wire.ev
  const rid = ev.room
  const have = await events.get(id)
  // One stored sealed that didn't open here is stored again from what a peer sent.
  const maybeRestore =
    have?.evicted && have.type === 'ballot' && have.room === rid && wire.c !== null
  if (have && !have.unreadable && !maybeRestore) return { status: 'dup', rec: have }
  const room = (await tx.objectStore('rooms').get(rid)) ?? blankRoom(rid, ctx.peer, receivedAt)
  if (room.kind === 'server') return { status: 'invalid', why: 'auth' }
  const mayRedact = sameSender
  const meta = tx.objectStore('meta')
  const total = ((await meta.get(TOTAL)) as number | undefined) ?? 0
  const totalBytes = ((await meta.get(TOTAL_BYTES)) as number | undefined) ?? 0
  const roomBytes = room.bytes ?? 0
  const changedPoll = dmPollTarget(id, wire)
  const size = storedSize(wire)
  const { totalCap, totalBytes: totalMax, roomCap, roomBytes: roomMax } = ctx.lim
  if (have && maybeRestore) {
    if (!room.pollWanted?.includes(id)) return { status: 'dup', rec: have }
    const growth = size - storedSize(have.wire)
    if (roomBytes + growth > roomMax || totalBytes + growth > totalMax)
      return { status: 'full', why: 'bytes' }
    const { purged: _p, evicted: _e, ...header } = have
    const rec: EventRecord = { ...header, wire, redacted: false, back: receivedAt }
    await events.put(rec)
    await tx.objectStore('rooms').put({
      ...room,
      bytes: roomBytes + growth,
      pollWanted: room.pollWanted.filter(wanted => wanted !== id),
    })
    await meta.put(totalBytes + growth, TOTAL_BYTES)
    if (changedPoll) await meta.put(true, dmPollCheck(rid, changedPoll))
    return { status: 'new', rec, ping: null, unread: false, freed: [], thread: null }
  }
  const keptRows = await tx.objectStore('kept').getAll()
  const keptTotal = ((await meta.get(KEPT_DM_TOTAL)) as number | undefined) ?? 0
  const keptBytes = ((await meta.get(KEPT_DM_BYTES)) as number | undefined) ?? 0
  const kept = ctx.kept ?? keptPolicyFromRows(keptRows)
  let releasedKept = false
  const stripExisting = async (record: EventRecord) => {
    if (record.kept) {
      await releaseKept(meta, tx.objectStore('kept'), keptRows, room, record)
      releasedKept = true
    }
    const next = stripped(record)
    delete next.kept
    await events.put(next)
  }
  const keptDecision = await decideKept(
    meta,
    kept.sets,
    room,
    {
      sender: ev.sender,
      effTs: ev.ts,
      wire,
      layer: undefined,
      redacted: wire.c === null,
    },
    size,
    { dag: ctx.lim },
    wire.c && typeof (wire.c as { ch?: unknown }).ch === 'string'
      ? (wire.c as { ch: string }).ch
      : undefined
  )
  if (keptDecision.full) {
    if (!room.full || room.fullWhy !== keptDecision.full)
      await tx.objectStore('rooms').put({ ...room, full: true, fullWhy: keptDecision.full })
    return { status: 'full', why: keptDecision.full }
  }
  const why = keptDecision.keep
    ? null
    : budget(
        [room.count - (room.keptCount ?? 0), total - keptTotal],
        [roomBytes - (room.keptBytes ?? 0), totalBytes - keptBytes],
        [roomCap, totalCap],
        [roomMax, totalMax],
        size
      )
  if (why) {
    if (!room.full || room.fullWhy !== why)
      await tx.objectStore('rooms').put({ ...room, full: true, fullWhy: why })
    return { status: 'full', why }
  }
  const parents: EventRecord[] = []
  for (const p of ev.prev) {
    const r = await events.get(p)
    if (r && r.room === rid) parents.push(r)
  }
  const insertion = position(
    id,
    ev.ts,
    receivedAt,
    ctx.own === true,
    ev.prev.length,
    parents,
    ev.depth
  )
  if (!insertion) return refuse('depth')
  const tid = targetOf(wire)
  const target = tid ? await events.get(tid) : undefined
  if (target && (target.room !== rid || !authorizeTarget(ev, target.wire))) return refuse('auth')
  const reply =
    ev.type === 'msg' && wire.c && 'body' in wire.c
      ? (wire.c as { reply?: string }).reply
      : undefined
  const { effTs, sortKey } = insertion
  const seq = room.lastSeq + 1
  let stored = wire
  let isRedacted = wire.c === null
  // A redaction that arrived first: the event is born redacted, and so are its edits. An edit of
  // a redacted message is stored without its text too.
  const pointing = ev.type === 'redact' ? [] : await events.index('room_target').getAll([rid, id])
  const gone = pointing.some(r => r.type === 'redact' && mayRedact(r, ev))
  if (gone) {
    isRedacted = true
    for (const r of pointing) if (r.type === 'edit' && !r.redacted) await stripExisting(r)
  }
  if (ev.type === 'edit' && target?.redacted) {
    const marks = await events.index('room_target').getAll([rid, target.id])
    if (marks.some(r => r.type === 'redact' && mayRedact(r, target))) isRedacted = true
  }
  const threadOf = (c: unknown) => {
    const t = (c as { thread?: unknown } | null)?.thread
    return isEventId(t) ? t : null
  }
  // A purge of its sender that arrived first: a message it names is born redacted too.
  if (ev.type === 'msg' && !isRedacted) {
    const at = { id, ts: ev.ts, author: ev.sender, thread: threadOf(wire.c) }
    const purges = await events
      .index('room_type_sort')
      .getAll(IDBKeyRange.bound([rid, 'purge', ''], [rid, 'purge', '￿']))
    isRedacted = purges.some(r => {
      const p = r.sender === ev.sender ? readPurge(r.wire.c) : null
      return p !== null && purgeNames(p, r.wire.ev.ts, at)
    })
  }
  if (isRedacted) stored = redacted(wire)
  const shouldKeep = keptDecision.keep && !isRedacted
  const rec: EventRecord = {
    ...ctx.mark,
    id,
    room: rid,
    type: ev.type,
    sender: ev.sender,
    wire: stored,
    depth: ev.depth,
    effTs,
    sortKey,
    receivedAt,
    seq,
    redacted: isRedacted,
    ...(shouldKeep ? { kept: true } : {}),
  }
  if (tid) rec.target = tid
  if (reply) rec.reply = reply
  const thread =
    ev.type === 'msg' && wire.c && 'body' in wire.c
      ? (wire.c as { thread?: unknown }).thread
      : undefined
  if (isEventId(thread)) rec.thread = thread
  const atts = isRedacted ? [] : filesOf(ev.type, stored.c)
  if (atts.length) Object.assign(rec, withFiles(rec, atts))
  await events.put(rec)
  let freed: string[] = []
  // A redaction takes effect when it is allowed now, not just by what its sender cited.
  if (ev.type === 'redact' && target && !target.redacted && mayRedact(rec, target)) {
    freed = target.atts ?? []
    await stripExisting(target)
    for (const r of await events.index('room_target').getAll([rid, target.id]))
      if (r.type === 'edit' && !r.redacted) await stripExisting(r)
  }
  // A purge deletes its sender's own messages: the ones it lists, or the ones its range covers.
  const purge = ev.type === 'purge' ? readPurge(wire.c) : null
  if (purge) {
    const hit: EventRecord[] = []
    if (purge.ids) {
      for (const x of purge.ids) {
        const r = await events.get(x)
        if (r && r.room === rid) hit.push(r)
      }
    } else {
      const range = IDBKeyRange.bound([rid, ev.sender, ''], [rid, ev.sender, '￿'])
      let cursor = await events.index('room_sender_sort').openCursor(range, 'prev')
      for (let seen = 0; cursor && seen < ctx.lim.walk; seen++) {
        hit.push(cursor.value)
        cursor = await cursor.continue()
      }
    }
    for (const r of hit) {
      if (r.type !== 'msg' || r.redacted || !mayRedact(rec, r)) continue
      const at = { id: r.id, ts: r.wire.ev.ts, author: r.sender, thread: r.thread ?? null }
      if (!purgeNames(purge, ev.ts, at)) continue
      freed.push(...(r.atts ?? []))
      await stripExisting(r)
      for (const e of await events.index('room_target').getAll([rid, r.id]))
        if (e.type === 'edit' && !e.redacted) await stripExisting(e)
    }
  }
  const children = tx.objectStore('children')
  for (const p of ev.prev) await children.put({ parent: p, child: id })
  const hasChild = (await children.count(childRange(id))) > 0
  const known = new Set(parents.map(r => r.id))
  let ping: PingKind | null = null
  let unread = false
  const c = rec.wire.c
  // A reply in a thread of this conversation is read in its thread: it isn't unread in the
  // conversation, and a ping on it (or a reaction to it) counts for its thread until the thread
  // is read.
  const root =
    ev.type === 'msg'
      ? await dmRootOf(rec, x => events.get(x))
      : ev.type === 'react' && target
        ? await dmRootOf(target, x => events.get(x))
        : null
  if (ev.sender !== ctx.me) {
    if (ev.type === 'msg' && c) {
      unread = true
      const m = c as { mentions?: string[]; fwd?: unknown } | null
      if (m && !m.fwd && m.mentions?.includes(ctx.me)) ping = 'mention'
      else if (reply && replyPings(c)) {
        const r = await events.get(reply)
        if (r && r.room === rid && r.type === 'msg' && r.sender === ctx.me) ping = 'reply'
      }
    } else if (ev.type === 'react' && c && 'on' in c && c.on && target?.sender === ctx.me)
      ping = shownReaction(c) ? 'reaction' : null
  }
  const next: RoomRecord = {
    ...(dmCounts(room, {
      op: 'arrive',
      items: [{ unread, ping: !!ping, thread: root, counted: true }],
    }) ?? room),
    ...frontier(room, id, ev.depth, ev.prev, known, hasChild, ctx.lim),
    maxDepth: Math.max(room.maxDepth, ev.depth),
    count: room.count + 1,
    lastSeq: seq,
    lastTs: ev.type === 'msg' || ev.type === 'call' ? Math.max(room.lastTs, effTs) : room.lastTs,
    bytes: roomBytes + size,
    full: false,
  }
  const keptMove = shouldKeep ? await moveKept(meta, room, rec.sender, ev.ts, 1, size) : null
  if (shouldKeep)
    await moveKeptSets(
      tx.objectStore('kept'),
      kept.sets,
      room,
      rec.wire.c && typeof (rec.wire.c as { ch?: unknown }).ch === 'string'
        ? (rec.wire.c as { ch: string }).ch
        : undefined,
      1,
      size
    )
  const keptTotals =
    shouldKeep || releasedKept
      ? {
          keptCount: ((await meta.get(keptRoomKey(rid))) as number | undefined) ?? 0,
          keptBytes: ((await meta.get(keptRoomBytesKey(rid))) as number | undefined) ?? 0,
        }
      : {}
  await tx.objectStore('rooms').put({ ...next, ...(keptMove ?? {}), ...keptTotals })
  await meta.put(total + 1, TOTAL)
  await meta.put(totalBytes + size, TOTAL_BYTES)
  if (changedPoll) await meta.put(true, dmPollCheck(rid, changedPoll))
  return { status: 'new', rec, ping, unread, freed, thread: root }
}

const sameSender = (r: EventRecord, t: Pick<EventRecord, 'sender'>) => r.sender === t.sender

// ----- P2P servers: two layers in one store -----

// A device's chain in a server as this device stored it (meta store): its highest seq and its
// last ACL and content events. Read and written in the transaction that stores an event of it.
export interface DevChain {
  seq: number
  aprev?: string
  cprev?: string
}

export const chainKey = (room: string, dev: string) => `chain2\n${room}\n${dev}`

// A server's evaluation cache (db.ts ServerCache), kept apart from its room record.
export const cacheKey = (room: string) => `cache\n${room}`
export const sumMembersOf = (room: string) => `summ\n${room}\n`
export const sumMemberKey = (room: string, ik: string) => `${sumMembersOf(room)}${ik}`
const sumMembersRange = (room: string) =>
  IDBKeyRange.bound(sumMembersOf(room), `${sumMembersOf(room)}\uffff`)

type MetaRead = {
  get(k: string): Promise<unknown>
  getAll(q: IDBKeyRange): Promise<unknown[]>
  getAllKeys(q: IDBKeyRange): Promise<IDBValidKey[]>
}
// The meta store of a database, for readCache.
export const metaOf = (db: P2pDatabase): MetaRead => ({
  get: k => db.get('meta', k),
  getAll: q => db.getAll('meta', q),
  getAllKeys: q => db.getAllKeys('meta', q),
})
// A server room's summary cache as written (or `kept`, the one an older build kept in the room
// record), its members gathered from their keys.
export const readCache = async (meta: MetaRead, room: string, kept?: ServerCache | null) => {
  const c = ((await meta.get(cacheKey(room))) as ServerCache | undefined) ?? kept ?? undefined
  if (!c?.split) return c
  const range = sumMembersRange(room)
  const [keys, vals] = await Promise.all([meta.getAllKeys(range), meta.getAll(range)])
  const at = sumMembersOf(room).length
  const members: Summary['members'] = {}
  keys.forEach((k, i) => {
    members[String(k).slice(at)] = vals[i] as Summary['members'][string]
  })
  return { ...c, sum: { ...c.sum, members } }
}
// Every key of a room's summary cache.
export const dropCache = async (
  meta: { delete(q: IDBKeyRange | string): Promise<unknown> },
  room: string
) => {
  await meta.delete(cacheKey(room))
  await meta.delete(sumMembersRange(room))
}

export interface ServerInsert {
  // Original receipt of a previously held event. Storage quotas still use admission time.
  firstSeen?: number
  contentRules?: number
  me: string
  // The room's verdict on the event: an admitted ACL event carries its admission order and
  // record, and the events of a server of unknown rules are stored unchecked.
  verdict: Admitted
  // Our own event: the device chain must still be where it was read when the event was built.
  local?: { chain: DevChain | null }
  // Content caps (per room and for every server together) and shares; ACL events always fit,
  // and so do the events of a server of unknown rules (stored unchecked) up to
  // `unknownEvents` and `unknownBytes`.
  lim: StoreLimits
  // Active explicit kept sets. When omitted, the writer reads the sets from the database.
  kept?: KeptPolicy
}

export type ServerInserted = Inserted | { status: 'stale' }

// Rooms of `kind` marked full that are under every running limit again (raised since they
// filled): no longer full. A server of rules this build doesn't know (`unknown`) is judged as its
// events are stored. Returns their ids.
export const refitFull = async (
  db: P2pDatabase,
  kind: RoomRecord['kind'],
  caps: DagLimits,
  unknown: (r: RoomRecord) => boolean = () => false
) => {
  const tx = db.transaction(['rooms', 'meta'], 'readwrite')
  const rooms = tx.objectStore('rooms')
  const meta = tx.objectStore('meta')
  const num = async (k: string) => ((await meta.get(k)) as number | undefined) ?? 0
  const dm = kind === 'dm'
  const events = await num(dm ? TOTAL : SERVER_TOTAL)
  const content =
    events - (dm ? 0 : await num(SERVER_ACL)) - (await num(dm ? KEPT_DM_TOTAL : KEPT_SERVER_TOTAL))
  const totalCap = dm ? caps.totalCap : caps.serverCap
  const totalMax = dm ? caps.totalBytes : caps.serverBytes
  const bytes =
    (await num(dm ? TOTAL_BYTES : SERVER_TOTAL_BYTES)) -
    (await num(dm ? KEPT_DM_BYTES : KEPT_SERVER_BYTES))
  const out: string[] = []
  for (const r of await rooms.getAll()) {
    if (!r.full || r.kind !== kind) continue
    // Unknown rules: every event counts, up to what is stored of such a server.
    const u = !dm && unknown(r)
    const count = u ? r.count : r.count - (dm ? 0 : (r.acount ?? 0)) - (r.keptCount ?? 0)
    const fullWhy = budget(
      [count, u ? events : content],
      [Math.max(0, (r.bytes ?? 0) - (r.keptBytes ?? 0)), Math.max(0, bytes)],
      [u ? caps.unknownEvents : caps.roomCap, totalCap],
      [u ? caps.unknownBytes : caps.roomBytes, totalMax]
    )
    if (fullWhy) {
      if (r.fullWhy !== fullWhy) await rooms.put({ ...r, fullWhy })
      continue
    }
    await rooms.put({ ...r, full: false })
    out.push(r.id)
  }
  await tx.done
  return out
}

// Bytes of content bodies (and their search rows) each sender has stored in a room (eviction
// picks the largest), in `meta`.
export const heldKey = (room: string, ik: string) => `held\n${room}\n${ik}`
const heldAdd = async (
  meta: { get(k: string): Promise<unknown>; put(v: unknown, k: string): Promise<unknown> },
  room: string,
  ik: string,
  n: number
) => {
  if (!n) return
  const k = heldKey(room, ik)
  const cur = await meta.get(k)
  await meta.put(Math.max(0, (typeof cur === 'number' ? cur : 0) + n), k)
}

// The sender's share of the room's and of every server's content budget, over the day
// before `now`: whether one more event of `size` bytes fits, and the buckets to write if stored.
// A purge also counts against the sender's purges of the room that day (`purges`).
const shareOf = async (
  get: (k: string) => Promise<unknown>,
  room: string,
  sender: string,
  size: number,
  now: number,
  lim: StoreLimits,
  purge: boolean
): Promise<{ ok: boolean; room: Share; server: Share; purges: Share | null }> => {
  const { dag, share } = lim
  const rs = shareLive(await get(shareKey(room, sender)), now, share)
  const ss = shareLive(await get(shareKey(null, sender)), now, share)
  const ps = purge ? shareLive(await get(purgeShareKey(room, sender)), now, share) : null
  const ok =
    withinShare(rs, size, share.room, dag.roomCap, dag.roomBytes) &&
    withinShare(ss, size, share.server, dag.serverCap, dag.serverBytes) &&
    (ps === null || shareTotal(ps).n < PURGE_PER_DAY)
  return { ok, room: rs, server: ss, purges: ps }
}

// Whether content of `sender` of `size` bytes fits its share now (checked before admission; the
// insert checks again).
export const withinShareNow = async (
  db: P2pDatabase,
  room: string,
  sender: string,
  size: number,
  now: number,
  lim: StoreLimits,
  purge: boolean
) => (await shareOf(k => db.get('meta', k), room, sender, size, now, lim, purge)).ok

// A message's or an edit's search rows taken out (it is dropped or purged). Returns the bytes.
const unindexOne = (
  st: SearchWrite,
  events: EventRead,
  r: EventRecord,
  cut: Cut,
  form: SearchForm
) =>
  r.type === 'msg'
    ? unindex(st, events, r, cut, form)
    : r.type === 'edit'
      ? unindexEdit(st, events, r, cut, form)
      : Promise.resolve(0)

// The same for content about to be deleted: messages first, then edits; held bytes come off their
// authors.
export const unindexAll = async (
  st: SearchWrite,
  events: EventRead,
  meta: Parameters<typeof heldAdd>[0] | null,
  room: string,
  ids: readonly string[],
  cut: Cut,
  form: SearchForm = PLAIN_FORM
) => {
  const recs: EventRecord[] = []
  for (const id of ids) {
    const e = await events.get(id)
    if (e?.room === room) recs.push(e)
  }
  let bytes = 0
  for (const e of [...recs.filter(r => r.type === 'msg'), ...recs.filter(r => r.type !== 'msg')]) {
    const n = await unindexOne(st, events, e, cut, form)
    if (meta && !e.kept) await heldAdd(meta, room, e.sender, -n)
    bytes += n
  }
  return bytes
}

// The ACL events of an adopted checkpoint (acl_room_checkpoint.ts), in its order: stored without
// their records and marked as an import is (`imp`), so a start before verification ended checks
// each one whole and decides it again. Those stored already stay as they are.
export const putAdopted = async (
  db: P2pDatabase,
  room: string,
  rows: readonly { id: string; wire: WireV2; aseq: number }[],
  receivedAt: number
) => {
  for (let at = 0; at < rows.length; at += 500) {
    const tx = db.transaction(['rooms', 'events', 'meta'], 'readwrite')
    const events = tx.objectStore('events')
    const meta = tx.objectStore('meta')
    let r = await tx.objectStore('rooms').get(room)
    if (!r || r.kind !== 'server') {
      tx.abort()
      return
    }
    let n = 0
    let bytes = 0
    for (const { id, wire, aseq } of rows.slice(at, at + 500)) {
      if (await events.get(id)) continue
      const ev = wire.ev
      const seq = r.lastSeq + 1 + n
      const effTs = effTsOf(ev.ts, receivedAt, [])
      await events.put({
        id,
        room,
        type: ev.t,
        sender: ev.a,
        wire: wire as unknown as Wire,
        depth: aseq,
        effTs,
        sortKey: sortKeyOf(effTs, aseq, id),
        receivedAt,
        seq,
        redacted: false,
        layer: 'a',
        dev: ev.dev,
        dseq: ev.seq,
        aseq,
        imp: true,
      })
      const ck = chainKey(room, ev.dev)
      const chain = (await meta.get(ck)) as DevChain | undefined
      if (ev.seq >= (chain?.seq ?? -1))
        await meta.put({ ...chain, seq: ev.seq, aprev: id } satisfies DevChain, ck)
      n++
      bytes += storedSize(wire as unknown as Wire)
    }
    r = await moveCounts(meta, { ...r, lastSeq: r.lastSeq + n }, { n, acl: n, bytes })
    await tx.objectStore('rooms').put(r)
    await tx.done
  }
}

const serverWrite = (db: P2pDatabase, local?: ServerInsert['local']) => {
  const stores = ['rooms', 'events', 'children', 'meta', 'dropped', 'search', 'kept'] as const
  return db.transaction(local ? [...stores, 'outbox' as const] : stores, 'readwrite')
}

type ServerWrite = ReturnType<typeof serverWrite>

export const insertServer = async (
  db: P2pDatabase,
  room: string,
  id: string,
  wire: CheckedWire2,
  receivedAt: number,
  ctx: ServerInsert
): Promise<ServerInserted> => {
  const tx = serverWrite(db, ctx.local)
  const rooms = tx.objectStore('rooms')
  try {
    const result = await insertServerRow(
      db,
      tx,
      await rooms.get(room),
      r => rooms.put(r),
      tx.objectStore('meta'),
      room,
      id,
      wire,
      receivedAt,
      ctx
    )
    if (ctx.local && result.status === 'new') {
      await tx.objectStore('outbox').put({ id, room, created: receivedAt, deliveredTo: [] })
    }
    await tx.done
    return result
  } catch (e) {
    await abortWrite(tx)
    throw e
  }
}

async function abortWrite(tx: ServerWrite | InsertTx) {
  try {
    tx.abort()
  } catch {
    /* The browser may already have aborted it. */
  }
  await tx.done.catch(() => {})
}

export interface PeerRow {
  id: string
  wire: CheckedWire2
  verdict: Admitted
}

type PeerWire = Pick<PeerRow, 'id' | 'wire'>

// A normal run needs no body restore, pending-parent release or immediate purge.
// A parent in this answer counts only if it precedes its child.
async function readyRows(
  events: {
    get(id: string): Promise<EventRecord | undefined>
    getKey(id: string): Promise<unknown>
    index(name: 'room_target'): { getKey(key: [string, string]): Promise<unknown> }
  },
  dropped: { getKey(key: string): Promise<unknown> },
  room: string,
  rows: PeerWire[]
) {
  const ids = new Set<string>()
  const parents = new Set<string>()
  const tests: Promise<unknown>[] = []
  for (const { id, wire } of rows) {
    if (ids.has(id)) {
      await Promise.all(tests)
      return false
    }
    for (const p of wire.ev.ap ?? []) if (!ids.has(p)) parents.add(p)
    ids.add(id)
    tests.push(events.getKey(id), dropped.getKey(id))
    if (wire.ev.L === 'c') tests.push(events.index('room_target').getKey([room, id]))
  }
  const [held, acl] = await Promise.all([
    Promise.all(tests),
    Promise.all([...parents].map(p => events.get(p))),
  ])
  return (
    held.every(k => k === undefined) &&
    acl.every(r => r?.room === room && (r.aseq !== undefined || r.layer === 'a'))
  )
}

export function peerRowsReady(db: P2pDatabase, room: string, rows: PeerWire[]) {
  const tx = db.transaction(['events', 'dropped'])
  return readyRows(tx.objectStore('events'), tx.objectStore('dropped'), room, rows)
}

export type NewEvent = Extract<Inserted, { status: 'new' }>

// Counts, shares and the device chain include every preceding row in this transaction.
// Flush their final values once. A storage error rolls the whole run back for individual retry.
export async function insertPeerRows(
  db: P2pDatabase,
  room: string,
  rows: PeerRow[],
  now: number,
  ctx: Pick<ServerInsert, 'me' | 'lim' | 'contentRules'>
): Promise<NewEvent[] | null> {
  const tx = serverWrite(db)
  const rooms = tx.objectStore('rooms')
  const meta = tx.objectStore('meta')
  const values = new Map<string, unknown>()
  const dirty = new Set<string>()
  const pending: MetaRW = {
    async get(key) {
      if (!values.has(key)) values.set(key, await meta.get(key))
      return values.get(key)
    },
    async put(value, key) {
      values.set(key, value)
      dirty.add(key)
    },
  }
  const out: NewEvent[] = []
  try {
    if (!(await readyRows(tx.objectStore('events'), tx.objectStore('dropped'), room, rows))) {
      await tx.done
      return null
    }
    let r = await rooms.get(room)
    for (const { id, wire, verdict } of rows) {
      const result = await insertServerRow(
        db,
        tx,
        r,
        async next => {
          r = next
        },
        pending,
        room,
        id,
        wire,
        now,
        { ...ctx, verdict }
      )
      if (result.status !== 'new') {
        await abortWrite(tx)
        return null
      }
      out.push(result)
    }
    // A late root may also have shortened a reply earlier in this very batch.
    // Matching the committed rows prevents a transient alert from becoming a saved ping.
    if (out.some(row => row.shortened)) {
      const batch = new Map(out.map(({ rec }) => [rec.id, rec]))
      for (const row of out)
        for (const [id, at] of row.shortened ?? []) {
          const rec = batch.get(id)
          if (rec) shorten(rec, at)
        }
    }
    if (r) await rooms.put(r)
    await Promise.all([...dirty].map(k => meta.put(values.get(k), k)))
    await tx.done
    return out
  } catch (e) {
    await abortWrite(tx)
    throw e
  }
}

const insertServerRow = async (
  db: P2pDatabase,
  tx: ServerWrite,
  r: RoomRecord | undefined,
  putRoom: (r: RoomRecord) => Promise<unknown>,
  meta: MetaRW,
  room: string,
  id: string,
  wire: CheckedWire2,
  receivedAt: number,
  ctx: ServerInsert
): Promise<ServerInserted> => {
  const events = tx.objectStore('events')
  const have = await events.get(id)
  if (have && !have.unreadable) {
    return { status: 'dup', rec: have }
  }
  if (!r || r.kind !== 'server') {
    return { status: 'invalid', why: 'auth' }
  }
  const { verdict } = ctx
  const unknown = verdict.s === 'U'
  const aseq = verdict.s === 'A' ? verdict.aseq : undefined
  const ev = wire.ev
  const ck = chainKey(room, ev.dev)
  const chain = ((await meta.get(ck)) as DevChain | undefined) ?? null
  if (
    ctx.local &&
    ((chain?.seq ?? -1) !== (ctx.local.chain?.seq ?? -1) ||
      chain?.cprev !== ctx.local.chain?.cprev ||
      chain?.aprev !== ctx.local.chain?.aprev)
  ) {
    return { status: 'stale' }
  }
  const acl = ev.L === 'a'
  const total = ((await meta.get(SERVER_TOTAL)) as number | undefined) ?? 0
  const totalBytes = ((await meta.get(SERVER_TOTAL_BYTES)) as number | undefined) ?? 0
  const size = storedSize(wire as unknown as Wire)
  const roomBytes = r.bytes ?? 0
  const keptRows = await tx.objectStore('kept').getAll()
  const kept = ctx.kept ?? keptPolicyFromRows(keptRows)
  const c = wire.c as Record<string, unknown> | null
  const channel = typeof c?.ch === 'string' ? c.ch : undefined
  const keptDecision = await decideKept(
    meta,
    kept.sets,
    r,
    {
      sender: ev.a,
      effTs: ev.ts,
      wire,
      layer: ev.L,
      redacted: c === null,
    },
    size,
    ctx.lim,
    channel
  )
  if (keptDecision.full) {
    if (!r.full || r.fullWhy !== keptDecision.full)
      await putRoom({ ...r, full: true, fullWhy: keptDecision.full })
    return { status: 'full', why: keptDecision.full }
  }
  const cc = await contentCounts(meta, r)
  const dag = ctx.lim.dag
  const full =
    acl && !unknown
      ? null
      : keptDecision.keep
        ? null
        : budget(
            unknown ? [r.count, total] : [cc.room, cc.total],
            [
              Math.max(0, roomBytes - (r.keptBytes ?? 0)),
              Math.max(
                0,
                totalBytes - (((await meta.get(KEPT_SERVER_BYTES)) as number | undefined) ?? 0)
              ),
            ],
            [unknown ? dag.unknownEvents : dag.roomCap, dag.serverCap],
            [unknown ? dag.unknownBytes : dag.roomBytes, dag.serverBytes],
            size
          )
  if (full) {
    if (!r.full || r.fullWhy !== full) await putRoom({ ...r, full: true, fullWhy: full })
    return { status: 'full', why: full }
  }
  // Someone else's content counts against its share; past it, not stored for now (no strike).
  const share =
    !acl && !unknown && ev.a !== ctx.me && !keptDecision.matched
      ? await shareOf(k => meta.get(k), room, ev.a, size, receivedAt, ctx.lim, ev.t === 'purge')
      : null
  if (share && !share.ok) {
    return { status: 'quota' }
  }
  const prev = acl ? [] : (ev.prev ?? [])
  const parents: EventRecord[] = []
  for (const p of prev) {
    const x = await events.get(p)
    if (x && x.room === room) parents.push(x)
  }
  // The core derives content depth from earlier arrivals. ACL lines use admission order.
  const { effTs, depth, sortKey } = position(
    id,
    ev.ts,
    receivedAt,
    ev.a === ctx.me,
    prev.length,
    parents,
    undefined,
    acl ? (aseq ?? 0) : undefined
  )!
  const seq = r.lastSeq + 1
  const tid =
    !acl &&
    c &&
    (TARGETED.includes(ev.t) ||
      (FORUMS_ENABLED && ['fpost', 'vote', 'wedit'].includes(ev.t)) ||
      (ev.t === 'publish' && typeof c.on === 'boolean')) &&
    typeof c.target === 'string'
      ? c.target
      : null
  const target = tid ? await events.get(tid) : undefined
  const root = !acl && ev.t === 'msg' && isEventId(c?.thread) ? await events.get(c.thread) : null
  const parent =
    root && root.room === room && root.chan === c?.ch && root.type === 'msg' && !root.thread
      ? root
      : target?.room === room && (target.type === 'msg' || target.type === 'fcopy')
        ? target
        : null
  // A post's timer is immutable. Never use the current policy for an edit.
  const firstSeen = Math.min(receivedAt, ctx.firstSeen ?? receivedAt, have?.receivedAt ?? Infinity)
  const own = verdict.s === 'C' ? expiresMs(ev.ts, firstSeen, verdict.timer) : undefined
  const until = Math.min(
    own ?? Infinity,
    parent?.disappearAt ?? Infinity,
    have?.disappearAt ?? Infinity
  )
  // An edit of a message purged here by its author goes without its body too.
  const gone = ev.t === 'edit' && !!target?.purged && target.sender === ev.a && c !== null
  const stored = gone ? redacted(wire as unknown as Wire) : (wire as unknown as Wire)
  const isRedacted = c === null || gone
  const rec: EventRecord = {
    id,
    room,
    type: ev.t,
    sender: ev.a,
    wire: stored,
    depth,
    effTs,
    sortKey,
    receivedAt: firstSeen,
    seq,
    redacted: isRedacted,
    layer: ev.L,
    ...(keptDecision.keep && !isRedacted ? { kept: true } : {}),
    dev: ev.dev,
    dseq: ev.seq,
  }
  if (Number.isFinite(until)) rec.disappearAt = until
  if (verdict.s === 'C' && verdict.copyReceipt) {
    rec.copyReceipt = verdict.copyReceipt
    const prior = await events.index('room_copy').get([room, rec.copyReceipt, 'fcopy'])
    if (prior) {
      shorten(rec, prior.disappearAt)
      if (ev.t === 'fedit') rec.target = prior.id
    }
  }
  if (!acl && ctx.contentRules !== undefined) rec.contentRules = ctx.contentRules
  if (acl && aseq !== undefined) rec.aseq = aseq
  // A record decided against a checkpoint not verified yet isn't kept (a start decides it again).
  if (acl && verdict.s === 'A' && !verdict.prov) rec.acl = verdict.rec
  if (!acl && typeof c?.ch === 'string') rec.chan = c.ch
  // Aimed at an event of another room held here: what we hold decides it, not the wire, so the
  // relay may be honest: refused, no strike.
  if (tid && target?.room !== undefined && target.room !== room) {
    return { status: 'rejected', why: 'target' }
  }
  if (tid) rec.target = tid
  if (gone) rec.purged = true
  // Its target was evicted for space: it waits with it until the target is viewed.
  if (gone && target?.evicted) rec.evicted = true
  const reply = !acl && ev.t === 'msg' && typeof c?.reply === 'string' ? c.reply : undefined
  if (reply) rec.reply = reply
  if (!acl && ev.t === 'msg' && isEventId(c?.thread)) rec.thread = c.thread
  const atts = isRedacted ? [] : filesOf(ev.t, stored.c)
  if (atts.length) Object.assign(rec, withFiles(rec, atts))
  await events.put(rec)
  // A valid reply or edit can arrive first. Clamp the two levels of references in the
  // same transaction as the post. Never follow arbitrary chains of user-provided ids.
  const shortened: [string, number][] = []
  if (rec.disappearAt !== undefined && (ev.t === 'msg' || ev.t === 'fcopy')) {
    const effects = async (post: EventRecord) => {
      for (const e of await events.index('room_target').getAll([room, post.id])) {
        if (e.layer !== 'c' || !shorten(e, post.disappearAt)) continue
        shortened.push([e.id, post.disappearAt!])
        await events.put(e)
      }
    }
    await effects(rec)
    if (rec.copyReceipt) {
      // An edit refers to the source, so it can arrive before the receiving
      // room has a local post id. Bound every delivery of this publication.
      const range = IDBKeyRange.bound(
        [room, rec.copyReceipt, ''],
        [room, rec.copyReceipt, '\uffff']
      )
      for (
        let cur = await events.index('room_copy').openCursor(range);
        cur;
        cur = await cur.continue()
      ) {
        const row = cur.value
        if (row.id === rec.id || !shorten(row, rec.disappearAt)) continue
        shortened.push([row.id, rec.disappearAt])
        await events.put(row)
        if (row.type === 'fcopy') await effects(row)
      }
    }
    if (!rec.thread && ev.t === 'msg') {
      const range = IDBKeyRange.bound([room, id, ''], [room, id, '\uffff'])
      for (const reply of await events.index('room_thread_sort').getAll(range)) {
        if (reply.chan !== rec.chan || !shorten(reply, rec.disappearAt)) continue
        shortened.push([reply.id, rec.disappearAt])
        await events.put(reply)
        await effects(reply)
      }
    }
  }
  // The search index's rows count as the room's storage. An event stored sealed gets keyed rows.
  const indexed =
    !acl && !unknown
      ? await indexEvent(
          tx.objectStore('search'),
          events,
          rec,
          ctx.lim.search,
          searchForm(db, ctx.lim.search.exact)
        )
      : 0
  const storedBytes = (gone ? storedSize(stored) : size) + indexed
  // Only a body eviction can free counts.
  if (!acl && !unknown && !isRedacted && !rec.kept) await heldAdd(meta, room, ev.a, size + indexed)
  const next = answer<DevChain>(core().historyChain(JSON.stringify(chain), id, ev.seq, acl))
  await meta.put(next, ck)
  if (share) {
    const hours = ctx.lim.share
    await meta.put(shareAdd(share.room, receivedAt, size + indexed, hours), shareKey(room, ev.a))
    await meta.put(shareAdd(share.server, receivedAt, size + indexed, hours), shareKey(null, ev.a))
    if (share.purges)
      await meta.put(shareAdd(share.purges, receivedAt, size, hours), purgeShareKey(room, ev.a))
  }
  const known = new Set(parents.map(x => x.id))
  const droppedStore = tx.objectStore('dropped')
  for (const p of prev) if (!known.has(p) && (await droppedStore.get(p))) known.add(p)
  let hasChild = false
  if (!acl) {
    const children = tx.objectStore('children')
    for (const p of prev) await children.put({ parent: p, child: id })
    hasChild = (await children.count(childRange(id))) > 0
  }
  const moved = await moveCounts(
    meta,
    {
      ...r,
      ...frontier(r, id, depth, prev, known, hasChild, dag, acl),
      lastSeq: seq,
      lastTs: !acl && ev.t === 'msg' ? Math.max(r.lastTs, effTs) : r.lastTs,
      // ACL events of a server of known rules are stored whatever the room holds.
      full: acl && !unknown ? r.full : false,
    },
    {
      ...countOf({ layer: ev.L, ...(gone ? { purged: true } : {}) }),
      bytes: storedBytes,
      ...(rec.kept ? { kept: 1, keptBytes: size, keptSender: ev.a, keptTs: ev.ts } : {}),
    }
  )
  if (rec.kept) await moveKeptSets(tx.objectStore('kept'), keptRows, r, channel, 1, size)
  await putRoom(moved)
  return {
    status: 'new',
    rec,
    ping: null,
    unread: false,
    freed: [],
    thread: null,
    ...(shortened.length ? { shortened } : {}),
  }
}

// Applies what the ACL core lets storage drop: each event goes; an ACL event whose
// header stays keeps its core, signature, the content `acl/` keeps, its admission order and record;
// anything else keeps only its id. The room's counts and space come back, and its gaps and heads
// forget the dropped ids. Returns the files of dropped content (they may be deleted here now).
export const dropServer = async (
  db: P2pDatabase,
  room: string,
  drops: Drops,
  cut: IndexCut = LOCAL.search
) => {
  const tx = db.transaction(
    ['events', 'dropped', 'rooms', 'meta', 'children', 'search', 'kept'],
    'readwrite'
  )
  const events = tx.objectStore('events')
  const dropped = tx.objectStore('dropped')
  const meta = tx.objectStore('meta')
  const keptRows = await tx.objectStore('kept').getAll()
  const header = new Map(drops.acl.map(d => [d.id, d.header]))
  let n = 0
  let nAcl = 0
  let bytes = 0
  let keptCount = 0
  let keptBytes = 0
  const freed: string[] = []
  const gone = new Set<string>()
  // Messages, then edits, leave the index first, while everything is still stored.
  const form = searchForm(db, cut.exact)
  bytes += await unindexAll(tx.objectStore('search'), events, meta, room, drops.content, cut, form)
  for (const id of [...drops.acl.map(d => d.id), ...drops.content]) {
    const e = await events.get(id)
    if (!e || e.room !== room) continue
    const w = serverWire(e)
    const out: DroppedRecord = { id, room, layer: w.ev.L }
    if (w.ev.L === 'a' && header.get(id)) {
      out.hdr = { ...headerOf(w), c: headerContent(w.c) }
      if (e.aseq !== undefined) out.aseq = e.aseq
      if (e.acl) out.acl = e.acl
    }
    await dropped.put(out)
    await events.delete(id)
    for (const p of w.ev.prev ?? []) await tx.objectStore('children').delete([p, id])
    gone.add(id)
    const k = countOf(e)
    n += k.n
    nAcl += k.acl
    const size = storedSize(e.wire)
    bytes += size
    if (e.kept && !e.purged) {
      keptCount += 1
      keptBytes += size
      await moveKept(meta, { id: room, kind: 'server' }, e.sender, w.ev.ts, -1, -size)
      await moveKeptSets(
        tx.objectStore('kept'),
        keptRows,
        { id: room, kind: 'server' },
        e.chan,
        -1,
        -size
      )
    }
    if (w.ev.L === 'c' && !e.purged && !e.redacted && !e.kept)
      await heldAdd(meta, room, e.sender, -size)
    if ((!e.redacted && !e.purged) || e.disappearAt !== undefined) freed.push(...(e.atts ?? []))
  }
  const rec = await tx.objectStore('rooms').get(room)
  if (rec && gone.size)
    await tx.objectStore('rooms').put({
      ...(await moveCounts(
        meta,
        {
          ...rec,
          heads: rec.heads.filter(h => !gone.has(h.id)),
          missing: rec.missing.filter(m => !gone.has(m)),
          full: false,
        },
        { n: -n, acl: -nAcl, bytes: -bytes }
      )),
      keptCount: Math.max(0, (rec.keptCount ?? 0) - keptCount),
      keptBytes: Math.max(0, (rec.keptBytes ?? 0) - keptBytes),
    })
  await tx.done
  return freed
}

export type PurgeMode = 'purge' | 'evict' | 'expire'

// Purges the bodies of `ids` (a stable cause, a counted self-redaction, or room
// needed), with the edits their authors made of them: each keeps only its header, is never
// served, and its space and files come back. `evict`: bodies that show, evicted for space.
// Returns the ids purged and their files (`mine`: of our own messages).
export const purgeServer = async (
  db: P2pDatabase,
  room: string,
  ids: readonly string[],
  me: string,
  mode: PurgeMode = 'purge',
  cut: IndexCut = LOCAL.search
) => {
  const expire = mode === 'expire'
  const stores = ['events', 'rooms', 'meta', 'search', 'outbox', 'kept'] as const
  const files = ['blobs', 'blob_parts', 'blob_hashes'] as const
  const tx = db.transaction(expire ? ([...stores, ...files] as const) : stores, 'readwrite')
  const events = tx.objectStore('events')
  const meta = tx.objectStore('meta')
  const keptRows = await tx.objectStore('kept').getAll()
  const form = searchForm(db, cut.exact)
  let saved = 0
  let counted = 0
  let keptCount = 0
  let keptBytes = 0
  const done: string[] = []
  const freed: string[] = []
  const mine: string[] = []
  const unavailable = new Set<string>()
  const strip = async (r: EventRecord) => {
    const plan = answer<{
      rewrite: boolean
      expire: boolean
      evict: boolean
      retainFiles: boolean
      counted: boolean
    }>(
      core().historyRemoval(
        mode,
        r.unreadable === true,
        r.disappearAt !== undefined,
        r.purged === true
      )
    )
    if (plan.expire) await tx.objectStore('outbox').delete(r.id)
    if (!plan.rewrite) {
      if (plan.expire) {
        unavailable.add(r.id)
        freed.push(...(r.atts ?? []))
      }
      return
    }
    const next: EventRecord = { ...stripped(r), purged: true }
    delete next.kept
    if (plan.evict) next.evicted = true
    if (plan.retainFiles && r.atts) next.atts = r.atts
    if (plan.expire) {
      delete next.evicted
      next.expired = true
    }
    if (!plan.counted) {
      freed.push(...(r.atts ?? []))
      await events.put(next)
      if (r.kept) {
        keptCount += 1
        keptBytes += storedSize(r.wire)
        await moveKept(
          meta,
          { id: room, kind: 'server' },
          r.sender,
          r.wire.ev.ts,
          -1,
          -storedSize(r.wire)
        )
        await moveKeptSets(
          tx.objectStore('kept'),
          keptRows,
          { id: room, kind: 'server' },
          r.chan,
          -1,
          -storedSize(r.wire)
        )
      }
      done.push(r.id)
      return
    }
    const gain = storedSize(r.wire) - storedSize(next.wire)
    saved += gain
    // A purged record isn't counted, whether or not it had its body.
    counted += 1
    if (!r.redacted && !r.kept) {
      await heldAdd(meta, room, r.sender, -storedSize(r.wire))
      ;(r.sender === me ? mine : freed).push(...(r.atts ?? []))
    } else if (r.kept) {
      keptCount += 1
      keptBytes += storedSize(r.wire)
      await moveKept(
        meta,
        { id: room, kind: 'server' },
        r.sender,
        r.wire.ev.ts,
        -1,
        -storedSize(r.wire)
      )
      await moveKeptSets(
        tx.objectStore('kept'),
        keptRows,
        { id: room, kind: 'server' },
        r.chan,
        -1,
        -storedSize(r.wire)
      )
      ;(r.sender === me ? mine : freed).push(...(r.atts ?? []))
    }
    done.push(r.id)
    // Out of the index before the record goes (an edit while its message's rows are there).
    const ix = await unindexOne(tx.objectStore('search'), events, r, cut, form)
    if (!r.kept) await heldAdd(meta, room, r.sender, -ix)
    saved += ix
    await events.put(next)
  }
  for (const id of ids) {
    const r = await events.get(id)
    if (!r || r.room !== room || r.layer !== 'c' || r.expired || (r.purged && !expire)) continue
    await strip(r)
    for (const x of await events.index('room_target').getAll([room, id]))
      if (x.type === 'edit' && x.layer === 'c' && !x.purged && x.sender === r.sender) await strip(x)
  }
  const rec = await tx.objectStore('rooms').get(room)
  if (rec && done.length)
    await tx.objectStore('rooms').put({
      ...(await moveCounts(meta, { ...rec, full: false }, { n: -counted, bytes: -saved })),
      keptCount: Math.max(0, (rec.keptCount ?? 0) - keptCount),
      keptBytes: Math.max(0, (rec.keptBytes ?? 0) - keptBytes),
    })
  const removed: string[] = []
  if (expire) {
    for (const h of new Set([...freed, ...mine])) {
      if ((await tx.objectStore('blobs').get(h))?.pic?.length) continue
      const held = await events.index('att').getAll(h)
      if (held.some(r => !r.redacted && !r.purged && !unavailable.has(r.id))) continue
      await deleteFile(tx, h)
      removed.push(h)
    }
  }
  await tx.done
  return { done, freed, mine, removed }
}

// A purged body fetched again: the same id, so the same core, and its content
// checked against `ch` by the wire checks. The record gets its body and files back.
export const restoreBody = async (
  db: P2pDatabase,
  room: string,
  id: string,
  wire: WireV2,
  now: number,
  cut: IndexCut,
  limits: Pick<typeof LOCAL, 'dag'>
) => {
  const tx = db.transaction(['events', 'rooms', 'meta', 'search', 'kept'], 'readwrite')
  const events = tx.objectStore('events')
  const meta = tx.objectStore('meta')
  const r = await events.get(id)
  if (!r || r.room !== room || !r.purged || expired(r, now) || wire.c === null) {
    await tx.done
    return null
  }
  const { purged: _p, evicted: _e, ...rest } = r
  const size = storedSize(wire as unknown as Wire)
  const roomRec = await tx.objectStore('rooms').get(room)
  const keptRows = await tx.objectStore('kept').getAll()
  const keptSets = keptPolicyFromRows(keptRows)
  const decision = roomRec
    ? await decideKept(
        meta,
        keptSets.sets,
        roomRec,
        {
          sender: r.sender,
          effTs: r.effTs,
          wire,
          layer: r.layer,
          redacted: false,
        },
        size,
        limits,
        r.chan
      )
    : { matched: false, keep: false, automatic: false }
  if (decision.full) {
    await tx.done
    return null
  }
  let next: EventRecord = {
    ...rest,
    wire: wire as unknown as Wire,
    redacted: false,
    back: now,
    ...(decision.keep ? { kept: true } : {}),
  }
  const atts = filesOf(r.type, wire.c)
  next = withFiles(next, atts)
  await events.put(next)
  const indexed = await indexEvent(
    tx.objectStore('search'),
    events,
    next,
    cut,
    searchForm(db, cut.exact)
  )
  const grown = size - storedSize(r.wire) + indexed
  if (!decision.keep) await heldAdd(meta, room, r.sender, size + indexed)
  const rec = roomRec
  if (rec)
    await tx.objectStore('rooms').put(
      await moveCounts(meta, rec, {
        n: 1,
        bytes: grown,
        ...(decision.keep
          ? { kept: 1, keptBytes: size, keptSender: r.sender, keptTs: r.wire.ev.ts }
          : {}),
      })
    )
  if (rec && decision.keep)
    await moveKeptSets(tx.objectStore('kept'), keptRows, rec, r.chan, 1, size)
  await tx.done
  return next
}

// Eviction: whose bodies to look at, in order: the senders whose content bodies
// take the most bytes in `room`, or (`room` null: every server's budget is full) summed over
// every server, each in the rooms where it holds the most first. Our own content (`me`) comes
// last: we are the one holder our messages are sure to have.
export const evictionOrder = async (db: P2pDatabase, room: string | null, me: string) => {
  const lo = room === null ? 'held\n' : `held\n${room}\n`
  const range = IDBKeyRange.bound(lo, `${lo}\uffff`)
  const keys = (await db.getAllKeys('meta', range)) as string[]
  const vals = await db.getAll('meta', range)
  return answer<[string, string][]>(
    core().evictionOrder(JSON.stringify(keys), JSON.stringify(vals), me)
  ).map(([room, ik]) => ({ room, ik }))
}

type EvictionLimits = Pick<DagLimits, 'oldestBodies' | 'walk' | 'backGraceMs'>

// The two indexes have the same cursor protocol. The core decides which bodies to
// inspect and when the scan has collected enough. Only the host reads an outbox row.
const scanBodies = async (
  db: P2pDatabase,
  index: 'room_type_sort' | 'room_sender_sort',
  range: IDBKeyRange,
  bytes: number,
  now: number,
  lim: EvictionLimits,
  checkDelivery: (sender: string) => boolean
) => {
  const tx = db.transaction(['events', 'outbox'])
  const outbox = tx.objectStore('outbox')
  const scan = new (core().EvictionScan)(
    index === 'room_type_sort',
    bytes,
    lim.oldestBodies,
    lim.walk,
    lim.backGraceMs,
    now
  )
  try {
    let cur = await tx.objectStore('events').index(index).openCursor(range)
    while (cur && scan.more()) {
      const { id, sortKey, layer, type, back, purged, redacted, kept, sender, wire } = cur.value
      if (kept) {
        cur = await cur.continue()
        continue
      }
      if (scan.consider(JSON.stringify({ id, sortKey, layer, type, back, purged, redacted }))) {
        const box = checkDelivery(sender) ? await outbox.get(id) : undefined
        if (!box || box.deliveredTo.length) scan.take(storedSize(wire))
      }
      cur = await cur.continue()
    }
    await tx.done
  } catch (e) {
    scan.free()
    throw e
  }
  return answer<{ ids: string[]; late: string[]; seen: number; from?: string }>(scan.finish())
}

// Ballot bodies have lower retention priority than messages. Their signed headers remain in
// the DAG and an undelivered local vote stays available for its recipient.
export async function evictableBallots(
  db: P2pDatabase,
  room: string,
  me: string,
  now: number,
  bytes: number,
  lim: EvictionLimits
) {
  const range = IDBKeyRange.bound([room, 'ballot', ''], [room, 'ballot', '￿'])
  const result = await scanBodies(
    db,
    'room_type_sort',
    range,
    bytes,
    now,
    lim,
    sender => sender === me
  )
  return result.ids
}

// The oldest content bodies of `ik` in `room` (in display order across its devices, on the
// sender's index, not a room scan), at least `bytes` of them and at least one, at most
// `oldestBodies`. One walk gives both those outside their grace (`ids`) and those fetched back
// less than `backGraceMs` before `now` (`late`). `seen`: records walked, at most `walk`. `from`: where
// the walk starts (the `from` an earlier walk returned: nothing before it has a body to give).
// `undelivered`: our own, kept while no peer has them. A purge keeps its body: what it names is
// read from it.
export const oldestBodies = async (
  db: P2pDatabase,
  room: string,
  ik: string,
  bytes: number,
  now: number,
  lim: EvictionLimits,
  opts: { from?: string; undelivered?: boolean } = {}
) => {
  const range = IDBKeyRange.bound([room, ik, opts.from ?? ''], [room, ik, '￿'])
  return scanBodies(db, 'room_sender_sort', range, bytes, now, lim, () => opts.undelivered === true)
}

// Recomputes the bytes each sender's content bodies take in a room (a cold start; stored counts
// are rebuilt too).
export const resetHeld = async (db: P2pDatabase, room: string, held: Map<string, number>) => {
  const tx = db.transaction('meta', 'readwrite')
  const lo = `held\n${room}\n`
  for (const k of (await tx.store.getAllKeys(IDBKeyRange.bound(lo, `${lo}\uffff`))) as string[])
    if (!held.has(k.slice(lo.length))) await tx.store.delete(k)
  for (const [ik, b] of held) await tx.store.put(b, heldKey(room, ik))
  await tx.done
}

// An event signed by a since-revoked device is kept only when a stored event signed by a device
// of the same identity that is still good has it as an ancestor: walks the children forward.
export const vouched = async (
  db: P2pDatabase,
  room: string,
  id: string,
  sender: string,
  good: (dev: string) => boolean,
  limit: number
) => {
  const tx = db.transaction(['events', 'children'])
  const events = tx.objectStore('events')
  const children = tx.objectStore('children')
  const seen = new Set([id])
  const queue = [id]
  let steps = 0
  let ok = false
  while (queue.length && steps < limit && !ok) {
    const at = queue.shift() as string
    for (const k of await children.getAllKeys(childRange(at))) {
      const child = k[1]
      if (seen.has(child)) continue
      seen.add(child)
      steps += 1
      const r = await events.get(child)
      if (!r || r.room !== room) continue
      if (r.sender === sender && good(r.wire.ev.dev)) {
        ok = true
        break
      }
      queue.push(child)
    }
  }
  await tx.done
  return ok
}

// Parents of a stored event: `prev`, and for a server event its ACL parents too.
export const parentsOf = (r: EventRecord): string[] => {
  const ev = r.wire.ev as { prev?: string[]; ap?: string[] }
  return [...(ev.prev ?? []), ...(ev.ap ?? [])]
}

// Which of `targets` are `from` or one of their ancestors, walking at most `limit` events.
export const ancestorsAmong = async (
  db: P2pDatabase,
  room: string,
  from: string[],
  targets: Set<string>,
  limit: number
): Promise<Set<string>> => {
  if (!targets.size) return new Set<string>()
  const tx = db.transaction('events')
  const walk = new (core().HistoryWalk)(
    JSON.stringify(from),
    '[]',
    JSON.stringify([...targets]),
    limit,
    Infinity,
    Infinity
  )
  try {
    for (let id = walk.request(); id !== undefined; id = walk.request()) {
      const r = await tx.store.get(id)
      if (r && r.room === room) walk.visit(id, r.depth, JSON.stringify(parentsOf(r)))
    }
    await tx.done
  } catch (e) {
    walk.free()
    throw e
  }
  const [ids] = answer<[string[], boolean]>(walk.finish())
  return new Set(ids)
}

// What a peer is missing: a walk back from `from` that stops at what it has, newest first, at
// most `limit` events and `bytes` of JSON. Returned oldest first, so parents are stored before
// their children. `more` when the walk was cut short.
export const walkBack = async (
  db: P2pDatabase,
  room: string,
  from: string[],
  have: string[],
  limit: number,
  bytes: number,
  walk: number
): Promise<{ events: EventRecord[]; more: boolean }> => {
  const tx = db.transaction('events')
  const walker = new (core().HistoryWalk)(
    JSON.stringify(from),
    JSON.stringify(have),
    'null',
    walk,
    limit,
    bytes
  )
  const rows = new Map<string, EventRecord>()
  try {
    for (let id = walker.request(); id !== undefined; id = walker.request()) {
      const r = await tx.store.get(id)
      if (!r || r.room !== room) continue
      walker.visit(
        id,
        r.depth,
        JSON.stringify(r.wire.ev.prev ?? []),
        r.purged ? undefined : JSON.stringify(r.wire).length
      )
      if (!r.purged) rows.set(id, r)
    }
    await tx.done
  } catch (e) {
    walker.free()
    throw e
  }
  const [ids, more] = answer<[string[], boolean]>(walker.finish())
  return { events: ids.map(id => rows.get(id)!), more }
}

// Stored events by id, in this room only.
export const getEvents = async (db: P2pDatabase, room: string, ids: string[]) => {
  const tx = db.transaction('events')
  const out: EventRecord[] = []
  for (const id of ids) {
    const r = await tx.store.get(id)
    if (r && r.room === room) out.push(r)
  }
  await tx.done
  return out
}
