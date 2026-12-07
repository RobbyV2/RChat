import { describe, expect, test } from 'bun:test'
import { b64u } from '../p2p/canonical'
import {
  answer,
  ASK_MAX,
  BRANCH,
  IdSet,
  parseRanges,
  RANGES_MAX,
  Reconciler,
  type Range,
} from '../p2p/reconcile'
import type { Message } from '../p2p/frames'
import { SYNC, type Link, type Sync } from '../p2p/sync'
import { prng } from './p2p_net'
import {
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  withLimits,
  type Member,
} from './p2p_server_net'

// Two sets of event ids reconcile range by range: the asking side learns exactly what it lacks
// and what the other lacks, in a few levels of splitting, with every frame bounded.

const ids = (n: number, rand: () => number) =>
  Array.from({ length: n }, () => {
    const b = new Uint8Array(32)
    for (let i = 0; i < 32; i++) b[i] = Math.floor(rand() * 256)
    return b64u(b)
  })

const run = (mine: string[], theirs: string[]) => {
  const r = new Reconciler(new IdSet(mine))
  const other = new IdSet(theirs)
  let biggest = 0
  for (let q = r.next(); q; q = r.next()) {
    expect(q.length).toBeLessThanOrEqual(ASK_MAX)
    const a = answer(other, q)
    expect(a.length).toBeLessThanOrEqual(RANGES_MAX)
    biggest = Math.max(biggest, JSON.stringify({ t: 'srsa', ranges: a }).length)
    r.take(a)
  }
  return { r, biggest }
}

describe('set reconciliation', () => {
  for (const diff of [0, 1, 100, 10_000])
    test(`50,000 ids with ${diff} differences on each side`, () => {
      const rand = prng(diff + 7)
      const common = ids(50_000 - diff, rand)
      const onlyMine = ids(diff, rand)
      const onlyTheirs = ids(diff, rand)
      const { r, biggest } = run([...common, ...onlyMine], [...common, ...onlyTheirs])
      expect([...r.need].sort()).toEqual([...onlyTheirs].sort())
      expect([...r.have].sort()).toEqual([...onlyMine].sort())
      expect(r.levels).toBeLessThanOrEqual(Math.ceil(Math.log(50_000) / Math.log(BRANCH)) + 2)
      expect(biggest).toBeLessThanOrEqual(SYNC.responseBytes)
      if (diff === 0) expect(r.frames).toBe(1)
    })

  test('one side empty, or both', () => {
    const rand = prng(3)
    const all = ids(3000, rand)
    expect([...run([], all).r.need].sort()).toEqual([...all].sort())
    expect([...run(all, []).r.have].sort()).toEqual([...all].sort())
    expect(run([], []).r.frames).toBe(1)
  })

  test('malformed ranges are refused, unknown fields left out', () => {
    const id = ids(2, prng(5)).sort()
    const fp = new IdSet([]).fp(0, 0)
    expect(parseRanges([{ lo: '', hi: null, fp, more: 1 }])).toEqual([{ lo: '', hi: null, fp }])
    const bad: unknown[] = [
      'x',
      [{ lo: 'not a bound', hi: null }],
      [{ lo: id[1], hi: id[0] }],
      [{ lo: '', hi: null, fp: 'short' }],
      [{ lo: '', hi: null, ids: ['x'] }],
      Array.from({ length: RANGES_MAX + 1 }, () => ({ lo: '', hi: null })),
    ]
    for (const x of bad) expect(parseRanges(x)).toBeNull()
    expect(parseRanges([{ lo: '', hi: null } satisfies Range], ASK_MAX)).not.toBeNull()
  })
})

// Two members: Bob holds a large ACL state, goes away while Alice adds to it, and catches up when
// back, by ranges when Alice reconciles them, by walking otherwise.
type Emit = (room: string, t: string, c: () => Record<string, unknown>) => Promise<string>
const emitOf = (m: Member): Emit => (m.servers as unknown as { emit: Emit }).emit.bind(m.servers)
const syncOf = (m: Member) => (m.servers as unknown as { sync: Sync }).sync

const returning = async (aliceRs: boolean) => {
  const clock = new ManualClock()
  const hub = new Hub()
  // Bob reconciles by ranges from his first head on (a few members make few heads).
  const [a, b] = await withLimits(
    l => void (l.sync.rangesHeads = 0),
    async () => [await makeMember(hub, 'Alice', clock), await makeMember(hub, 'Bob', clock)]
  )
  if (!aliceRs) {
    const sy = syncOf(a) as unknown as { send: (l: Link, x: Message) => void }
    const out = sy.send.bind(sy)
    sy.send = (l, x) =>
      out(
        l,
        x.t === 'sheads' && Array.isArray(x.caps)
          ? { ...x, caps: x.caps.filter(c => c !== 'rs') }
          : x
      )
  }
  const room = await a.servers.create('Ranges')
  await joinWithCode(clock, a, room, b)
  // Within the hourly limit of a device's ACL events (W3).
  for (let i = 0; i < 110; i++) {
    clock.t += 70_000
    await emitOf(a)(room, 'mark', () => ({}))
    await emitOf(b)(room, 'mark', () => ({}))
  }
  const count = async (m: Member) => (await m.store.room(room))?.acount ?? 0
  const caughtUp = async () => {
    if ((await count(b)) !== (await count(a))) return false
    const mine = new Set(a.servers.sumOf(room).heads)
    const theirs = b.servers.sumOf(room).heads
    return mine.size === theirs.length && theirs.every(id => mine.has(id))
  }
  await pump(clock, async () => (await count(b)) === (await count(a)), 'b has them', 300)
  expect(await count(b)).toBeGreaterThanOrEqual(SYNC.wantLimit)
  await b.node.setPaused(true)
  for (let i = 0; i < 20; i++) {
    clock.t += 70_000
    await emitOf(a)(room, 'mark', () => ({}))
  }
  const asked: Message[] = []
  const sy = syncOf(b) as unknown as { send: (l: Link, x: Message) => void }
  const out = sy.send.bind(sy)
  sy.send = (l, x) => {
    if (x.t === 'srs') asked.push(x)
    return out(l, x)
  }
  await b.node.setPaused(false)
  await pump(clock, caughtUp, 'b caught up to the same heads', 300, 60_000)
  expect(new Set(a.servers.sumOf(room).heads)).toEqual(new Set(b.servers.sumOf(room).heads))
  return { asked }
}

describe('set reconciliation between members', () => {
  test('a returning member with a large state catches up by ranges', async () => {
    const { asked } = await returning(true)
    expect(asked.length).toBeGreaterThan(0)
  }, 120_000)

  test('a peer that never said it reconciles is never asked to', async () => {
    const { asked } = await returning(false)
    expect(asked).toEqual([])
  }, 120_000)
})
