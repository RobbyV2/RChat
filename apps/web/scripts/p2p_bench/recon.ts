// A returning member's ACL state sync, in one process: it holds the first n - k events of a
// universe (a causally closed set), its peer all n. By ranges (reconcile.ts): the questions and
// answers that find the k ids, then `get`s of 100 ids for them. By walking (`want`): every
// event of the peer's not among the ancestors of the at most 20 heads the member can name (what
// the walks send, round after round, 200 events an answer), so also events the member holds.
// Frames and bytes (messages as JSON) of each.
// Usage: bun apps/web/scripts/p2p_bench/recon.ts [--events N] [--members M] [--gaps 30,1000,10000]
import { AclRoom } from '../../app/lib/p2p/acl_room'
import { sha256 } from '../../app/lib/crypto/hash'
import { b64u } from '../../app/lib/p2p/canonical'
import { answer, IdSet, Reconciler } from '../../app/lib/p2p/reconcile'
import { SYNC } from '../../app/lib/p2p/sync'
import { universe } from './gossip'
import { args, binds, emit, LIM, wireOf } from './world'

const a = args()
const u = universe(a)
const items = u.items
const n = items.length
const room = new AclRoom('g0', { binds, agreed: LIM })
room.restoreEvs(items)
const ix = room.r.acl.ix
const size = (x: unknown) => JSON.stringify(x).length
const evBytes = items.map(it => size(wireOf(it.e)))
// The scenario uses readable labels such as add.O1.1. The range codec accepts the
// base64url event ids peers actually exchange, including for shortened bounds.
const encoder = new TextEncoder()
const all = items.map(it => b64u(sha256(encoder.encode(it.e.id))))
const at = new Map(all.map((id, i) => [id, i]))
// The maximal events among the first `m` (newest first), as `heads` lists them.
const headsOf = (m: number) => {
  const cov = new Uint32Array((ix.n + 31) >>> 5)
  const out: string[] = []
  for (let i = m - 1; i >= 0; i--) {
    const x = ix.at.get(items[i].e.id)!
    if ((cov[x >>> 5] >>> (x & 31)) & 1) continue
    out.push(items[i].e.id)
    ix.orAnc(cov, x)
    cov[x >>> 5] |= 1 << (x & 31)
  }
  return out
}
for (const k of a.list('gaps') ?? [30, 1000, 10000]) {
  if (k >= n) continue
  const mine = all.slice(0, n - k)
  // By ranges.
  const rec = new Reconciler(new IdSet(mine))
  const peer = new IdSet(all)
  let rFrames = 0
  let rBytes = 0
  for (let q = rec.next(); q; q = rec.next()) {
    const ans = answer(peer, q)
    rFrames += 2
    rBytes +=
      size({ t: 'srs', rid: 1, room: 'g0', ranges: q }) +
      size({ t: 'srsa', rid: 1, room: 'g0', ranges: ans })
    rec.take(ans)
  }
  const need = [...rec.need]
  if (need.length !== k || need.some(id => (at.get(id) ?? -1) < n - k))
    throw new Error(`Reconciliation did not find the expected ${k} missing events`)
  const gets = Math.ceil(need.length / SYNC.getIds)
  const needBytes = need.reduce((s, id) => s + evBytes[at.get(id)!], 0)
  // By walking.
  const have = headsOf(n - k).slice(0, SYNC.fromMax)
  const known = ix.closure(have).bits
  const from = headsOf(n)
  const reach = ix.closure(from).bits
  let sent = 0
  let sentBytes = 0
  for (let i = 0; i < n; i++) {
    const x = ix.at.get(items[i].e.id)!
    const inReach = (reach[x >>> 5] >>> (x & 31)) & 1
    const inKnown = (known[x >>> 5] >>> (x & 31)) & 1
    if (inReach && !inKnown) {
      sent++
      sentBytes += evBytes[i]
    }
  }
  const walks = Math.ceil(sent / SYNC.wantLimit)
  const wantBytes = size({
    t: 'swant',
    rid: 1,
    room: 'g0',
    from: from.slice(0, SYNC.fromMax),
    have,
    limit: SYNC.wantLimit,
  })
  emit('recon', {
    shape: u.shape,
    members: u.members,
    events: n,
    gap: k,
    ranges_frames: rFrames,
    ranges_levels: rec.levels,
    ranges_bytes: rBytes,
    ranges_found: need.length,
    ranges_get_frames: gets * 2,
    ranges_total_bytes: rBytes + gets * 64 + need.length * 46 + needBytes,
    walk_events_sent: sent,
    walk_events_held_already: sent - k,
    walk_frames: walks * 2,
    walk_total_bytes: walks * wantBytes + sentBytes,
    held_heads: headsOf(n - k).length,
  })
}
