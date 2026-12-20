// The summary the evaluator posts to the page (the first delta is all of it): its stored size and
// build time after a cold restore, the cost of listing members, and the production server view.
// What a save of its cache writes: all of it once, then the top fields and the members that
// changed (one here).
// Usage: bun apps/web/scripts/p2p_bench/sumsize.ts [--events N] [--members M] [--reps 20]
import { toStored } from '../../app/lib/p2p/acl/summary'
import { AclRoom } from '../../app/lib/p2p/acl_room'
import { core } from '../../app/lib/p2p/core_load'
import type { RoomRecord } from '../../app/lib/p2p/db'
import { LOCAL } from '../../app/lib/p2p/limits'
import { serverView, type RtView, type ViewEnv } from '../../app/lib/p2p/server/views'
import { membersOf } from '../../app/lib/p2p/state'
import { universe } from './gossip'
import { args, binds, emit, f1, LIM } from './world'

const a = args()
const u = universe(a)
const R = a.num('reps', 20)
const room = new AclRoom('g0', { binds, agreed: LIM })
room.restoreEvs(u.items)
room.r.state()
const t0 = performance.now()
const s = room.summary()
const sumMs = performance.now() - t0
const json = JSON.stringify(toStored(s))
const t1 = performance.now()
for (let r = 0; r < R; r++)
  membersOf(s)
    .filter(m => m.m === 'join')
    .map(m => ({ ik: m.ik, m: m.m, roles: [...(m.roles ?? [])].sort(), name: m.profile?.name }))
const memberListMs = (performance.now() - t1) / R

// Include the full cost of passing through the facade, the module and all member pages.
// Verify that consumers holding references only have to redraw the row that changed.
function measureView() {
  const rt: RtView = {
    mods: [],
    reached: [],
    reapply: [],
    joinWait: null,
    conflict: false,
    migrateDiff: null,
    queue: new (core().ServerQueue)(),
    card: null,
    roster: null,
  }
  const online = new Set<string>()
  const env: ViewEnv = {
    me: s.owners[0],
    online: () => online,
    name: ik => ik,
    nameSources: () => [],
    contact: () => false,
    trying: () => false,
    readOnly: () => null,
    frozen: () => false,
    voice: () => ({}),
    syncing: () => false,
    lim: LOCAL,
    now: () => 0,
  }
  const rec = { missing: [], lastSeq: 0, full: false } as unknown as RoomRecord
  const view = () => serverView('g0', rec, s, rt, env)
  try {
    const start = performance.now()
    const first = view()
    const firstMs = performance.now() - start
    const last = first.members.at(-1)
    if (!last || first.joined !== Object.keys(s.members).length)
      throw new Error('incomplete member list')
    const t = performance.now()
    for (let i = 0; i < R; i++) {
      if (view().members !== first.members) throw new Error('unchanged member list replaced')
    }
    const unchangedMs = (performance.now() - t) / R
    let previous = first
    let changedMs = 0
    let replaced = 0
    for (let i = 0; i < R; i++) {
      if (i % 2 === 0) online.add(last.ik)
      else online.delete(last.ik)
      const tick = performance.now()
      const next = view()
      changedMs += performance.now() - tick
      replaced = next.members.filter((m, j) => m !== previous.members[j]).length
      if (replaced !== 1 || next.members.at(-1)?.online !== online.has(last.ik))
        throw new Error('presence patch did not replace just the changed row')
      previous = next
    }
    return {
      first_view_ms: f1(firstMs),
      unchanged_view_ms: +unchangedMs.toFixed(2),
      one_member_view_ms: +(changedMs / R).toFixed(2),
      member_rows_replaced: replaced,
    }
  } finally {
    rt.queue.free()
  }
}

emit('sumsize', {
  shape: u.shape,
  members: u.members,
  events: u.items.length,
  summary_members: Object.keys(s.members).length,
  summary_kb: Math.round(json.length / 1024),
  cache_top_kb: +(JSON.stringify(toStored({ ...s, members: {} })).length / 1024).toFixed(1),
  cache_one_member_b: Math.round(
    JSON.stringify(toStored(Object.values(s.members)[0] ?? {})).length
  ),
  summary_ms: f1(sumMs),
  member_list_ms: +memberListMs.toFixed(2),
  ...measureView(),
})
