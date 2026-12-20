import { core, type CheckpointFetch } from '../core_load'
import * as loader from './load'
import * as receive from './receive'
import * as emitter from './emit'
import type { CheckpointBody } from '../acl/checkpoint'
import { signCheckpoint } from '../acl/records'
import { IMPL } from '../acl/constants.gen'
import type { Verify } from '../acl_room_checkpoint'
import { putAdopted } from '../dag'
import { serverWire } from '../db'
import type { CheckedWire2, WireV2 } from '../event_v2'
import { keyId } from '../keys'
import type { CpServing } from '../sync'
import type { ServerCtx } from './context'
import { report, retryReports } from './reports'
import { anything, jsonOr } from '../../schema'

// Checkpoints of P2P servers on this device (acl/checkpoint.ts). An owner's device builds one in
// the background, at most once per frontier and `server.checkpointMs`, and serves it to joiners
// a chunk at a time (sync.ts `cp`). A joiner that holds none of a server's history adopts one:
// it shows the server at once, marked verifying, while it admits every event again in the
// background. Meanwhile its ACL actions but its join, marks and leaving wait, and verdicts are
// provisional: a
// refused arrival is offered again when verification ends. A checkpoint verification refutes is
// discarded, and its signer and device reported to the members who handle reports.

// Between verification steps, the page's own requests go first.
const STEP_PAUSE_MS = 10
// A report of a refuted checkpoint is offered again to the room's peers this long (they may not
// have taken our join yet).
const REPORT_RETRY_MS = 10 * 60_000

interface Served {
  key: string
  chunks: string[]
}

interface Fetch {
  progress: CheckpointFetch
  chunks: string[]
}

interface State {
  served: Map<string, Served>
  building: Set<string>
  builtAt: Map<string, number>
  fetch: Map<string, Fetch>
  // Adopting: the transfer's events going into storage (state pulls wait).
  busy: Set<string>
  refusedAt: Map<string, number>
  verify: Map<string, Verify>
  held: Map<string, { id: string; w: CheckedWire2; receivedAt: number }[]>
  // A refuted checkpoint to report once we are a member, and until when it is offered again.
  report: Map<string, { signer: string; dev: string; first: string }>
  retry: Map<string, number>
}

const states = new WeakMap<object, State>()

const stateOf = (cx: ServerCtx): State => {
  let s = states.get(cx)
  if (!s) {
    s = {
      served: new Map(),
      building: new Set(),
      builtAt: new Map(),
      fetch: new Map(),
      busy: new Set(),
      refusedAt: new Map(),
      verify: new Map(),
      held: new Map(),
      report: new Map(),
      retry: new Map(),
    }
    states.set(cx, s)
  }
  return s
}

// Verifying a checkpoint, or how verification ended (null: no checkpoint here).
export const verifyState = (cx: ServerCtx, room: string): Verify | null =>
  stateOf(cx).verify.get(room) ?? null

export const verifying = (cx: ServerCtx, room: string) => verifyState(cx, room) === 'verifying'

// A refusal reached while verifying: offered again when verification ends.
export const holdRefused = (
  cx: ServerCtx,
  room: string,
  id: string,
  w: CheckedWire2,
  receivedAt: number
) => {
  const st = stateOf(cx)
  const list = st.held.get(room) ?? []
  if (!list.some(h => h.id === id)) list.push({ id, w, receivedAt })
  st.held.set(room, list.slice(-cx.local.server.pendingEvents))
}

export function serving(cx: ServerCtx): CpServing {
  const st = stateOf(cx)
  return {
    has: room => st.served.has(room),
    chunk: (room, at) => {
      const s = st.served.get(room)
      return s && at < s.chunks.length ? { n: s.chunks.length, data: s.chunks[at] } : null
    },
    wanted: room => wanted(cx, room),
    busy: room => st.fetch.has(room) || st.busy.has(room),
    take: (room, from, at, n, data) => take(cx, room, from, at, n, data),
  }
}

// Joining, holding at most the genesis, and not refused one lately.
function wanted(cx: ServerCtx, room: string) {
  const st = stateOf(cx)
  const r = cx.rooms.get(room)
  return core().checkpointWanted(
    JSON.stringify({
      joining: !!r?.joining,
      busy: st.fetch.has(room) || st.busy.has(room),
      verifying: st.verify.has(room),
      refused: st.refusedAt.get(room),
      count: cx.sumOf(room).count,
    }),
    cx.clock.now(),
    cx.local.server.checkpointRetryMs
  )
}

function take(cx: ServerCtx, room: string, from: string, at: number, n: number, data: string) {
  const st = stateOf(cx)
  const f = st.fetch.get(room) ?? { progress: new (core().CheckpointFetch)(), chunks: [] }
  const next = f.progress.take(from, at, n, data.length, cx.local.sync.cpMaxBytes)
  if (next <= 0) {
    st.fetch.delete(room)
    f.progress.free()
    if (next < 0) {
      st.refusedAt.set(room, cx.clock.now())
      return null
    }
  }
  if (at === 0) f.chunks.length = 0
  f.chunks.push(data)
  if (next > 0) {
    st.fetch.set(room, f)
    return next
  }
  st.busy.add(room)
  void adoptNow(cx, room, f.chunks.join(''))
    .catch(() => recover(cx, room))
    .finally(() => {
      st.busy.delete(room)
      cx.sync.exchange(room)
    })
  return null
}

async function adoptNow(cx: ServerCtx, room: string, json: string) {
  const st = stateOf(cx)
  // Its shape is the evaluator's to check (acl/checkpoint.ts parseTransfer).
  const t = jsonOr(json, anything, undefined)
  if (t === undefined) {
    st.refusedAt.set(room, cx.clock.now())
    return
  }
  const adopted = await cx.locked(room, async () => {
    const out = await cx.host.adopt(room, t)
    if (out.why || !out.ids) {
      st.refusedAt.set(room, cx.clock.now())
      return false
    }
    st.verify.set(room, 'verifying')
    const events = (t as { events: WireV2[] }).events
    await putAdopted(
      cx.db,
      room,
      out.ids.map((id, i) => ({ id, wire: events[i], aseq: i })),
      cx.clock.now()
    )
    if (out.delta) await receive.applyDelta(cx, room, out.delta)
    // Events parked for these parents go on.
    const rt = cx.ensureRt(room)
    for (const id of out.ids) if (rt.queue.waiting(id)) await receive.release(cx, room, id)
    cx.changed(room)
    return true
  })
  if (adopted) void verifyLoop(cx, room).catch(() => recover(cx, room))
}

// Adopting or verifying failed on the way: the room is loaded again from storage, where each
// adopted event is checked whole and decided again, and what was held is offered again.
async function recover(cx: ServerCtx, room: string) {
  const st = stateOf(cx)
  st.verify.delete(room)
  const held = st.held.get(room) ?? []
  st.held.delete(room)
  st.refusedAt.set(room, cx.clock.now())
  await cx.locked(room, () => emitter.reload(cx, room)).catch(() => {})
  cx.changed(room)
  for (const h of held) void receive.insert(cx, room, h.id, h.w, h.receivedAt).catch(() => {})
}

// Verification a step at a time, the page's requests to the evaluator going in between.
async function verifyLoop(cx: ServerCtx, room: string) {
  const st = stateOf(cx)
  for (;;) {
    const s = await cx.host.verifyStep(room, cx.clock.now(), cx.local.server.verifyStep)
    if (s.done) return cx.locked(room, () => finish(cx, room, s.done!, s.delta))
    // The room was loaded again from storage meanwhile: its events were checked whole there.
    if (s.state !== 'verifying') {
      st.verify.delete(room)
      st.held.delete(room)
      cx.changed(room)
      return
    }
    await new Promise<void>(go => cx.clock.set(go, STEP_PAUSE_MS))
  }
}

async function finish(
  cx: ServerCtx,
  room: string,
  done: NonNullable<Awaited<ReturnType<ServerCtx['host']['verifyStep']>>['done']>,
  delta: Parameters<typeof receive.applyDelta>[2] | null
) {
  const st = stateOf(cx)
  st.verify.set(room, done.state)
  const tx = cx.db.transaction('events', 'readwrite')
  for (const f of done.fresh) {
    const e = await tx.store.get(f.id)
    if (e && e.room === room) {
      const { imp: _i, ...rest } = e
      await tx.store.put({ ...rest, aseq: f.aseq, acl: f.rec })
    }
  }
  await tx.done
  await loader.dropRows(cx, room, done.refused)
  if (delta) await receive.applyDelta(cx, room, delta)
  cx.changed(room)
  const v = done.state
  if (typeof v === 'object') {
    st.report.set(room, v.mismatch)
    // Re-evaluate timers for provisional content against the verified ACL. Reload
    // can shorten an existing deadline, never move it later.
    await emitter.reload(cx, room)
  }
  const held = st.held.get(room) ?? []
  st.held.delete(room)
  for (const h of held) void receive.insert(cx, room, h.id, h.w, h.receivedAt).catch(() => {})
}

// Each tick: a refuted checkpoint reported once we are a member, and our own offered when due.
export function tick(cx: ServerCtx, room: string) {
  const st = stateOf(cx)
  const now = cx.clock.now()
  const until = st.retry.get(room)
  if (until !== undefined && now > until) st.retry.delete(room)
  else if (until !== undefined)
    for (const l of cx.sync.linksOf(room)) void retryReports(cx, l.session).catch(() => {})
  const lie = st.report.get(room)
  if (lie && cx.myMembership(room) === 'join') {
    st.report.delete(room)
    st.retry.set(room, now + REPORT_RETRY_MS)
    void report(
      cx,
      room,
      { kind: 'member', ik: lie.signer },
      'checkpoint',
      `device ${lie.dev}, event ${lie.first}`
    ).catch(() => {})
  }
  offer(cx, room)
}

// An owner's device builds a checkpoint of `room` when one is due: a member of at least
// `server.checkpointMin` ACL events whose frontier moved since the last one, at most once per
// `server.checkpointMs`.
export function offer(cx: ServerCtx, room: string) {
  const st = stateOf(cx)
  const sum = cx.sumOf(room)
  const lim = cx.local.server
  const now = cx.clock.now()
  const key = core().checkpointOffer(
    JSON.stringify({
      building: st.building.has(room),
      verifying: st.verify.get(room) === 'verifying',
      owner: sum.owners.includes(cx.me),
      count: sum.count,
      min: lim.checkpointMin,
      joined: cx.myMembership(room) === 'join',
      now,
      last: st.builtAt.get(room),
      interval: lim.checkpointMs,
      heads: sum.heads,
      served: st.served.get(room)?.key,
    })
  )
  if (key === undefined) return
  st.building.add(room)
  st.builtAt.set(room, now)
  void build(cx, room, key)
    .catch(() => {})
    .finally(() => st.building.delete(room))
}

async function build(cx: ServerCtx, room: string, key: string) {
  const author = cx.deps.node.author()
  if (!author) return
  // The room's ACL events as stored: their signatures go into the records digest.
  const rows = new Map(
    (
      await cx.db.getAllFromIndex(
        'events',
        'room_aseq',
        IDBKeyRange.bound([room, -Infinity], [room, Infinity])
      )
    ).map(e => [e.id, e])
  )
  const sigs: Record<string, string> = {}
  for (const [id, e] of rows) sigs[id] = serverWire(e).sig
  const signed = await cx.host.checkpoint(room, sigs)
  if (!signed) return
  const { form, sum } = signed
  if (!form.order.every(id => rows.has(id))) return
  const c: CheckpointBody = {
    v: 2,
    srv: room,
    frontier: form.frontier,
    count: form.count,
    recs: form.digests.recs,
    front: form.digests.front,
    hdrs: form.digests.hdrs,
    sum,
    impl: IMPL,
    signer: cx.me,
    dev: keyId(author.dk.pk),
  }
  const json = JSON.stringify({
    cp: signCheckpoint(c, author, cx.sumOf(room).rules),
    events: form.order.map(id => serverWire(rows.get(id)!)),
    ids: form.ids,
    recs: form.recs,
    packed: form.packed,
    front: form.front,
  })
  if (json.length > cx.local.sync.cpMaxBytes) return
  const chunks: string[] = []
  const chunk = core().checkpointChunk()
  for (let i = 0; i < json.length; i += chunk) chunks.push(json.slice(i, i + chunk))
  stateOf(cx).served.set(room, { key, chunks })
}
