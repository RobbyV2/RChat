import { describe, expect, test } from 'bun:test'
import { canView, P } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import {
  bridgesOf,
  GATE_BITS,
  gatePlan,
  type GateProgress,
  runGate,
  takenBits,
} from '../p2p/member_gate'
import { chanFactsOf } from '../p2p/state'
import { general, Hub, joinWithCode, makeMember, ManualClock, pump } from './p2p_server_net'

const views = (s: Summary, ik: string, ch: string) => canView(chanFactsOf(s), ik, ch)

describe('the plan', () => {
  const summary = (over: Partial<Summary>): Summary =>
    ({
      rules: 5,
      owners: ['own'],
      members: {},
      roles: {},
      everyone: GATE_BITS | P.Invite,
      channels: { lobby: {}, chat: {} },
      overwrites: {},
      visitors: null,
      ...over,
    }) as Summary
  const member = (roles: string[] = [], m = 'join') => ({ m, roles }) as Summary['members'][string]
  const setup = { role: 'mem', name: 'Member', waitingRooms: ['lobby', 'gone'], talk: false }

  test('covers everyone in the server but the identities that post for visitors', () => {
    const s = summary({
      members: {
        b: member(),
        a: member(),
        own: member(),
        mod: member(['mods']),
        half: member(['readers']),
        left: member([], 'leave'),
        bridge: member(),
      },
      roles: {
        mods: { pos: 2, bits: GATE_BITS | P.Kick },
        readers: { pos: 3, bits: P.ViewChannel },
      },
      visitors: { bridges: ['bridge', 7] } as unknown as Summary['visitors'],
    })
    expect(bridgesOf(s)).toEqual(['bridge'])
    expect(gatePlan(s, setup)).toEqual({
      role: null,
      give: ['a', 'b', 'half'],
      total: 5,
      rooms: ['lobby'],
      everyone: GATE_BITS,
      done: false,
    })
  })

  test('is done when the role holds both bits, everyone has it and @everyone holds neither', () => {
    const s = summary({
      members: { a: member(['mem']), b: member(['mem', 'x']) },
      roles: { mem: { pos: 1, bits: GATE_BITS } },
      everyone: P.Invite,
      overwrites: { lobby: { 'r:everyone': { allow: P.ViewChannel, deny: 0 } } },
    })
    expect(gatePlan(s, setup)).toMatchObject({ role: 'mem', give: [], rooms: [], done: true })
    expect(gatePlan(s, { ...setup, talk: true })).toMatchObject({ rooms: ['lobby'], done: false })
    expect(gatePlan({ ...s, everyone: P.Invite | P.SendMessages }, setup)).toMatchObject({
      everyone: P.SendMessages,
      done: false,
    })
    expect(gatePlan({ ...s, members: { ...s.members, c: member() } }, setup)).toMatchObject({
      give: ['c'],
      total: 3,
      done: false,
    })
  })
})

describe('a gate without waiting rooms', () => {
  test('takes only Send messages from @everyone, so people who wait read what everyone reads', () => {
    const s = {
      rules: 5,
      owners: ['own'],
      members: { a: { m: 'join', roles: ['mem'] } },
      roles: { mem: { pos: 1, bits: GATE_BITS } },
      everyone: GATE_BITS,
      channels: { chat: {} },
      overwrites: {},
      visitors: null,
    } as unknown as Summary
    const setup = { role: 'mem', name: 'Member', waitingRooms: [], talk: false }
    expect(takenBits(setup)).toBe(P.SendMessages)
    expect(gatePlan(s, setup)).toMatchObject({ everyone: P.SendMessages, done: false })
    expect(gatePlan({ ...s, everyone: P.ViewChannel }, setup)).toMatchObject({ done: true })
  })
})

describe('setting the gate up in a server', () => {
  test('everyone already in gets the role before @everyone loses the bits, and a later joiner sees only the waiting room', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Carol', clock)
    const d = await makeMember(hub, 'Dave', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    const lobby = general(a, room)
    const chat = (await a.servers.addChannel(room, 'chat')) as string
    const setup = { role: null, name: 'Member', waitingRooms: [lobby], talk: false }
    const steps: GateProgress[] = []

    await joinWithCode(clock, a, room, d)
    const first = await runGate(a.servers, room, setup, 1, p => steps.push(p))
    expect(first).toMatchObject({ given: 2, total: 3, blocked: [], done: false })
    const mid = a.servers.sumOf(room)
    expect(mid.everyone & GATE_BITS).toBe(GATE_BITS)
    expect(mid.roles[first.role]).toMatchObject({ bits: GATE_BITS, name: 'Member' })

    const kept = { ...setup, role: first.role }
    const second = await runGate(a.servers, room, kept, 10, p => steps.push(p))
    expect(second).toEqual({ role: first.role, given: 3, total: 3, blocked: [], done: true })
    expect(steps.map(p => p.given)).toEqual([2, 3, 3])
    const s = a.servers.sumOf(room)
    expect(s.everyone & GATE_BITS).toBe(0)
    expect(Object.keys(s.roles).length).toBe(Object.keys(mid.roles).length)
    for (const m of [b, d]) expect(s.members[m.node.ik].roles).toContain(first.role)
    expect(s.members[a.node.ik].roles).toEqual([])
    expect(gatePlan(s, kept).done).toBe(true)
    expect(await runGate(a.servers, room, kept, 10)).toMatchObject({ done: true })

    await pump(
      clock,
      () => (b.servers.sumOf(room).everyone & GATE_BITS) === 0,
      'Bob has the change'
    )
    for (const ch of [lobby, chat]) expect(views(b.servers.sumOf(room), b.node.ik, ch)).toBe(true)

    await joinWithCode(clock, a, room, c)
    const late = a.servers.sumOf(room)
    expect(views(late, c.node.ik, lobby)).toBe(true)
    expect(views(late, c.node.ik, chat)).toBe(false)
    expect(gatePlan(late, kept)).toMatchObject({ give: [c.node.ik], done: false })
  }, 120_000)
})
