import { describe, expect, test } from 'bun:test'
import type { EventRecord } from '../p2p/db'
import type { Wire } from '../p2p/event_v1'
import type { AclRoom } from '../p2p/acl_room'
import type { LocalHost } from '../p2p/resolve_host'
import {
  deliver,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  signed,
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
  const batch = m.servers.batch(room)
  const out: string[] = []
  try {
    for (const w of wires) {
      const v = await m.servers.check(room, w)
      if (!v.ok) out.push(v.later ? 'later' : 'malformed')
      else out.push((await batch.insert(v.id, v.wire, now)).status)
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
    await d.servers.send(room, { ch, body: `d${i}` })
    await e.servers.send(room, { ch, body: `e${i}` })
  }
  await pump(
    clock,
    async () => (await roomEvents(a, room)).filter(r => r.layer === 'c').length >= 12,
    'alice has them'
  )
  await a.servers.ban(room, e.node.ik)
  await a.servers.send(room, { ch, body: 'after the ban' })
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
    expect(c.servers.view(room)?.members.map(m => [m.ik, m.m])).toEqual(
      b.servers.view(room)?.members.map(m => [m.ik, m.m])
    )
  }, 90_000)

  test('one delta per batch of ACL events', async () => {
    const { clock, b, c, room, wires } = await world()
    const acl = wires.filter(w => (w.ev as unknown as { L: string }).L === 'a')
    const counted = (m: Member) => {
      const r = (m.servers as unknown as { host: LocalHost }).host.rooms.get(room) as AclRoom
      const calls = { n: 0 }
      const delta = r.delta.bind(r)
      r.delta = () => {
        calls.n++
        return delta()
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
