import type { EventRecord } from '../db'
import type { NewEvent } from '../dag'
import { mayKeepCopy, shorten } from '../disappear'
import { answer, core, type ServerTimers } from '../core_load'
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
  timers: ServerTimers
  wake: unknown
  next: number
}
const queues = new WeakMap<Rt, Queue>()

export function stopTimers(cx: ServerCtx, rt: Rt) {
  const q = queues.get(rt)
  if (q && q.wake !== null) cx.clock.clear(q.wake)
  q?.timers.free()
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
  const { due, next } = answer<{ due: string[]; next: number | null }>(
    q.timers.sweep(cx.clock.now())
  )
  if (due.length) {
    cx.sync.expireWaiting(room, new Set(due))
    // Remove search terms, bodies, attachments and delivery retries together. Preserve
    // the signed headers that other events cite, with a permanent refusal to restore.
    await cx.purge(room, due, 'expire')
    if (queues.get(rt) !== q) return
    q.timers.committed(JSON.stringify(due))
    cx.changed(room)
  }
  if (next !== null) arm(cx, room, rt, q, next)
}

export function noteDeadline(cx: ServerCtx, added: NewEvent) {
  const r = added.rec
  if (r.disappearAt === undefined) return
  const rt = cx.ensureRt(r.room)
  let q = queues.get(rt)
  if (!q) queues.set(rt, (q = { timers: new (core().ServerTimers)(), next: Infinity, wake: null }))
  const keep = (id: string, at: number) => {
    arm(cx, r.room, rt, q, q.timers.note(id, at))
  }
  keep(r.id, r.disappearAt)
  for (const [id, at] of added.shortened ?? []) keep(id, at)
}

// Only changed rows cross back. Persist the repairs before opening cold history.
type Repair = { id: string; deadline?: number; copyReceipt?: string; target?: string }

export async function restoreTimers(
  cx: ServerCtx,
  room: string,
  queue: ServerTimers,
  timers: readonly [string, number][] = [],
  receipts: readonly [string, string][] = []
) {
  const rt = cx.ensureRt(room)
  stopTimers(cx, rt)
  const q: Queue = { timers: queue, next: Infinity, wake: null }
  queues.set(rt, q)
  const { expired, updates } = answer<{ expired: string[]; updates: Repair[] }>(
    queue.restore(JSON.stringify(timers), JSON.stringify(receipts), cx.clock.now())
  )
  for (const id of expired) rt.bodiless.delete(id)
  if (updates.length) {
    const tx = cx.db.transaction('events', 'readwrite')
    for (const update of updates) {
      const r = await tx.store.get(update.id)
      if (!r || r.room !== room || r.unreadable) continue
      shorten(r, update.deadline)
      if (update.copyReceipt !== undefined) r.copyReceipt = update.copyReceipt
      if (r.type === 'fedit' && update.target) r.target = update.target
      await tx.store.put(r)
    }
    await tx.done
  }
  await sweep(cx, room, rt, q)
}
