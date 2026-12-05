import { quantumRules } from '../acl/rules'
import { serverWire, type EventRecord } from '../db'
import { SEAL } from '../event_v2'
import { isRemoval } from '../purge'
import type { ServerCtx } from './context'
import type { Rt } from './rt'

// Rules 6: a device's chat is vouched for by its seals (event_v2.ts SEAL), each signed by its
// identity's hybrid key and covering every event its `cprev` chain reaches. A covered event is
// stored `vouched`. A seal whose chain reaches an event not held here leaves a gap that the event
// fills when it comes.

// How a message of a rules-6 room stands: covered by a seal, waiting for one, or past the wait.
export type SealState = 'verified' | 'pending' | 'unverified'

interface Part {
  // Missing predecessors, keyed by device and event, up to the signed successor's sequence.
  gaps: Map<string, number>
  // Our content events since our last seal, and the seal waiting to go.
  owed: number
  // The clock's handle of the seal waiting to go.
  timer: unknown
  // When the latest message not vouched for yet passes the wait, and the wake that shows it.
  due: number
  wake: unknown
}

const parts = new WeakMap<Rt, Part>()
const partOf = (rt: Rt) => {
  let p = parts.get(rt)
  if (!p) parts.set(rt, (p = { gaps: new Map(), owed: 0, timer: null, due: 0, wake: null }))
  return p
}

// The state of a message stored as `rec` in a room of `rules`; none before rules 6.
export const sealState = (
  rec: Pick<EventRecord, 'vouched' | 'receivedAt'>,
  rules: number | null | undefined,
  now: number,
  waitMs: number
): SealState | undefined =>
  !quantumRules(rules)
    ? undefined
    : rec.vouched
      ? 'verified'
      : now - rec.receivedAt < waitMs
        ? 'pending'
        : 'unverified'

export const sealGapKey = (dev: string, id: string) => `${dev}/${id}`

// Keep waiting for missing predecessors across a restart.
export function restoreSealGaps(rt: Rt, gaps: Part['gaps']) {
  partOf(rt).gaps = gaps
}

// Releases a removal to the timeline, storage and event listeners when its seal covers it.
export async function sealsStored(cx: ServerCtx, room: string, recs: EventRecord[]) {
  if (!quantumRules(cx.sumOf(room).rules)) return recs
  const part = partOf(cx.ensureRt(room))
  const ready = recs.filter(rec => !isRemoval(rec.type))
  const marked: EventRecord[] = []
  for (const rec of recs) {
    if (rec.layer !== 'c' || !rec.dev) continue
    if (rec.type !== SEAL && !rec.vouched) waitFor(cx, room, part, rec.receivedAt)
    const key = sealGapKey(rec.dev, rec.id)
    const gap = part.gaps.get(key)
    if (rec.type === SEAL)
      marked.push(
        ...(await vouch(cx, room, part, rec.dev, serverWire(rec).ev.seq, serverWire(rec).ev.cprev))
      )
    if (gap !== undefined) {
      part.gaps.delete(key)
      marked.push(...(await vouch(cx, room, part, rec.dev, gap, rec.id)))
    }
  }
  if (marked.length) cx.changed(room)
  const removals = marked.filter(rec => isRemoval(rec.type))
  if (removals.length) {
    if (removals.some(r => r.type === 'purge')) await cx.purgePass(room, false)
    else
      await cx.purgePass(
        room,
        false,
        removals.flatMap(r => (r.target ? [r.target] : []))
      )
    if (removals.some(r => r.sender !== cx.me)) cx.noteRedaction(room)
    ready.push(...removals)
  }
  return ready
}

// A message not vouched for shows as unverified once the wait passes: the room is shown again
// then.
function waitFor(cx: ServerCtx, room: string, part: Part, at: number) {
  part.due = Math.max(part.due, at + cx.local.server.sealWaitMs)
  if (part.wake !== null) return
  const wake = () => {
    part.wake = null
    cx.changed(room)
    const left = part.due - cx.clock.now()
    if (left > 0) part.wake = cx.clock.set(wake, left)
  }
  part.wake = cx.clock.set(wake, part.due - cx.clock.now())
}

// Walks a device's chain back from `from`, marking each event until one already marked; the
// events marked.
async function vouch(
  cx: ServerCtx,
  room: string,
  part: Part,
  dev: string,
  seq: number,
  from: string | undefined
) {
  const marked: EventRecord[] = []
  for (let id = from; id !== undefined;) {
    const tx = cx.db.transaction('events', 'readwrite')
    const rec = await tx.store.get(id)
    if (!rec) {
      const key = sealGapKey(dev, id)
      part.gaps.set(key, Math.max(seq, part.gaps.get(key) ?? -1))
      break
    }
    if (rec.room !== room || rec.layer !== 'c' || rec.dev !== dev || rec.vouched) break
    const ev = serverWire(rec).ev
    if (ev.seq >= seq) break
    seq = ev.seq
    await tx.store.put({ ...rec, vouched: true })
    await tx.done
    marked.push(rec)
    id = ev.cprev
  }
  return marked.reverse()
}

// Called with the room lock held. Removals take effect as soon as their author sends them.
export async function owe(cx: ServerCtx, room: string, type: string) {
  if (!quantumRules(cx.sumOf(room).rules) || type === SEAL) return
  const part = partOf(cx.ensureRt(room))
  part.owed += 1
  if (part.timer === null)
    part.timer = cx.clock.set(() => {
      part.timer = null
      void sealNow(cx, room).catch(() => {})
    }, cx.local.server.sealMs)
  if (isRemoval(type)) await sealOwed(cx, room, part)
  else if (part.owed >= cx.local.server.sealAfter) void sealNow(cx, room).catch(() => {})
}

async function sealOwed(cx: ServerCtx, room: string, part: Part) {
  if (!part.owed) return
  await cx.emitNow(room, SEAL, () => ({}), { L: 'c' })
  cx.clock.clear(part.timer)
  part.timer = null
  part.owed = 0
}

export async function sealNow(cx: ServerCtx, room: string) {
  if (!quantumRules(cx.sumOf(room).rules)) return
  await cx.locked(room, () => sealOwed(cx, room, partOf(cx.ensureRt(room))))
}
