import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { CHANNELS, KICK, MESSAGES, ROLES } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import type { ServerCtx } from '../p2p/server/context'
import {
  carryOut,
  effectOf,
  mayCarry,
  type ModAction,
  type ModRun,
} from '../p2p/server/moderation_runs'
import { kick } from '../p2p/server/roles'
import { LOCAL } from '../p2p/limits'
import { PeerWorkers } from '../p2p/peer_workers'
import type { BuildContent } from '../p2p/server/emit'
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

// The moderation actions of P2P automations as runner devices carry them out, and how readers
// name the ops they post.

const summary = (rules: number) =>
  ({
    rules,
    owners: ['own'],
    roles: { mem: { pos: 1, bits: 0 }, low: { pos: 2, bits: 0 }, top: { pos: 8, bits: 0 } },
    members: {
      own: { m: 'join', perms: 0x7fffffff, roles: [], rank: [9, ''] },
      bob: { m: 'join', perms: 0x7fffffff, roles: [], rank: [5, ''] },
      carol: { m: 'join', perms: 1, roles: ['mem', 'low', 'top'], rank: [8, 'top'] },
      dan: { m: 'join', perms: 1, roles: ['mem', 'low'], rank: [2, 'low'] },
    },
  }) as unknown as Summary

const action = (kind: ModAction['kind'], over: Partial<ModAction> = {}): ModAction => ({
  aid: kind,
  kind,
  seconds: 600,
  purgeH: 0,
  thenUnban: false,
  reason: '',
  ...over,
})

const runOn = (s: Summary, target: string, memberRole: string | null = 'mem'): ModRun => ({
  s,
  now: 0,
  author: 'own',
  me: 'bob',
  event: { kind: 'message_sent', at: 1, member: { name: target } },
  memberRole,
})

// A device that records the ops it would sign instead of signing them.
const recorder = (s: Summary) => {
  const ops: { t: string; c: Record<string, unknown> }[] = []
  const emit = async (_room: string, t: string, content: BuildContent) => {
    const plan = { ap: [], aclSeq: 1, seq: 1, seen: {}, ts: 1_700_000_000_000 }
    ops.push({ t, c: await content(plan, plan.ts) })
    return `op${ops.length}`
  }
  const cx = {
    me: 'bob',
    sumOf: () => s,
    clock: { now: () => 1_700_000_000_000 },
    local: LOCAL,
    deps: { node: { workers: new PeerWorkers() } },
    locked: (_room: string, run: () => Promise<unknown>) => run(),
    ensureRt: () => ({ loading: null }),
    emit,
    emitNow: emit,
  } as unknown as ServerCtx
  return { cx, ops }
}

describe('what a runner may carry out', () => {
  test('a timeout needs rules that read timeouts, a hold the Member role, and both sides above the member', async () => {
    await loadAutomation()
    expect(mayCarry(runOn(summary(4), 'dan'), action('timeout'))).toBe(false)
    expect(mayCarry(runOn(summary(5), 'dan'), action('timeout'))).toBe(true)
    expect(mayCarry(runOn(summary(5), 'dan', null), action('hold'))).toBe(false)
    expect(mayCarry(runOn(summary(5), 'dan'), action('hold'))).toBe(true)
    expect(mayCarry(runOn(summary(5), 'carol'), action('kick'))).toBe(false)
    expect(mayCarry(runOn(summary(5), 'dan'), action('kick'))).toBe(true)
    expect(mayCarry(runOn(summary(5), 'dan'), action('ban', { thenUnban: true }))).toBe(true)
  })

  test('a hold takes the Member role and a strip the roles below both sides, each op naming its doc', async () => {
    await loadAutomation()
    const s = summary(5)
    const { cx, ops } = recorder(s)
    expect(await carryOut(cx, 'r', runOn(s, 'dan'), action('hold', { reason: 'Spam' }), 'd1')).toBe(
      'done'
    )
    expect(ops).toEqual([
      { t: 'revoke', c: { to: 'dan', role: 'mem', seen: {}, reason: 'Spam', via: { auto: 'd1' } } },
    ])
    ops.length = 0
    expect(await carryOut(cx, 'r', runOn(s, 'dan'), action('strip_roles'), 'd1')).toBe('done')
    expect(ops.map(o => o.c.role)).toEqual(['low'])
    expect(ops.every(o => (o.c.via as { auto: string }).auto === 'd1')).toBe(true)
    ops.length = 0
    expect(await carryOut(cx, 'r', runOn(s, 'dan'), action('timeout'), 'd1')).toBe('done')
    expect(ops[0]).toMatchObject({ t: 'timeout', c: { to: 'dan', via: { auto: 'd1' } } })
    ops.length = 0
    expect(await carryOut(cx, 'r', runOn(summary(4), 'dan'), action('timeout'), 'd1')).toBe(
      'refused'
    )
    expect(ops).toEqual([])
    expect(await carryOut(cx, 'r', runOn(s, 'dan'), action('ban', { thenUnban: true }), 'd1')).toBe(
      'done'
    )
    expect(ops[0]).toMatchObject({
      t: 'ban',
      c: { to: 'dan', via: { auto: 'd1', until: 1_700_000_000_000 } },
    })
  })

  test('the effect of a kick, ban, timeout and hold is seen once it is in the room', async () => {
    await loadAutomation()
    const s = summary(5)
    const { cx } = recorder(s)
    const run = runOn(s, 'dan')
    expect(await effectOf(cx, run, 'r', action('kick'))).toBe(false)
    expect(await effectOf(cx, run, 'r', action('hold'))).toBe(false)
    const after = {
      ...s,
      members: {
        ...s.members,
        dan: { ...s.members.dan, m: 'ban', roles: [], timeoutUntil: 1_800_000_000_000 },
      },
    } as unknown as Summary
    for (const kind of ['kick', 'ban', 'hold', 'strip_roles'] as const)
      expect(await effectOf(cx, runOn(after, 'dan'), 'r', action(kind))).toBe(true)
    const left = {
      ...s,
      members: { ...s.members, dan: { ...s.members.dan, m: 'leave', roles: [] } },
    } as unknown as Summary
    const soft = action('ban', { thenUnban: true })
    expect(await effectOf(cx, run, 'r', soft)).toBe(false)
    expect(await effectOf(cx, runOn(left, 'dan'), 'r', soft)).toBe(true)
    expect(await effectOf(cx, runOn(left, 'dan'), 'r', action('ban'))).toBe(false)
  })
})

const honeypot = {
  name: 'Honeypot',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['spam'] }],
  actions: [{ aid: 'k', type: 'kick' }],
}

const watch = {
  name: 'Watch',
  trigger: { type: 'member_left' },
  actions: [{ aid: 'n', type: 'notify', text: 'Gone' }],
}

describe('runners on the net', () => {
  afterEach(() => stopAll())

  test('one of two devices kicks, the other sees it and stands down, and readers believe only a via they can check', async () => {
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
    const c = await makeMember(hub, 'Cora', clock)
    const d = await makeMember(hub, 'Dan', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c, d]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: ROLES | KICK,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const autos = p2pAutomations(a.servers, room)
    const saved = await autos.create(honeypot)
    const other = await autos.create(watch)
    if (!('ok' in saved) || !('ok' in other)) throw new Error('not saved')
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
    await pump(
      clock,
      async () =>
        sees(a, b) &&
        sees(b, a) &&
        (await b.servers.docs.roomDocs(room)).autos.length === 2 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'Alice and Bob see each other and the docs',
      1_000
    )
    await c.servers.messages.send(room, { ch: general(c, room), body: 'buy spam here' })
    const kicked = (m: Member) => m.servers.sumOf(room).members[c.node.ik]?.m !== 'join'
    await pump(clock, () => kicked(a) && kicked(b), 'Cora is kicked', 100)
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const kicks = ran.filter(r => r.ran.automation === saved.ok.id)
    expect(kicks.length).toBe(1)
    expect(kicks[0].ran.carried).toEqual([{ aid: 'k', kind: 'kick', carried: 'done' }])

    await kick(b.servers as unknown as ServerCtx, room, d.node.ik, undefined, other.ok.id)
    await pump(clock, () => a.servers.sumOf(room).members[d.node.ik]?.m !== 'join', 'Dan', 100)
    const log = await a.servers.modlog.moderationLog(room, null)
    const ofKick = (ik: string) => log?.events.find(e => e.t === 'kick' && e.c.to === ik)
    expect(ofKick(c.node.ik)?.c.via).toEqual({ auto: saved.ok.id })
    expect(ofKick(c.node.ik)?.auto).toBe('Honeypot')
    expect(ofKick(d.node.ik)?.c.via).toEqual({ auto: other.ok.id })
    expect(ofKick(d.node.ik)?.auto).toBeUndefined()
  }, 240_000)

  test('deleting a message needs the author and the runner to delete messages in its channel', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: CHANNELS | MESSAGES,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    const run = (): ModRun => ({
      s: a.servers.sumOf(room),
      now: clock.now(),
      author: b.node.ik,
      me: a.node.ik,
      event: {
        kind: 'message_sent',
        at: 1,
        channel: ch,
        member: { name: c.node.ik },
        message: 'm',
      },
      memberRole: null,
      writer: c.node.ik,
    })
    const remove = (kind: 'delete_message' | 'block'): ModAction => ({
      aid: 'x',
      kind,
      seconds: 0,
      purgeH: 0,
      thenUnban: false,
      reason: '',
    })
    expect(mayCarry(run(), remove('delete_message'))).toBe(true)
    expect(mayCarry(run(), remove('block'))).toBe(true)
    await a.servers.setOverwrite(room, ch, `r:${mods}`, 0, MESSAGES)
    expect(mayCarry(run(), remove('delete_message'))).toBe(false)
    expect(mayCarry(run(), remove('block'))).toBe(false)
  })
})
