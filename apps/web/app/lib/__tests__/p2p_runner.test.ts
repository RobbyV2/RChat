import { describe, expect, test } from 'bun:test'
import { consent, NO_RUNS, setAutomation, setRunsHere, type DeviceRuns } from '../automation_device'
import { ROLES } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import { CAP_MS, delayMs, order, standsDown, STEP_MS, withinRate } from '../p2p/automation_runner'
import { AGREED } from '../p2p/limits'
import type { ServerCtx } from '../p2p/server/context'
import { carry, take, type Taken, type Turn } from '../p2p/server/runner'
import { ManualClock } from './p2p_net'

// Devices of a P2P server deciding which of them carries out an automation's action: each one
// on the same summary, with its own setting, taking turns on one clock.

interface World {
  clock: ManualClock
  s: Summary
  online: string[]
  acts: string[]
}

const member = (perms: number) => ({ m: 'join', perms, roles: [], rank: [1, ''] })

const world = (online: string[]): World => ({
  clock: new ManualClock(),
  s: {
    owners: ['alice'],
    roles: {},
    autoState: null,
    members: {
      alice: member(0x7fffffff),
      bob: member(ROLES),
      carol: member(ROLES),
      erin: member(0),
    },
  } as unknown as Summary,
  online,
  acts: [],
})

const device = (w: World, me: string, runs: DeviceRuns = NO_RUNS, asked: string[][] = []) =>
  ({
    me,
    clock: w.clock,
    sumOf: () => w.s,
    gossip: { online: () => new Set(w.online) },
    deps: {
      automations: () => runs,
      askAutomations: (_room: string, authors: string[]) => asked.push(authors),
    },
  }) as unknown as ServerCtx

const turn = (w: World, me: string, over: Partial<Turn> = {}): Turn => ({
  room: 'r',
  event: 'e1',
  authors: ['alice'],
  automation: 'a1',
  locked: false,
  pausable: true,
  moderation: false,
  allowed: () => true,
  eligible: (s, ik) => s.owners.includes(ik) || (s.members[ik]?.perms ?? 0) !== 0,
  done: () => w.acts.length > 0,
  act: async () => {
    w.acts.push(me)
  },
  ...over,
})

const yes = (...authors: string[]) =>
  authors.reduce((d, a) => consent(d, 'r', a), NO_RUNS as DeviceRuns)

describe('two devices online', () => {
  test('only the first in the order acts; the second stands down once it sees the effect', async () => {
    const w = world(['alice', 'bob'])
    const [first, second] = order('e1', ['alice', 'bob'])
    const taken = ['alice', 'bob'].map(me => take(device(w, me, yes('alice')), turn(w, me)))
    await w.clock.advance(0)
    expect(w.acts).toEqual([first])
    await w.clock.advance(STEP_MS)
    const [a, b] = await Promise.all(taken)
    const by: Record<string, Taken> = { alice: a, bob: b }
    expect(by[first]).toBe('acted')
    expect(by[second]).toBe('seen')
    expect(w.acts).toEqual([first])
  })

  test('the second acts at its turn when the first never does', async () => {
    const w = world(['alice', 'bob'])
    const [first, second] = order('e1', ['alice', 'bob'])
    const taken = take(device(w, second, yes('alice')), turn(w, second))
    await w.clock.advance(STEP_MS - 1)
    expect(w.acts).toEqual([])
    await w.clock.advance(1)
    expect(await taken).toBe('acted')
    expect(w.acts).toEqual([second])
    expect(first).not.toBe(second)
  })

  test('a device waiting its turn on an event takes no second turn on it', async () => {
    const w = world(['alice'])
    const cx = device(w, 'alice')
    const one = take(cx, turn(w, 'alice'))
    expect(await take(cx, turn(w, 'alice'))).toBe('busy')
    await w.clock.advance(0)
    expect(await one).toBe('acted')
  })

  test('turns are 2 s apart and the last waits at most 20 s', async () => {
    expect([0, 1, 2, 9, 10, 40].map(delayMs)).toEqual([0, 2_000, 4_000, 18_000, 20_000, 20_000])
    expect(CAP_MS).toBe(20_000)
    const names = Array.from({ length: 15 }, (_, i) => `m${i}`)
    const w = world(names)
    for (const n of names) (w.s.members as Record<string, unknown>)[n] = member(ROLES)
    const last = order('e1', names)[14]
    const taken = take(device(w, last, yes('alice')), turn(w, last))
    await w.clock.advance(CAP_MS - 1)
    expect(w.acts).toEqual([])
    await w.clock.advance(1)
    expect(await taken).toBe('acted')
  })
})

describe('a device stands down', () => {
  test('with the setting off, for an automation left to others, or by its author until asked', async () => {
    const w = world(['bob'])
    const off = setRunsHere(NO_RUNS, 'r', false)
    expect(await take(device(w, 'bob', off), turn(w, 'bob'))).toBe('off')
    const left = setAutomation(yes('alice'), 'r', 'a1', false)
    expect(await take(device(w, 'bob', left), turn(w, 'bob'))).toBe('excepted')
    const asked: string[][] = []
    expect(await take(device(w, 'bob', NO_RUNS, asked), turn(w, 'bob'))).toBe('ask')
    expect(asked).toEqual([['alice']])
    expect(await take(device(w, 'erin', yes('alice')), turn(w, 'erin'))).toBe('off')
    expect(w.acts).toEqual([])
  })

  test('while automations are paused, unless the doc is locked or Pause all does not stop it', async () => {
    const w = world(['alice'])
    w.s = { ...w.s, autoState: { paused: true } } as unknown as Summary
    expect(await take(device(w, 'alice'), turn(w, 'alice'))).toBe('paused')
    const locked = take(device(w, 'alice'), turn(w, 'alice', { locked: true }))
    await w.clock.advance(0)
    expect(await locked).toBe('acted')
    const onb = take(device(w, 'alice'), turn(w, 'alice', { event: 'e2', pausable: false }))
    await w.clock.advance(0)
    expect(await onb).toBe('seen')
  })

  test('when the author and the runner do not both cover the action', async () => {
    const w = world(['alice'])
    expect(await take(device(w, 'alice'), turn(w, 'alice', { allowed: () => false }))).toBe(
      'authority'
    )
    expect(await take(device(w, 'erin', yes('alice')), turn(w, 'erin'))).toBe('off')
  })

  test('when it is not among the members who may run it', async () => {
    const w = world(['alice', 'bob'])
    expect(
      await take(device(w, 'bob', yes('alice')), turn(w, 'bob', { eligible: () => false }))
    ).toBe('not_candidate')
  })
})

describe('the ACL rate', () => {
  test('keeps half of it for kicks and bans', () => {
    expect(withinRate(29, 60, false)).toBe(true)
    expect(withinRate(30, 60, false)).toBe(false)
    expect(withinRate(59, 60, true)).toBe(true)
    expect(withinRate(60, 60, true)).toBe(false)
    const base = { paused: false, locked: false, allowed: true, recent: 0, rate: 60 }
    expect(standsDown({ ...base, moderation: false })).toBeNull()
    expect(standsDown({ ...base, recent: 30, moderation: false })).toBe('rate')
    expect(standsDown({ ...base, recent: 30, moderation: true })).toBeNull()
    expect(standsDown({ ...base, paused: true, moderation: false })).toBe('paused')
    expect(standsDown({ ...base, paused: true, locked: true, moderation: false })).toBeNull()
    expect(standsDown({ ...base, allowed: false, moderation: true })).toBe('authority')
  })

  test("a runner's own ops count, and other ops stop at half while kicks go on", async () => {
    const w = world(['carol'])
    const cx = device(w, 'carol', yes('alice'))
    const half = AGREED.w3mod / 2
    for (let i = 0; i < half; i++) {
      const done = take(cx, turn(w, 'carol', { event: `e${i}`, done: () => false }))
      await w.clock.advance(0)
      expect(await done).toBe('acted')
    }
    expect(await take(cx, turn(w, 'carol', { event: 'over', done: () => false }))).toBe('rate')
    const kick = take(cx, turn(w, 'carol', { event: 'kick', moderation: true, done: () => false }))
    await w.clock.advance(0)
    expect(await kick).toBe('acted')
    await w.clock.advance(AGREED.win)
    const later = take(cx, turn(w, 'carol', { event: 'later', done: () => false }))
    await w.clock.advance(0)
    expect(await later).toBe('acted')
  })
})

describe('actions of automation docs', () => {
  test('moderation, posts, changes and cleanups are carried out, the rest is not built, and a kind this build does not know is skipped', () => {
    for (const k of ['kick', 'ban', 'timeout', 'hold', 'strip_roles', 'delete_message', 'block'])
      expect(carry(k)).toBe('moderation')
    for (const k of ['send_message', 'reply', 'start_thread', 'react', 'pin'])
      expect(carry(k)).toBe('post')
    for (const k of ['add_role', 'lock_channel', 'rename_channel', 'pause_joins'])
      expect(carry(k)).toBe('change')
    expect(carry('delete_older')).toBe('cleanup')
    expect(carry('quarantine')).toBe('moderation')
    for (const k of ['notify', 'require_approval']) expect(carry(k)).toBe('not_built')
    expect(carry('teleport')).toBe('unknown')
  })
})
