import { afterEach, describe, expect, test } from 'bun:test'
import { FastEval } from '../p2p/acl/eval'
import { P } from '../p2p/acl/rules'
import { AclRoom, IMPL } from '../p2p/acl_room'
import { evalKey, type StoredEval } from '../p2p/eval_store'
import { LocalHost } from '../p2p/resolve_host'
import { evalSummary } from './p2p_acl_world'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopMember,
} from './p2p_server_net'
import { ServerWorld } from './p2p_server_world'

// A room's current evaluation, stored next to its events: a reload takes it instead of
// evaluating again when it is of exactly the events restored, and works it out again otherwise.

// Evaluations of the whole index (the restore's sample check evaluates a few pasts).
let computes = 0
const compute = FastEval.prototype.compute
FastEval.prototype.compute = function (this: FastEval) {
  if (this.mS === null) computes++
  return compute.call(this)
}
afterEach(() => {
  computes = 0
})

// A server with roles, a kick, a leave and messages.
const universe = () => {
  const w = ServerWorld.create('O')
  const ch = w.channel('O')
  for (const n of ['B', 'C', 'D', 'E']) w.join('O', n)
  w.ok('O', 'role_create', { pos: 3, bits: P.Kick })
  w.ok('O', 'assign', { to: w.who('B').a, role: w.acl.at(-1)!.id })
  w.ok('C', 'msg', { body: 'c', ch })
  w.ok('B', 'kick', p => ({ to: w.who('C').a, seen: p.seen ?? {} }), { to: w.who('C').a })
  w.ok('D', 'msg', { body: 'd', ch })
  w.ok('D', 'leave', p => ({ seen: p.seen ?? {} }))
  w.ok('E', 'msg', { body: 'e', ch })
  return { w, ch }
}

const stored = (w: ServerWorld): StoredEval => structuredClone(w.room.evalOut()!)

const cold = (w: ServerWorld, ev?: unknown, acl = w.acl) => {
  const r = new AclRoom(w.srv, { agreed: w.agreed, local: w.local })
  const out = r.restore(acl, w.contents, [], [], [], ev)
  return { r, out }
}

describe('persisted evaluation', () => {
  test('a reload adopts a matching evaluation without evaluating', () => {
    const { w } = universe()
    const ev = stored(w)
    computes = 0
    const { r, out } = cold(w, ev)
    expect(out.adopted).toBe(true)
    expect(out.mismatch).toBe(false)
    r.delta()
    expect(r.summary()).toEqual(w.room.summary())
    expect(computes).toBe(0)
    // Nothing changed since: nothing to store again.
    expect(r.evalOut()).toBeNull()
  })

  test('a changed event set, another IMPL, corrupt bytes or another room re-run', () => {
    const { w } = universe()
    const ev = stored(w)
    const cases: [string, unknown, typeof w.acl][] = [
      ['changed events', ev, w.acl.slice(0, -1)],
      ['another impl', { ...ev, impl: IMPL + 1 }, w.acl],
      ['corrupt bits', { ...ev, ev: { ...ev.ev, X: 'x' } }, w.acl],
      ['corrupt length', { ...ev, ev: { ...ev.ev, tail: ev.ev.tail.slice(1) } }, w.acl],
      ['another room', { ...ev, room: 'elsewhere' }, w.acl],
      [
        'another digest',
        { ...ev, digest: ev.digest.replace(/^./, c => (c === 'A' ? 'B' : 'A')) },
        w.acl,
      ],
      ['not an object', 'stored', w.acl],
    ]
    for (const [what, bad, acl] of cases) {
      computes = 0
      const { r, out } = cold(w, bad, acl)
      expect([what, out.adopted]).toEqual([what, false])
      r.delta()
      expect([what, computes]).toEqual([what, 1])
    }
  })

  test('the stored evaluation equals a fresh one, and so does what follows', () => {
    const { w, ch } = universe()
    const ev = stored(w)
    const a = cold(w, ev).r
    const b = cold(w).r
    expect(evalSummary(a.r.state())).toBe(evalSummary(b.r.state()))
    const ids = w.contents.map(m => m.id)
    expect(a.display(ids)).toEqual(b.display(ids))
    // New events after the reload, on the heads and off them, decide alike.
    const more = [
      w.build('B', 'mark', {}),
      w.build('E', 'msg', { body: 'later', ch }),
      w.build('O', 'ban', p => ({ to: w.who('E').a, seen: p.seen ?? {} }), { to: w.who('E').a }),
    ]
    for (const { id, wire } of more) {
      const ra =
        wire.ev.L === 'a'
          ? a.receiveAcl(id, wire as never, w.now)
          : a.receiveContent(id, wire as never, w.now)
      const rb =
        wire.ev.L === 'a'
          ? b.receiveAcl(id, wire as never, w.now)
          : b.receiveContent(id, wire as never, w.now)
      expect(ra).toEqual(rb)
    }
    expect(a.summary()).toEqual(b.summary())
    expect(evalSummary(a.r.state())).toBe(evalSummary(b.r.state()))
    const all = [...ids, more[1].id]
    expect(a.display(all)).toEqual(b.display(all))
  })
})

describe('persisted evaluation on a device', () => {
  test('a member that starts again takes its stored evaluation', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Stored')
    await joinWithCode(clock, a, room, b)
    await a.servers.messages.send(room, { ch: general(a, room), body: 'kept' })
    await pump(
      clock,
      async () => (await b.store.meta(evalKey(room))) !== undefined,
      'b stored it',
      1_000
    )
    await pump(
      clock,
      () => b.servers.views.view(room)?.members.length === 2,
      'b sees both members',
      1_000
    )
    const before = b.servers.sumOf(room)
    stopMember(b)
    b.store.close()
    const host = new LocalHost()
    const loads: boolean[] = []
    const load = host.load.bind(host)
    host.load = async (...args: Parameters<LocalHost['load']>) => {
      const out = await load(...args)
      loads.push(out.adopted)
      return out
    }
    const b2 = await makeMember(hub, 'Bob', clock, { db: b.db, servers: { resolver: host } })
    await pump(clock, () => loads.length > 0, 'b loaded the room', 1_000)
    expect(loads[0]).toBe(true)
    expect(b2.servers.sumOf(room).members).toEqual(before.members)
  }, 90_000)
})
