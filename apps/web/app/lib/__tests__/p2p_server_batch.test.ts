import { describe, expect, test } from 'bun:test'
import type { EventRecord } from '../p2p/db'
import type { Wire } from '../p2p/event_v1'
import { LocalHost } from '../p2p/resolve_host'
import {
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  signed,
  stopMember,
  restart,
  bodies,
  type Member,
} from './p2p_server_net'

// Events of one answer from a peer are decided one by one, and the page's copy of the state
// follows once: the same statuses and the same summary as when each comes alone.

const HOUR = 60 * 60_000

const roomEvents = async (m: Member, room: string) =>
  ((await m.store.db.getAll('events')) as EventRecord[])
    .filter(r => r.room === room)
    .sort((x, y) => x.seq - y.seq)

const asBatch = async (m: Member, room: string, wires: Wire[], now: number) => {
  const batch = m.servers.receive.batch(room)
  const out: string[] = []
  try {
    const checks = await Promise.all(wires.map(w => m.servers.check(room, w)))
    for (let i = 0; i < checks.length;) {
      const { stored, singles } = await batch.many(checks.slice(i), now)
      out.push(...stored.map(r => r.status))
      i += stored.length
      for (const v of checks.slice(i, i + singles)) {
        if (!v.ok) out.push(v.later ? 'later' : 'malformed')
        else out.push((await batch.insert(v.id, v.wire, now)).status)
      }
      i += singles
    }
  } finally {
    await batch.done()
  }
  return out
}

const oneByOne = async (m: Member, room: string, wires: Wire[], now: number) => {
  const out: string[] = []
  for (const w of wires) out.push(await deliver(m, room, w, now))
  return out
}

// Alice's server; Bob and Carol joined, then went away while Dave and Erin joined, wrote, and
// Erin was banned. What Bob and Carol lack comes as one run, with a few of its own: an event
// dated an hour ahead (held), one before its parent (parked, then released) and a kick Dave may
// not make (rejected).
const world = async () => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const c = await makeMember(hub, 'Carol', clock)
  const d = await makeMember(hub, 'Dave', clock)
  const e = await makeMember(hub, 'Erin', clock)
  const room = await a.servers.create('Batches')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  await joinWithCode(clock, a, room, c)
  const before = new Set((await roomEvents(c, room)).map(r => r.id))
  await b.node.setPaused(true)
  await c.node.setPaused(true)
  await joinWithCode(clock, a, room, d)
  await joinWithCode(clock, a, room, e)
  for (let i = 0; i < 6; i++) {
    await d.servers.messages.send(room, { ch, body: `d${i}` })
    await e.servers.messages.send(room, { ch, body: `e${i}` })
  }
  await pump(
    clock,
    async () => (await roomEvents(a, room)).filter(r => r.layer === 'c').length >= 12,
    'alice has them'
  )
  await a.servers.ban(room, e.node.ik)
  await a.servers.messages.send(room, { ch, body: 'after the ban' })
  const held = await signed(d, room, 'mark', {}, { ts: clock.now() + HOUR })
  const kick = await signed(d, room, 'kick', { to: a.node.ik })
  const recs = (await roomEvents(a, room)).filter(r => !before.has(r.id))
  const wires = recs.map(r => r.wire)
  // A join ahead of its parent.
  const j = recs.findIndex(r => r.type === 'join')
  ;[wires[j - 1], wires[j]] = [wires[j], wires[j - 1]]
  wires.push(held.wire, kick.wire)
  return { clock, a, b, c, room, recs, wires }
}

describe('batched P2P summaries', () => {
  test('a batch gives the statuses and summary of one-by-one arrival', async () => {
    const { clock, b, c, room, wires, recs } = await world()
    expect(recs.some(r => r.type === 'ban')).toBe(true)
    const now = clock.now()
    const single = await oneByOne(b, room, wires, now)
    const batched = await asBatch(c, room, wires, now)
    expect(batched).toEqual(single)
    expect(single.filter(s => s === 'quota').length).toBeGreaterThanOrEqual(2)
    expect(single).toContain('rejected')
    expect(c.servers.sumOf(room)).toEqual(b.servers.sumOf(room))
    expect(c.servers.views.view(room)?.members.map(m => [m.ik, m.m])).toEqual(
      b.servers.views.view(room)?.members.map(m => [m.ik, m.m])
    )
  }, 90_000)

  test('one delta per batch of ACL events', async () => {
    const { clock, b, c, room, wires } = await world()
    const acl = wires.filter(w => (w.ev as unknown as { L: string }).L === 'a')
    // The deltas the room works out: asked for, or sent with an ACL verdict.
    const counted = (m: Member) => {
      const host = (m.servers as unknown as { host: LocalHost }).host as unknown as {
        dispatch: (q: { op: string; room?: string; later?: boolean }) => Promise<unknown>
      }
      const calls = { n: 0 }
      const dispatch = host.dispatch.bind(host)
      host.dispatch = q => {
        if (q.room === room && (q.op === 'delta' || (q.op === 'acl' && !q.later))) calls.n++
        return dispatch(q)
      }
      return calls
    }
    const one = counted(b)
    const many = counted(c)
    const now = clock.now()
    const single = await oneByOne(b, room, acl, now)
    const batched = await asBatch(c, room, acl, now)
    expect(batched).toEqual(single)
    const fresh = single.filter(s => s === 'new').length
    expect(fresh).toBeGreaterThanOrEqual(5)
    expect(one.n).toBeGreaterThanOrEqual(fresh)
    // The release of the parked join brings the copy up to date once more.
    expect(many.n).toBeLessThanOrEqual(2)
    expect(c.servers.sumOf(room)).toEqual(b.servers.sumOf(room))
  }, 90_000)
})

describe('wire checks off the page', () => {
  test('the evaluator checks 500 events, 50 malformed, as the page does', async () => {
    const { c, room, wires } = await world()
    const ok = Array.from({ length: 450 }, (_, i) => wires[i % wires.length])
    const w0 = wires[1] as unknown as { ev: Record<string, unknown>; c: unknown; sig: string }
    const spoil: ((w: typeof w0) => unknown)[] = [
      w => ({ ...w, sig: w.sig.replace(/^./, x => (x === 'A' ? 'B' : 'A')) }),
      w => ({ ...w, ev: { ...w.ev, ts: (w.ev.ts as number) + 1 } }),
      w => ({ ...w, ev: { ...w.ev, seq: -1 } }),
      w => ({ ev: w.ev, c: w.c }),
      () => 'not an event',
      () => null,
      w => ({ ...w, ev: { ...w.ev, ap: ['x'] } }),
      w => ({ ...w, extra: 1, ev: { ...w.ev, a: 'nobody' } }),
      w => ({ ...w, ev: { ...w.ev, t: 'genesis' } }),
      w => ({ ...w, c: { body: 'x'.repeat(100_000) } }),
    ]
    const bad = Array.from({ length: 50 }, (_, i) => spoil[i % spoil.length](w0))
    const all = [...ok.slice(0, 225), ...bad, ...ok.slice(225)]
    const host = (c.servers as unknown as { host: LocalHost }).host
    const off = await host.check(room, all)
    const page = await Promise.all(all.map(w => c.servers.check(room, w as Wire)))
    const plain = (v: { ok: boolean; id?: string | null; later?: boolean }) =>
      v.ok ? { ok: true, id: v.id } : { ok: false, id: v.id, later: v.later }
    expect(off!.map(plain)).toEqual(page.map(plain))
    expect(off!.filter(v => !v.ok).length).toBeGreaterThanOrEqual(50)
  }, 90_000)
})

async function backlog(n: number) {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  const room = await a.servers.create('History')
  const ch = general(a, room)
  await joinWithCode(clock, a, room, b)
  await pump(
    clock,
    () => a.servers.sumOf(room).count === b.servers.sumOf(room).count,
    'members agree'
  )
  await b.node.setPaused(true)
  const ids: string[] = []
  for (let i = 0; i < n; i++)
    ids.push(await a.servers.messages.send(room, { ch, body: 'History ' + i }))
  const rows = await Promise.all(ids.map(id => a.store.db.get('events', id)))
  return { clock, hub, b, room, ch, ids, wires: rows.map(r => r!.wire) }
}

describe('peer history writes', () => {
  test('a 200-message answer commits once, in order, and survives a restart', async () => {
    const { clock, hub, b, room, ch, ids, wires } = await backlog(200)
    const prior = (await b.store.room(room))!
    const orig = IDBDatabase.prototype.transaction
    let writes = 0
    IDBDatabase.prototype.transaction = function (stores, mode, options) {
      const names = typeof stores === 'string' ? [stores] : [...stores]
      if (this.name === b.db && mode === 'readwrite' && names.includes('events')) writes++
      return orig.call(this, stores, mode, options)
    }
    try {
      expect(await asBatch(b, room, wires, clock.now())).toEqual(ids.map(() => 'new'))
    } finally {
      IDBDatabase.prototype.transaction = orig
    }
    expect(writes).toBe(1)
    expect(await asBatch(b, room, wires, clock.now())).toEqual(ids.map(() => 'dup'))
    const rows = (await roomEvents(b, room)).filter(r => r.seq > prior.lastSeq)
    expect(rows.map(r => r.id)).toEqual(ids)
    expect(rows.map(r => r.seq)).toEqual(ids.map((_, i) => prior.lastSeq + 1 + i))
    expect((await b.store.db.getAllKeys('outbox')).filter(k => ids.includes(k))).toHaveLength(0)
    const saved = (await b.store.room(room))!
    expect(saved.count).toBe(prior.count + 200)
    stopMember(b)
    const reopened = await restart(hub, b, clock)
    expect(
      (await roomEvents(reopened, room)).filter(r => r.seq > prior.lastSeq).map(r => r.id)
    ).toEqual(ids)
    expect((await reopened.store.room(room))!.heads).toEqual(saved.heads)
    expect(await bodies(reopened, room, ch)).toContain('History 199')
  }, 90000)

  test('an evaluator reader cannot see an admission before its write commits', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const host = new LocalHost()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock, { servers: { resolver: host } })
    const room = await a.servers.create('Room')
    await joinWithCode(clock, a, room, b)
    await pump(
      clock,
      () => a.servers.sumOf(room).count === b.servers.sumOf(room).count,
      'members agree'
    )
    await b.node.setPaused(true)
    const first = await a.servers.emitter.setName(room, 'First')
    const last = await a.servers.emitter.setName(room, 'Last')
    const checks = await Promise.all(
      [first, last].map(async id =>
        b.servers.check(room, (await a.store.db.get('events', id))!.wire)
      )
    )
    const original = IDBObjectStore.prototype.put
    let read: Promise<string[]> | undefined
    IDBObjectStore.prototype.put = function (value, key) {
      if (this.transaction.db.name === b.db && this.name === 'events' && value.id === last) {
        read = host.diff(room, [room, last], [], 100)
        throw new DOMException('Interrupted', 'AbortError')
      }
      return original.call(this, value, key)
    }
    try {
      const batch = b.servers.receive.batch(room)
      expect((await batch.many(checks, clock.now())).stored).toEqual([])
      expect(read).not.toBeUndefined()
      expect(await read).toEqual([room])
      expect(b.servers.sumOf(room).settings?.name).toBe('Room')
      for (const v of checks) {
        if (!v.ok) throw new Error('wire')
        IDBObjectStore.prototype.put = original
        expect((await batch.insert(v.id, v.wire, clock.now())).status).toBe('new')
      }
      await batch.done()
      expect(await host.diff(room, [last], [], 100)).toContain(last)
      expect(b.servers.sumOf(room).settings?.name).toBe('Last')
    } finally {
      IDBObjectStore.prototype.put = original
    }
  }, 90000)

  test('a storage failure commits only the individually retried prefix', async () => {
    const { clock, hub, b, room, ids, wires } = await backlog(12)
    const prior = (await b.store.room(room))!
    const original = IDBObjectStore.prototype.put
    const seen: string[] = []
    IDBObjectStore.prototype.put = function (value, key) {
      if (this.transaction.db.name === b.db && this.name === 'events' && value.id === ids[5]) {
        throw new DOMException('No space', 'QuotaExceededError')
      }
      return original.call(this, value, key)
    }
    try {
      const checks = await Promise.all(wires.map(w => b.servers.check(room, w)))
      const batch = b.servers.receive.batch(room)
      const retry = await batch.many(checks, clock.now())
      expect(retry.stored).toHaveLength(0)
      expect((await b.store.room(room))!.lastSeq).toBe(prior.lastSeq)
      for (const v of checks) {
        if (!v.ok) throw new Error('wire')
        try {
          expect((await batch.insert(v.id, v.wire, clock.now())).status).toBe('new')
          seen.push(v.id)
        } catch (e) {
          if (!(e instanceof DOMException && e.name === 'QuotaExceededError')) throw e
          break
        }
      }
      await batch.done()
    } finally {
      IDBObjectStore.prototype.put = original
    }
    expect(seen).toEqual(ids.slice(0, 5))
    stopMember(b)
    const reopened = await restart(hub, b, clock)
    const left = (await roomEvents(reopened, room)).filter(r => r.seq > prior.lastSeq)
    expect(left.map(r => r.id)).toEqual(seen)
    expect(await asBatch(reopened, room, wires.slice(5), clock.now())).toEqual(
      ids.slice(5).map(() => 'new')
    )
    expect((await reopened.store.room(room))!.count).toBe(prior.count + ids.length)
  }, 90000)
})
