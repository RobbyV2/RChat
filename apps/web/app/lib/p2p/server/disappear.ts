import type { EventRecord } from '../db'
import type { NewEvent } from '../dag'
import { expired, expiresMs, mayKeepCopy, shorten } from '../disappear'
import type { ServerCtx } from './context'
import type { Rt } from './rt'

// Only these rows can create permanent copies (hooks, automation inputs and pings).
// Consult storage only when a target or thread root could be missing.
export async function durableEvents(cx: ServerCtx, ...groups: EventRecord[][]) {
  const keep = new Set<EventRecord>()
  const get = (id: string) => cx.db.get('events', id)
  for (const r of new Set(groups.flat()))
    if (r.layer !== 'c' || (await mayKeepCopy(r, get))) keep.add(r)
  return keep
}

// The durable source of truth is the event row, including on devices that store the wire
// sealed. This index belongs to just one loaded room and survives no account switch.
interface Queue {
  byId: Map<string, number>
  wake: unknown
  next: number
}
const queues = new WeakMap<Rt, Queue>()

export function stopTimers(cx: ServerCtx, rt: Rt) {
  const q = queues.get(rt)
  if (q && q.wake !== null) cx.clock.clear(q.wake)
  queues.delete(rt)
}

function arm(cx: ServerCtx, room: string, rt: Rt, q: Queue, at: number) {
  if (cx.stopped || cx.rt(room) !== rt || queues.get(rt) !== q || at >= q.next) return
  if (q.wake !== null) cx.clock.clear(q.wake)
  q.next = at
  const wait = Math.min(2_147_000_000, Math.max(0, at - cx.clock.now()))
  q.wake = cx.clock.set(() => {
    q.wake = null
    q.next = Infinity
    if (cx.stopped || cx.rt(room) !== rt || queues.get(rt) !== q) return
    // Invalidate open history and search immediately, even if storage is busy.
    cx.changed(room)
    void cx
      .locked(room, () => sweep(cx, room, rt, q))
      .catch(() => {
        arm(cx, room, rt, q, cx.clock.now() + 5_000)
      })
  }, wait)
}

async function sweep(cx: ServerCtx, room: string, rt: Rt, q: Queue) {
  if (cx.stopped || cx.rt(room) !== rt || queues.get(rt) !== q) return
  const now = cx.clock.now()
  const due: string[] = []
  let next = Infinity
  for (const [id, at] of q.byId) {
    if (at <= now) due.push(id)
    else next = Math.min(next, at)
  }
  if (due.length) {
    cx.sync.expireWaiting(room, new Set(due))
    // Remove search terms, bodies, attachments and delivery retries together. Preserve
    // the signed headers that other events cite, with a permanent refusal to restore.
    await cx.purge(room, due, 'expire')
    for (const id of due) q.byId.delete(id)
    cx.changed(room)
  }
  arm(cx, room, rt, q, next)
}

export function noteDeadline(cx: ServerCtx, added: NewEvent) {
  const r = added.rec
  if (r.disappearAt === undefined) return
  const rt = cx.ensureRt(r.room)
  let q = queues.get(rt)
  if (!q) queues.set(rt, (q = { byId: new Map(), next: Infinity, wake: null }))
  const keep = (id: string, at: number) => {
    const end = Math.min(q.byId.get(id) ?? Infinity, at)
    q.byId.set(id, end)
    arm(cx, r.room, rt, q, end)
  }
  keep(r.id, r.disappearAt)
  for (const [id, at] of added.shortened ?? []) keep(id, at)
}

// Kept only during a cold start. Never keep the bodies in a second collection.
export type Timing = Pick<
  EventRecord,
  | 'id'
  | 'type'
  | 'receivedAt'
  | 'disappearAt'
  | 'expired'
  | 'thread'
  | 'target'
  | 'chan'
  | 'copyReceipt'
> & { sent: number }

export async function restoreTimers(
  cx: ServerCtx,
  room: string,
  rows: ReadonlyMap<string, Timing>,
  timers: readonly [string, number][] = [],
  receipts: readonly [string, string][] = []
) {
  const rt = cx.ensureRt(room)
  stopTimers(cx, rt)
  const q: Queue = { byId: new Map(), next: Infinity, wake: null }
  queues.set(rt, q)
  const changed = new Map<string, number>()
  const cap = (r: Timing, end: number | undefined) => {
    if (end !== undefined && shorten(r, end)) changed.set(r.id, end)
  }
  for (const [id, seconds] of timers) {
    const r = rows.get(id)
    if (r) cap(r, expiresMs(r.sent, Math.min(cx.clock.now(), r.receivedAt), seconds))
  }
  const byCopy = new Map<string, Timing>()
  const index = new Set<string>()
  for (const [id, receipt] of receipts) {
    const r = rows.get(id)
    if (r && r.copyReceipt !== receipt) {
      r.copyReceipt = receipt
      index.add(id)
    }
  }
  for (const r of rows.values()) {
    if (r.type !== 'fcopy' || !r.copyReceipt) continue
    const other = byCopy.get(r.copyReceipt)
    if (!other || (r.disappearAt ?? Infinity) < (other.disappearAt ?? Infinity))
      byCopy.set(r.copyReceipt, r)
  }
  for (const r of rows.values()) {
    const copy = r.copyReceipt && byCopy.get(r.copyReceipt)
    if (copy) {
      cap(r, copy.disappearAt)
      if (r.type === 'fedit' && r.target !== copy.id) {
        r.target = copy.id
        index.add(r.id)
      }
    }
    const root = r.thread && rows.get(r.thread)
    if (root && root.type === 'msg' && !root.thread && root.chan === r.chan)
      cap(r, root.disappearAt)
  }
  for (const r of rows.values()) {
    const t = r.target && rows.get(r.target)
    if (t && (t.type === 'msg' || t.type === 'fcopy')) cap(r, t.disappearAt)
    if (!r.expired && r.disappearAt !== undefined) q.byId.set(r.id, r.disappearAt)
    if (expired(r, cx.clock.now())) rt.bodiless.delete(r.id)
  }
  if (changed.size || index.size) {
    const tx = cx.db.transaction('events', 'readwrite')
    for (const id of new Set([...index, ...changed.keys()])) {
      const r = await tx.store.get(id)
      if (!r || r.room !== room || r.unreadable) continue
      shorten(r, changed.get(id))
      if (index.has(id)) {
        const row = rows.get(id)!
        r.copyReceipt = row.copyReceipt
        if (r.type === 'fedit' && row.target) r.target = row.target
      }
      await tx.store.put(r)
    }
    await tx.done
  }
  await sweep(cx, room, rt, q)
}
