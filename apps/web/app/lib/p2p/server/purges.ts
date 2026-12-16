import * as views from './views'
import type { LogEvent } from '../../audit_format'
import { isRecord } from '../../bytes'
import { mayDelete } from '../acl/rules'
import { type Via, viaField } from '../automation_via'
import { getEvents } from '../dag'
import { serverWire, type EventRecord } from '../db'
import {
  PURGE_AUTHORS,
  PURGE_PACE_TEXT,
  PURGE_WALK,
  purgeBody,
  purgePaced,
  type PurgeCount,
  purgeNames,
  readPurge,
  type Purge,
  type PurgeReq,
} from '../purge'
import { chanFactsOf, isOwner, outranks, timedOut } from '../state'
import type { ServerCtx } from './context'
import { ServerError } from './types'

// Deleting many messages of a room's channel at once: signing a purge, counting what one would
// delete here, and the purges of a stretch of time for the moderation log.

const NONE_TEXT = 'There are no messages here you can delete'

const mayRemove = (cx: ServerCtx, room: string, ch: string, sender: string) => {
  const s = cx.sumOf(room)
  return (
    sender === cx.me ||
    isOwner(s, cx.me) ||
    (mayDelete(chanFactsOf(s), cx.me, ch, timedOut(s, cx.me, cx.clock.now())) &&
      outranks(s, cx.me, sender))
  )
}

const targetOf = (r: EventRecord) => ({
  id: r.id,
  ts: serverWire(r).ev.ts,
  author: r.sender,
  thread: r.thread ?? null,
})

// The messages of `ch` held here that `purge` signed at `at` names, newest first, looking at no
// more than `PURGE_WALK` records.
async function named(cx: ServerCtx, room: string, ch: string, purge: Purge, at: number) {
  if (purge.ids) {
    const recs = await getEvents(cx.db, room, [...purge.ids])
    return { recs: recs.filter(r => r.type === 'msg' && r.chan === ch), cut: false }
  }
  const range = IDBKeyRange.bound([room, ch, ''], [room, ch, '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_chan_sort')
    .openCursor(range, 'prev')
  const recs: EventRecord[] = []
  let seen = 0
  while (cursor && seen < PURGE_WALK) {
    const r = cursor.value
    if (r.type === 'msg' && purgeNames(purge, at, targetOf(r))) recs.push(r)
    seen += 1
    cursor = await cursor.continue()
  }
  return { recs, cut: cursor !== null }
}

// How many messages a purge of `req` would delete among those held here that show.
export async function purgeCount(
  cx: ServerCtx,
  room: string,
  ch: string,
  req: PurgeReq
): Promise<PurgeCount> {
  const purge = readPurge(purgeBody(req))
  if (!purge) return { held: 0, more: false }
  const { recs, cut } = await named(cx, room, ch, purge, cx.clock.now())
  const mine = recs.filter(r => !r.redacted && mayRemove(cx, room, ch, r.sender))
  const shown = await cx.host.display(
    room,
    mine.map(r => r.id)
  )
  const held = mine.filter((_, i) => shown[i] && !shown[i]!.hidden).length
  return { held, more: cut || !!purge.range }
}

// Signs a purge of `ch`, for the automation doc `via` when a runner signs it. Listed messages we
// may not delete are left out; a range is signed as asked, and every device decides message by
// message what it may delete.
export function purge(cx: ServerCtx, room: string, ch: string, req: PurgeReq, via?: Via) {
  return cx.locked(room, async () => {
    const sum = cx.sumOf(room)
    if (!sum.channels[ch] || !views.canViewCh(cx, room, ch))
      throw new ServerError('Channel not found')
    let ids = req.ids
    if (ids) {
      const recs = await getEvents(cx.db, room, ids)
      ids = recs
        .filter(r => r.type === 'msg' && r.chan === ch && mayRemove(cx, room, ch, r.sender))
        .map(r => r.id)
      if (!ids.length) throw new ServerError(NONE_TEXT)
    }
    const body = { ...purgeBody(ids ? { ...req, ids } : req), ch, ...viaField(via) }
    if (!purgePaced(cx.db, cx.clock.now())) throw new ServerError(PURGE_PACE_TEXT)
    const id = await cx.emitNow(room, 'purge', () => body, { L: 'c' })
    for (const target of ids ?? []) {
      cx.sync.redactWaiting(room, target)
      const o = await cx.db.get('outbox', target)
      if (o?.failed) await cx.db.delete('outbox', target)
    }
    return id
  })
}

// The purges that took effect between two times (`lo` up to, not including, `hi`), newest first,
// as the moderation log lists them: how many held messages each hides and whose they were.
export async function purgeLog(
  cx: ServerCtx,
  room: string,
  lo: number,
  hi: number,
  limit: number
): Promise<LogEvent[]> {
  const range = IDBKeyRange.bound([room, 'purge', ''], [room, 'purge', '￿'])
  let cursor = await cx.db
    .transaction('events')
    .store.index('room_type_sort')
    .openCursor(range, 'prev')
  const recs: EventRecord[] = []
  while (cursor && recs.length < limit) {
    const r = cursor.value
    if (r.effTs < lo) break
    if (r.effTs < hi && r.chan && views.canViewCh(cx, room, r.chan)) recs.push(r)
    cursor = await cursor.continue()
  }
  const out: LogEvent[] = []
  for (const r of recs) {
    const w = serverWire(r)
    const p = readPurge(w.c)
    const ch = r.chan
    if (!p || !ch) continue
    const [own] = await cx.host.display(room, [r.id])
    if (!own || own.hidden) continue
    const { recs: hit, cut } = await named(cx, room, ch, p, w.ev.ts)
    const shown = await cx.host.display(
      room,
      hit.map(x => x.id)
    )
    const gone = hit.filter((_, i) => {
      const h = shown[i]?.hidden
      return h?.why === 'redacted' && h.by === r.id
    })
    if (!gone.length) continue
    const byAuthor = new Map<string, number>()
    for (const x of gone) byAuthor.set(x.sender, (byAuthor.get(x.sender) ?? 0) + 1)
    const authors = [...byAuthor].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))
    out.push({
      id: r.id,
      t: 'purge',
      a: r.sender,
      at: r.effTs,
      aseq: -1,
      c: {
        ch,
        ...(p.thread ? { thread: p.thread } : {}),
        ...(isRecord(w.c) && isRecord(w.c.via) ? { via: w.c.via } : {}),
        count: gone.length,
        more: cut || !!p.range,
        authors: authors.slice(0, PURGE_AUTHORS).map(([ik]) => ik),
        more_authors: Math.max(0, authors.length - PURGE_AUTHORS),
      },
    })
  }
  return out
}
