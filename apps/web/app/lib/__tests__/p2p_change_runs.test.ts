import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { parseRoomPause } from '../invite_rules'
import { assignBit, CHANNELS, KICK, P, ROLES, SEND, SERVER } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import { needsOf } from '../p2p/automation_runner'
import { LOCAL } from '../p2p/limits'
import { PeerWorkers } from '../p2p/peer_workers'
import type { BuildContent } from '../p2p/server/emit'
import {
  carryChange,
  changeActions,
  changeDone,
  type ChangeAction,
  type ChangeRun,
  mayCarryChange,
  togglesOf,
} from '../p2p/server/change_runs'
import type { ServerCtx } from '../p2p/server/context'
import { assignRole } from '../p2p/server/roles'
import { carry } from '../p2p/server/runner'
import type { AutomationRan } from '../p2p/server/triggers'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

// The channel, role and join changes of P2P automations as runner devices carry them out, and
// how readers name the ops they post.

const CH = 'AAAAAAAAAAA'

const summary = (rules: number, bob = 0x7fffffff) =>
  ({
    rules,
    owners: ['own'],
    roles: {
      fans: { pos: 1, bits: 0 },
      kicker: { pos: 1, bits: KICK },
      top: { pos: 8, bits: 0 },
    },
    members: {
      own: { m: 'join', perms: 0x7fffffff, roles: [], rank: [9, ''] },
      bob: { m: 'join', perms: bob, roles: [], rank: [5, ''] },
      dan: { m: 'join', perms: 1, roles: [], rank: [-1, ''] },
    },
    channels: { [CH]: { name: 'general', kind: 'text', pos: 0 } },
    overwrites: {},
    everyone: P.ViewChannel | P.SendMessages,
    joins: null,
  }) as unknown as Summary

const action = (kind: ChangeAction['kind'], over: Partial<ChangeAction> = {}): ChangeAction => ({
  aid: kind,
  kind,
  role: null,
  channel: null,
  seconds: 0,
  minutes: 0,
  text: '',
  forSeconds: 0,
  ...over,
})

const runOn = (s: Summary, target = 'dan', toggles: Record<string, boolean> = {}): ChangeRun => ({
  s,
  author: 'own',
  me: 'bob',
  doc: 'd1',
  event: { kind: 'message_sent', at: 1, channel: CH, member: { name: target } },
  toggles,
})

const NOW = 1_700_000_000_000

// A device that records the ops it would sign instead of signing them.
const recorder = (s: Summary) => {
  const ops: { t: string; c: Record<string, unknown> }[] = []
  const emit = async (_room: string, t: string, content: BuildContent) => {
    const plan = { ap: [], aclSeq: 1, seq: 1, seen: {}, ts: NOW }
    ops.push({ t, c: await content(plan, NOW) })
    return `op${ops.length}`
  }
  const cx = {
    me: 'bob',
    sumOf: () => s,
    clock: { now: () => NOW },
    local: LOCAL,
    deps: { node: { workers: new PeerWorkers() } },
    nameOf: (ik: string) => ik,
    locked: (_room: string, run: () => Promise<unknown>) => run(),
    ensureRt: () => ({ loading: null }),
    emit,
    emitNow: emit,
  } as unknown as ServerCtx
  return { cx, ops }
}

describe('what a runner changes', () => {
  test('roles, channels, paused joins and timed forms are carried; approval windows are not', () => {
    for (const kind of [
      'add_role',
      'remove_role',
      'toggle_role',
      'lock_channel',
      'unlock_channel',
      'slowmode',
      'rename_channel',
      'pause_joins',
    ])
      expect(carry(kind)).toBe('change')
    expect(carry('require_approval')).toBe('not_built')
    expect(carry('delete_older')).toBe('cleanup')
    const actions = changeActions({
      actions: [
        { aid: 'a', type: 'add_role', role: 'fans' },
        { aid: 'b', type: 'add_role', role: 'fans', for_seconds: 60 },
        { aid: 'c', type: 'lock_channel', channel: { channel: CH }, for_seconds: 60 },
        { aid: 'd', type: 'slowmode', seconds: 5, for_seconds: 30 },
        { aid: 'e', type: 'lock_channel', channel: 'here' },
        { aid: 'f', type: 'rename_channel', channel: CH, text: 'quiet' },
        { aid: 'g', type: 'require_approval', minutes: 60 },
      ],
    })
    expect(actions.map(a => [a.aid, a.channel, a.forSeconds])).toEqual([
      ['a', null, 0],
      ['b', null, 60],
      ['c', CH, 60],
      ['d', null, 30],
      ['e', null, 0],
      ['f', CH, 0],
    ])
  })

  test('roles below both sides that pass the self-service rule, given by Assign roles from rules 5', async () => {
    await loadAutomation()
    const s = summary(6)
    const give = action('add_role', { role: 'fans' })
    expect(mayCarryChange(runOn(s), give)).toBe(true)
    expect(mayCarryChange(runOn(s), action('add_role', { role: 'top' }))).toBe(false)
    expect(mayCarryChange(runOn(s), action('add_role', { role: 'kicker' }))).toBe(false)
    expect(mayCarryChange(runOn(s, 'bob'), give)).toBe(false)
    expect(mayCarryChange(runOn(summary(6, ROLES)), give)).toBe(false)
    expect(mayCarryChange(runOn(summary(6, assignBit(6))), give)).toBe(true)
    expect(mayCarryChange(runOn(summary(4, ROLES)), give)).toBe(true)
    expect(needsOf('add_role', 4)).toBe(ROLES)
    expect(needsOf('add_role', 5)).toBe(assignBit(5))
    expect(needsOf('pause_joins', 6)).toBe(KICK | SERVER)
    expect(needsOf('lock_channel', 6)).toBe(CHANNELS)
  })

  test('locks, slow mode and renames need Manage channels; paused joins need Kick and Manage server', async () => {
    await loadAutomation()
    const lock = action('lock_channel')
    expect(mayCarryChange(runOn(summary(6)), lock)).toBe(true)
    expect(mayCarryChange(runOn(summary(6, KICK | SERVER)), lock)).toBe(false)
    expect(mayCarryChange(runOn(summary(6, CHANNELS | P.ViewChannel)), lock)).toBe(true)
    const pause = action('pause_joins', { minutes: 15 })
    expect(mayCarryChange(runOn(summary(6, KICK)), pause)).toBe(false)
    expect(mayCarryChange(runOn(summary(6, KICK | SERVER)), pause)).toBe(true)
  })

  test('each change is one op naming its doc, and its effect is seen once it is there', async () => {
    await loadAutomation()
    const s = summary(6)
    const { cx, ops } = recorder(s)
    const run = (a: ChangeAction, r = runOn(s)) => carryChange(cx, 'r', r, a)
    expect(await run(action('lock_channel'))).toBe('done')
    expect(await run(action('slowmode', { seconds: 30 }))).toBe('done')
    expect(await run(action('rename_channel', { channel: CH, text: 'quiet' }))).toBe('done')
    expect(await run(action('rename_channel', { channel: CH, text: 'calm' }))).toBe('skipped')
    expect(await run(action('add_role', { role: 'fans' }))).toBe('done')
    expect(await run(action('pause_joins', { minutes: 15 }))).toBe('done')
    const via = { auto: 'd1' }
    expect(ops).toEqual([
      { t: 'chperm', c: { ch: CH, subj: 'r:everyone', allow: 0, deny: SEND, via } },
      { t: 'channel', c: { id: CH, name: 'general', kind: 'text', pos: 0, slow: 30, via } },
      { t: 'channel', c: { id: CH, name: 'quiet', kind: 'text', pos: 0, via } },
      { t: 'assign', c: { to: 'dan', role: 'fans', via } },
      { t: 'joins', c: { p: true, until: NOW + 15 * 60_000, via } },
    ])
    const after = {
      ...s,
      channels: { [CH]: { name: 'quiet', kind: 'text', pos: 0, slow: 30 } },
      overwrites: { [CH]: { 'r:everyone': { allow: 0, deny: SEND } } },
      members: { ...s.members, dan: { ...s.members.dan, roles: ['fans'] } },
      joins: { p: true, until: NOW + 15 * 60_000 },
    } as unknown as Summary
    const done = (a: ChangeAction, r = runOn(after)) => changeDone(cx, 'r', r, a)
    expect(done(action('lock_channel'))).toBe(true)
    expect(done(action('unlock_channel'))).toBe(false)
    expect(done(action('slowmode', { seconds: 30 }))).toBe(true)
    expect(done(action('rename_channel', { channel: CH, text: 'quiet' }))).toBe(true)
    expect(done(action('add_role', { role: 'fans' }))).toBe(true)
    expect(done(action('remove_role', { role: 'fans' }))).toBe(false)
    expect(done(action('pause_joins', { minutes: 15 }))).toBe(true)
  })

  test('a timed lock, slow mode or role says when it ends and what was there before', async () => {
    await loadAutomation()
    const s = {
      ...summary(6),
      channels: { [CH]: { name: 'general', kind: 'text', pos: 0, slow: 4 } },
    } as unknown as Summary
    const { cx, ops } = recorder(s)
    const run = (a: ChangeAction) => carryChange(cx, 'r', runOn(s), a)
    expect(await run(action('lock_channel', { forSeconds: 60 }))).toBe('done')
    expect(await run(action('slowmode', { seconds: 30, forSeconds: 90 }))).toBe('done')
    expect(await run(action('add_role', { role: 'fans', forSeconds: 600 }))).toBe('done')
    expect(ops.map(o => o.c.via)).toEqual([
      { auto: 'd1', until: NOW + 60_000, was: 0 },
      { auto: 'd1', until: NOW + 90_000, was: 4 },
      { auto: 'd1', until: NOW + 600_000, was: 0 },
    ])
  })

  test('a toggle is resolved when the event comes and never flips back', async () => {
    await loadAutomation()
    const s = summary(6)
    const toggle = action('toggle_role', { role: 'fans' })
    const toggles = togglesOf(s, [toggle], 'dan')
    expect(toggles).toEqual({ toggle_role: true })
    const held = {
      ...s,
      members: { ...s.members, dan: { ...s.members.dan, roles: ['fans'] } },
    } as unknown as Summary
    expect(changeDone(recorder(held).cx, 'r', runOn(held, 'dan', toggles), toggle)).toBe(true)
    const { cx, ops } = recorder(held)
    expect(await carryChange(cx, 'r', runOn(held, 'dan', toggles), toggle)).toBe('skipped')
    expect(ops).toEqual([])
    expect(togglesOf(held, [toggle], 'dan')).toEqual({ toggle_role: false })
  })
})

const lockdown = {
  name: 'Lockdown',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['raid'] }],
  actions: [
    { aid: 'l', type: 'lock_channel' },
    { aid: 'f', type: 'add_role', role: '' },
  ],
}

const raid = {
  name: 'Raid',
  trigger: { type: 'join_rate', joins: 2, seconds: 600 },
  actions: [{ aid: 'p', type: 'pause_joins', minutes: 15 }],
}

const watch = {
  name: 'Watch',
  trigger: { type: 'member_left' },
  actions: [{ aid: 'n', type: 'notify', text: 'Gone' }],
}

describe('runners on the net', () => {
  afterEach(() => stopAll())

  const setup = async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const ran: { who: string; ran: AutomationRan }[] = []
    const watching = (who: string) => ({
      automationRan: (_room: string, r: AutomationRan) => void ran.push({ who, ran: r }),
    })
    const a = await makeMember(hub, 'Alice', clock, { servers: watching('alice') })
    let bobRuns = NO_RUNS
    const b = await makeMember(hub, 'Bob', clock, {
      servers: { ...watching('bob'), automations: () => bobRuns },
    })
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: ROLES | assignBit(6) | KICK | CHANNELS | SERVER | P.ViewChannel | P.SendMessages,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
    const ready = (docs: number) =>
      pump(
        clock,
        async () =>
          sees(a, b) &&
          sees(b, a) &&
          (await b.servers.docs.roomDocs(room)).autos.length === docs &&
          b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
        'Alice and Bob see each other and the docs',
        1_000
      )
    return { clock, hub, ran, a, b, room, mods, ready }
  }

  test('one of two devices locks the channel and gives the role, the other stands down, and readers believe only a via they can check', async () => {
    const { clock, hub, ran, a, b, room, ready } = await setup()
    const c = await makeMember(hub, 'Cora', clock)
    await joinWithCode(clock, a, room, c)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: 0x1565c0, bits: 0 })
    const autos = p2pAutomations(a.servers, room)
    const body = {
      ...lockdown,
      actions: [lockdown.actions[0], { ...lockdown.actions[1], role: fans }],
    }
    const saved = await autos.create(body)
    const other = await autos.create(watch)
    if (!('ok' in saved) || !('ok' in other)) throw new Error('not saved')
    await ready(2)
    const ch = general(c, room)
    await c.servers.messages.send(room, { ch, body: 'raid incoming' })
    const locked = (m: Member) =>
      ((m.servers.sumOf(room).overwrites[ch]?.['r:everyone']?.deny ?? 0) & SEND) !== 0
    const given = (m: Member) => m.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans)
    await pump(
      clock,
      () => locked(a) && locked(b) && locked(c) && !!given(a) && !!given(c),
      'the channel is locked and Cora has Fans',
      100
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const runs = ran.filter(r => r.ran.automation === saved.ok.id)
    expect(runs.length).toBe(1)
    expect(runs[0].ran.carried).toEqual([
      { aid: 'l', kind: 'lock_channel', carried: 'done' },
      { aid: 'f', kind: 'add_role', carried: 'done' },
    ])

    const dan = await makeMember(hub, 'Dan', clock)
    await joinWithCode(clock, a, room, dan)
    await assignRole(
      b.servers as unknown as ServerCtx,
      room,
      dan.node.ik,
      fans,
      undefined,
      other.ok.id
    )
    await pump(
      clock,
      () => !!a.servers.sumOf(room).members[dan.node.ik]?.roles.includes(fans),
      'Dan has Fans',
      100
    )
    const log = await a.servers.modlog.moderationLog(room, null)
    const lock = log?.events.find(e => e.t === 'chperm' && e.c.ch === ch)
    expect(lock?.c.via).toEqual({ auto: saved.ok.id })
    expect(lock?.auto).toBe('Lockdown')
    const of = (ik: string) => log?.events.find(e => e.t === 'assign' && e.c.to === ik)
    expect(of(c.node.ik)?.auto).toBe('Lockdown')
    expect(of(dan.node.ik)?.c.via).toEqual({ auto: other.ok.id })
    expect(of(dan.node.ik)?.auto).toBeUndefined()
  }, 240_000)

  test('a runner holding Kick pauses joins once a burst of joins passes the rate', async () => {
    const { clock, hub, ran, a, b, room, ready } = await setup()
    const autos = p2pAutomations(a.servers, room)
    const saved = await autos.create(raid)
    if (!('ok' in saved)) throw new Error('not saved')
    await ready(1)
    for (const name of ['Cora', 'Dan', 'Eve']) {
      const m = await makeMember(hub, name, clock)
      await joinWithCode(clock, a, room, m)
    }
    const paused = (m: Member) => parseRoomPause(m.servers.sumOf(room).joins) !== null
    await pump(clock, () => paused(a) && paused(b), 'joins are paused', 200)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const runs = ran.filter(
      r => r.ran.automation === saved.ok.id && r.ran.carried[0]?.carried === 'done'
    )
    expect(runs.length).toBe(1)
    expect((a.servers.sumOf(room).joins as Record<string, unknown>).via).toEqual({
      auto: saved.ok.id,
    })
    const log = await a.servers.modlog.moderationLog(room, null)
    expect(log?.events.find(e => e.t === 'joins')?.auto).toBe('Raid')
  }, 240_000)
})
