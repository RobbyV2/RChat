import * as storageOps from './storage'
import { quantumRules } from '../acl/rules'
import { chainKey, type DevChain } from '../dag'
import { ServerStorageFull } from './types'
import { isQuotaError } from '../sync'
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
export async function restoreSealGaps(
  cx: ServerCtx,
  room: string,
  gaps: Part['gaps'],
  unmarked: Set<string>
) {
  const part = partOf(cx.ensureRt(room))
  part.gaps = gaps
  const marked: EventRecord[] = []
  for (const [key, seq] of gaps) {
    const [dev, id] = key.split('/')
    if (!unmarked.has(id)) continue
    marked.push(...(await vouch(cx, room, part, dev, seq, id)))
    gaps.delete(key)
  }
  await releaseRemovals(cx, room, marked)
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
      marked.push(...(await vouch(cx, room, part, rec.dev, gap, rec.id)))
      part.gaps.delete(key)
    }
  }
  return ready.concat(await releaseRemovals(cx, room, marked))
}

async function releaseRemovals(cx: ServerCtx, room: string, marked: EventRecord[]) {
  if (marked.length) cx.changed(room)
  const removals = marked.filter(rec => isRemoval(rec.type))
  if (removals.length) {
    if (removals.some(r => r.type === 'purge')) await storageOps.purgePass(cx, room, false)
    else
      await storageOps.purgePass(
        cx,
        room,
        false,
        removals.flatMap(r => (r.target ? [r.target] : []))
      )
    if (removals.some(r => r.sender !== cx.me)) storageOps.noteRedaction(cx, room)
  }
  return removals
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
  const tx = cx.db.transaction('events', 'readwrite')
  tx.done.catch(() => {})
  for (let id = from; id !== undefined;) {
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
    marked.push(rec)
    id = ev.cprev
  }
  await tx.done
  return marked.reverse()
}

// Only a committed local post of this device can be the head of a seal we resume.
// A received event can advance the stored chain too, but has no local outbox entry.
async function localHead(cx: ServerCtx, room: string) {
  const dev = storageOps.myDev(cx)
  if (
    !dev ||
    cx.stopped ||
    cx.frozen(room) ||
    cx.rt(room)?.conflict ||
    cx.myMembership(room) !== 'join'
  )
    return
  const tx = cx.db.transaction(['meta', 'events', 'outbox'])
  const chain = (await tx.objectStore('meta').get(chainKey(room, dev))) as DevChain | undefined
  if (!chain?.cprev) return
  const [rec, own] = await Promise.all([
    tx.objectStore('events').get(chain.cprev),
    tx.objectStore('outbox').get(chain.cprev),
  ])
  if (
    own?.room === room &&
    rec?.room === room &&
    rec.layer === 'c' &&
    rec.dev === dev &&
    rec.sender === cx.me &&
    !rec.imp &&
    !rec.unreadable &&
    !rec.vouched
  )
    return rec
}

function schedule(cx: ServerCtx, room: string, part: Part) {
  if (part.timer !== null || cx.stopped) return
  part.timer = cx.clock.set(() => {
    part.timer = null
    const rt = cx.rt(room)
    if (cx.stopped || !rt || parts.get(rt) !== part) return
    void sealNow(cx, room).catch(() => schedule(cx, room, part))
  }, cx.local.server.sealMs)
}

export async function resumeSeal(cx: ServerCtx, room: string) {
  if (!quantumRules(cx.sumOf(room).rules)) return
  const head = await localHead(cx, room)
  if (!head || head.type === SEAL) return
  const part = partOf(cx.ensureRt(room))
  part.owed = Math.max(1, part.owed)
  schedule(cx, room, part)
}

export function stopSeals(cx: ServerCtx, rt: Rt) {
  const part = parts.get(rt)
  if (!part) return
  cx.clock.clear(part.timer)
  cx.clock.clear(part.wake)
  parts.delete(rt)
}

// Called with the room lock held. The removal itself is durable even if its seal must wait.
export async function owe(cx: ServerCtx, room: string, type: string) {
  if (!quantumRules(cx.sumOf(room).rules) || type === SEAL) return
  const part = partOf(cx.ensureRt(room))
  part.owed += 1
  schedule(cx, room, part)
  if (isRemoval(type)) {
    try {
      await sealOwed(cx, room, part)
    } catch (e) {
      if (!(e instanceof ServerStorageFull) && !isQuotaError(e)) throw e
    }
  } else if (part.owed >= cx.local.server.sealAfter) void sealNow(cx, room).catch(() => {})
}

async function sealOwed(cx: ServerCtx, room: string, part: Part) {
  if (!part.owed) return
  const head = await localHead(cx, room)
  if (head?.type === SEAL) {
    // The seal committed, but storage may have filled while marking its predecessors.
    const ready = await sealsStored(cx, room, [head])
    cx.aimed(ready)
  } else if (head) await cx.emitNow(room, SEAL, () => ({}), { L: 'c', sealOf: head.id })
  cx.clock.clear(part.timer)
  part.timer = null
  part.owed = 0
}

export async function sealNow(cx: ServerCtx, room: string) {
  if (cx.stopped || !quantumRules(cx.sumOf(room).rules)) return
  await cx.locked(room, () => sealOwed(cx, room, partOf(cx.ensureRt(room))))
}
