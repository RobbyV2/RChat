// A new member's join on the production path: at sampled sizes k, a
// replica restored from the first k stored records (a cold start: restore, first evaluation, first
// summary), then the next `--arrivals` events each through AclRoom.receiveAcl and delta(), as the
// host's `acl` op does for every arriving ACL event. The join's worker time integrates the cost per
// arrival over k (trapezoids from 0). Last, the cold reload of the whole universe. `--batch B`
// takes one delta() per B arrivals, or sooner once `--lag` ms of arrivals are in, as a page
// does for the events of one answer (`server.copyLagMs`); the default B = 1 is one per arrival.
// `--checkpoint`: joining through an owner's checkpoint instead: the signer's pass over the
// reloaded store, the transfer's size, and the joiner's time to usable (the transfer parsed, its
// records restored, the first evaluation and summary); verifying it costs the join above.
// Usage: bun apps/web/scripts/p2p_bench/join.ts [--events N] [--members M] [--arrivals 30]
//   [--samples 10 | --at k1,k2,...] [--batch 1] [--lag 1000] [--checkpoint]
import { AclRoom } from '../../app/lib/p2p/acl_room'
import { restoreForm } from '../../app/lib/p2p/acl_room_checkpoint'
import { universe, type Item } from './gossip'
import { args, binds, emit, f1, gc, heapMb, LIM, mean, med, wireOf } from './world'

const a = args()
const u = universe(a)
const items = u.items
const n = items.length
const S = Math.min(a.num('arrivals', 30), n - 1)
const samples = a.num('samples', 10)
const B = a.num('batch', 1)
const lag = a.num('lag', 1000)
const ks = (
  a.list('at') ??
  Array.from({ length: samples }, (_, i) => Math.round(((i + 1) * (n - S)) / samples))
).filter(k => k >= 1 && k + S <= n)

const cold = (upTo: readonly Item[]) => {
  gc()
  const h0 = heapMb()
  const room = new AclRoom('g0', { binds, agreed: LIM })
  const t0 = performance.now()
  const r0 = room.restoreEvs(upTo)
  const restoreMs = performance.now() - t0
  const t1 = performance.now()
  room.r.state()
  const evalMs = performance.now() - t1
  const t2 = performance.now()
  room.delta()
  const sumMs = performance.now() - t2
  gc()
  return {
    room,
    out: {
      mismatch: r0.mismatch,
      restore_ms: f1(restoreMs),
      first_eval_ms: f1(evalMs),
      first_summary_ms: f1(sumMs),
      reload_ms: f1(restoreMs + evalMs + sumMs),
      heap_cold_mb: heapMb() - h0,
    },
  }
}

const points: [number, number][] = [[0, 0]]
for (const k of ks) {
  const { room, out } = cold(items.slice(0, k))
  const recv: number[] = []
  const dlt: number[] = []
  const st0 = { ...room.r.acl.stats }
  let notA = 0
  let owed = 0
  let since = 0
  for (let j = k; j < k + S; j++) {
    const e = items[j].e
    const t0 = performance.now()
    const v = room.receiveAcl(e.id, wireOf(e), Infinity)
    const t1 = performance.now()
    owed++
    since += t1 - t0
    if (owed >= B || since >= lag || j === k + S - 1) {
      room.delta()
      owed = 0
      since = 0
    }
    recv.push(t1 - t0)
    dlt.push(performance.now() - t1)
    if (v.s !== 'A') notA++
  }
  room.r.acl.invalidate()
  const t3 = performance.now()
  room.r.state()
  const rerun = performance.now() - t3
  const st = room.r.acl.stats
  const per = mean(recv) + mean(dlt)
  points.push([k, per])
  emit('join', {
    kind: 'probe',
    shape: u.shape,
    members: u.members,
    events: n,
    k,
    ...out,
    arrivals: S,
    batch: B,
    not_admitted: notA,
    receive_ms_med: f1(med(recv)),
    receive_ms_mean: f1(mean(recv)),
    delta_ms_med: f1(med(dlt)),
    delta_ms_mean: f1(mean(dlt)),
    per_arrival_ms: f1(per),
    full_rerun_ms: f1(rerun),
    subsets: st.subsets - st0.subsets,
    head_path: st.head - st0.head,
    concurrent_path: st.conc - st0.conc,
  })
}

let ms = 0
for (let i = 1; i < points.length; i++)
  ms += ((points[i][0] - points[i - 1][0]) * (points[i][1] + points[i - 1][1])) / 2
const last = points[points.length - 1]
ms += (n - last[0]) * last[1]
const { out, room: reloaded } = cold(items)
// The reload again, taking the evaluation stored by the replica it reloads (eval_store.ts).
const saved = structuredClone(reloaded.evalOut())
gc()
const s0 = performance.now()
const warm = new AclRoom('g0', { binds, agreed: LIM })
const w0 = warm.restoreEvs(items)
const s1 = performance.now()
const adopted = (warm as unknown as { adopt: (x: unknown, o: unknown) => boolean }).adopt(
  structuredClone(saved),
  w0
)
const s2 = performance.now()
warm.delta()
const s3 = performance.now()
emit('join', {
  kind: 'stored',
  shape: u.shape,
  members: u.members,
  events: n,
  adopted,
  stored_kb: Math.round(JSON.stringify(saved).length / 1024),
  restore_ms: f1(s1 - s0),
  adopt_ms: f1(s2 - s1),
  first_summary_ms: f1(s3 - s2),
  reload_ms: f1(s3 - s0),
})
if (a.flag('checkpoint')) {
  // Bench events carry no wires: their ids stand in for signatures.
  const sigs = Object.fromEntries(items.map(it => [it.e.id, it.e.id]))
  const c0 = performance.now()
  const signed = reloaded.checkpointForm(sigs)!
  const c1 = performance.now()
  const { ids, recs, packed, front } = signed.form
  const json = JSON.stringify({ ids, recs, packed, front })
  const events = JSON.stringify(items.map(it => wireOf(it.e)))
  let packedIds = 0
  for (const p of packed)
    packedIds += p.v.length + p.e.length + p.x.length + p.rf.length + p.pc.length
  gc()
  const j0 = performance.now()
  const form = JSON.parse(json) as typeof signed.form
  const j1 = performance.now()
  const joiner = new AclRoom('g0', { binds, agreed: LIM })
  const ok = restoreForm(
    joiner.r,
    items.map(it => it.e),
    form
  )
  const j2 = performance.now()
  joiner.r.state()
  const j3 = performance.now()
  joiner.delta()
  const j4 = performance.now()
  emit('join', {
    kind: 'checkpoint',
    shape: u.shape,
    members: u.members,
    events: n,
    adopted: ok,
    pass_ms: f1(c1 - c0),
    transfer_form_mb: f1(json.length / 2 ** 20),
    transfer_events_mb: f1(events.length / 2 ** 20),
    packed_ids: packedIds,
    parse_ms: f1(j1 - j0),
    restore_ms: f1(j2 - j1),
    first_eval_ms: f1(j3 - j2),
    first_summary_ms: f1(j4 - j3),
    usable_ms: f1(j4 - j0),
  })
}
emit('join', {
  kind: 'join',
  shape: u.shape,
  members: u.members,
  events: n,
  samples: ks.length,
  arrivals: S,
  batch: B,
  join_cpu_s: f1(ms / 1000),
  reload: out,
})
