import { quantumRules } from '../acl/rules'
import { serverWire, type EventRecord } from '../db'
import { SEAL } from '../event_v2'
import type { ServerCtx } from './context'
import type { Rt } from './rt'

// Rules 6: a device's chat is vouched for by its seals (event_v2.ts SEAL), each signed by its
// identity's hybrid key and covering every event its `cprev` chain reaches. A covered event is
// stored `vouched`. A seal whose chain reaches an event not held here leaves a gap that the event
// fills when it comes.

// How a message of a rules-6 room stands: covered by a seal, waiting for one, or past the wait.
export type SealState = 'verified' | 'pending' | 'unverified'

interface Part {
  // Events a seal's chain reached before they were held here, by id: the device.
  gaps: Map<string, string>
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

// Marks what newly stored seals cover, and what fills a gap of an earlier one. A removal
// vouched for now purges what it removes (storage purges only for vouched removals).
export async function sealsStored(cx: ServerCtx, room: string, recs: readonly EventRecord[]) {
  if (!quantumRules(cx.sumOf(room).rules)) return
  const part = partOf(cx.ensureRt(room))
  const marked: EventRecord[] = []
  for (const rec of recs) {
    if (rec.layer !== 'c' || !rec.dev) continue
    if (rec.type !== SEAL && !rec.vouched) waitFor(cx, room, part, rec.receivedAt)
    const gap = part.gaps.get(rec.id)
    if (rec.type === SEAL)
      marked.push(...(await vouch(cx, part, rec.dev, serverWire(rec).ev.cprev)))
    else if (gap === rec.dev) {
      part.gaps.delete(rec.id)
      marked.push(...(await vouch(cx, part, rec.dev, rec.id)))
    }
  }
  if (!marked.length) return
  cx.changed(room)
  if (marked.some(r => r.type === 'purge')) await cx.purgePass(room, false)
  else {
    const targets = marked.flatMap(r => (r.type === 'redact' && r.target ? [r.target] : []))
    if (targets.length) await cx.purgePass(room, false, targets)
  }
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
async function vouch(cx: ServerCtx, part: Part, dev: string, from: string | undefined) {
  const marked: EventRecord[] = []
  for (let id = from; id !== undefined;) {
    const tx = cx.db.transaction('events', 'readwrite')
    const rec = await tx.store.get(id)
    if (!rec) {
      part.gaps.set(id, dev)
      break
    }
    if (rec.dev !== dev || rec.layer !== 'c' || rec.vouched) break
    await tx.store.put({ ...rec, vouched: true })
    await tx.done
    marked.push(rec)
    id = serverWire(rec).ev.cprev
  }
  return marked
}

// After one of our content events: a seal goes within `sealMs`, or at once after `sealAfter`.
export function owe(cx: ServerCtx, room: string) {
  if (!quantumRules(cx.sumOf(room).rules)) return
  const part = partOf(cx.ensureRt(room))
  part.owed += 1
  if (part.owed >= cx.local.server.sealAfter) return void sealNow(cx, room).catch(() => {})
  if (part.timer !== null) return
  part.timer = cx.clock.set(() => {
    part.timer = null
    void sealNow(cx, room).catch(() => {})
  }, cx.local.server.sealMs)
}

// Seals what we posted since our last seal, if anything.
export async function sealNow(cx: ServerCtx, room: string) {
  const part = partOf(cx.ensureRt(room))
  cx.clock.clear(part.timer)
  part.timer = null
  if (!part.owed || !quantumRules(cx.sumOf(room).rules)) return
  part.owed = 0
  await cx.emit(room, SEAL, () => ({}), { L: 'c' })
}
