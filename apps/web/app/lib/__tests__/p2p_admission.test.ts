import { afterEach, describe, expect, test } from 'bun:test'
import { ready } from '../automation'
import {
  p2pAutomations,
  hostedJoinSteps,
  hostedWaiting,
  p2pJoinSteps,
  p2pOnboarding,
  p2pWaiting,
  type OnboardingConfig,
} from '../automation_source'
import type { MyOnboarding, ServerOnboarding, WaitingMember } from '../api/gen'
import { admission, memberRole, missingFor, onAnswer, waits } from '../p2p/server/admission'
import type { Message } from '../p2p/frames'
import type { Session } from '../p2p/session'
import type { ServerCtx } from '../p2p/server/context'
import { ServerStorageFull } from '../p2p/server/types'
import type { Summary } from '../p2p/acl/summary'
import { runGate } from '../p2p/member_gate'
import { consent, NO_RUNS, type DeviceRuns } from '../automation_device'
import { KICK, ROLES, rulesOf } from '../p2p/acl/rules'
import { bit, toWire } from '../perms'
import { order } from '../p2p/automation_runner'
import { serverWire } from '../p2p/db'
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

const config = (role: string, lobby: string): OnboardingConfig => ({
  enabled: true,
  member_role: role,
  waiting_room: [lobby],
  pending_view: 'waiting_room',
  rules: { version: 0, intro: '', items: [{ id: 'kind', text: 'Be kind' }] },
  questions: [
    {
      id: 'why',
      title: 'Why are you here?',
      help: '',
      kind: 'single',
      required: true,
      when: 'before',
      options: [
        { id: 'art', label: 'Art', description: '', roles: [], channels: [] },
        { id: 'music', label: 'Music', description: '', roles: [], channels: [] },
      ],
    },
  ],
})

const kinds = (missing: Record<string, unknown>[] | null) => (missing ?? []).map(m => m.kind)

describe('what a P2P joiner has left to do', () => {
  test('follows the shared rules: rules, then questions, then the time in the server', async () => {
    await ready()
    const s = {
      owners: ['own'],
      roles: { mem: { pos: 1, bits: 768 } },
      members: { bob: { m: 'join', roles: [], joinTs: 1_000_000 } },
    } as unknown as Summary
    const base = config('mem', 'lobby')
    const c = {
      ...base,
      rules: { ...base.rules, version: 1 },
      requirements: { member_minutes: 10 },
    }
    expect(memberRole(c, s)).toBe('mem')
    expect(memberRole({ ...c, enabled: false }, s)).toBeNull()
    expect(memberRole({ ...c, member_role: 'gone' }, s)).toBeNull()
    expect(waits(s, 'mem', 'bob')).toBe(true)
    expect(waits(s, 'mem', 'own')).toBe(false)
    const now = 1_000_000 + 60_000
    expect(kinds(missingFor(c, s, 'bob', null, now))).toEqual(['member_time', 'rules', 'questions'])
    const agreed = { v: 1, answers: { why: ['art'] } }
    expect(kinds(missingFor(c, s, 'bob', agreed, now))).toEqual(['member_time'])
    expect(kinds(missingFor(c, s, 'bob', agreed, now + 10 * 60_000))).toEqual([])
    expect(kinds(missingFor(c, s, 'bob', { ...agreed, v: 0 }, now + 10 * 60_000))).toEqual([
      'rules',
    ])
  })
})

describe('admission in a P2P server', () => {
  afterEach(() => stopAll())

  test("the owner's device gives the Member role once a joiner has agreed and answered", async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    const lobby = general(a, room)
    const gate = await runGate(
      a.servers,
      room,
      { role: null, name: 'Member', waitingRooms: [lobby], talk: false },
      10
    )
    expect(gate.done).toBe(true)
    const saved = await p2pOnboarding(a.servers, room).save(config(gate.role, lobby))
    expect('ok' in saved).toBe(true)
    await joinWithCode(clock, a, room, b)
    const steps = p2pJoinSteps(b.servers, room)
    await pump(
      clock,
      async () => (await steps.mine()).state === 'pending',
      'Bob reads the onboarding and waits'
    )
    expect(kinds((await steps.mine()).missing)).toEqual(['rules', 'questions'])
    expect(
      await steps.answer({ why: ['art', 'music'] }).then(
        () => null,
        (e: Error) => e.message
      )
    ).toBe("Those answers don't fit this server's questions")
    const agreed = await steps.agree(1)
    expect(agreed).toMatchObject({ state: 'pending', rulesVersion: 1 })
    expect(kinds(agreed.missing)).toEqual(['questions'])
    void steps.answer({ why: ['art'] })
    await pump(
      clock,
      () => a.servers.sumOf(room).members[b.node.ik]?.roles.includes(gate.role) === true,
      'Alice gives Bob the role'
    )
    await pump(clock, async () => (await steps.mine()).state === 'in', 'Bob is in')
    expect(await steps.mine()).toMatchObject({ answers: { why: ['art'] }, rulesDue: null })
    const asked = await p2pOnboarding(a.servers, room).reprompt(false)
    expect(asked.rulesVersion).toBe(2)
    await pump(
      clock,
      async () => (await steps.mine()).rulesDue === 2,
      'Bob is asked to agree again by a banner'
    )
    expect((await steps.mine()).state).toBe('in')
    expect((await steps.agree(2)).rulesDue).toBeNull()
  }, 120_000)
})

describe('a hosted member', () => {
  test('agrees, answers and checks through the API', async () => {
    const me = (state: MyOnboarding['state'], missing: string[]): MyOnboarding => ({
      state,
      missing: missing.map(kind => ({ kind })),
      rules_version: 1,
      rules_due: null,
      welcome_seen_at: null,
      answers: {},
      application: {},
    })
    const calls: string[] = []
    const api = {
      serverOnboarding: async () => ({ me: me('pending', ['questions']) }) as ServerOnboarding,
      agreeServerRules: async (_: string, v: number) => (
        calls.push(`agree ${v}`),
        me('pending', [])
      ),
      answerServerOnboarding: async () => (calls.push('answer'), me('in', [])),
      checkServerOnboarding: async () => (calls.push('check'), me('in', [])),
    }
    const steps = hostedJoinSteps(api, 'club')
    expect(await steps.mine()).toMatchObject({ state: 'pending', missing: [{ kind: 'questions' }] })
    await steps.agree(1)
    expect((await steps.answer({ why: ['art'] })).state).toBe('in')
    await steps.check()
    expect(calls).toEqual(['agree 1', 'answer', 'check'])
    const outside = { ...api, serverOnboarding: async () => ({}) as ServerOnboarding }
    expect((await hostedJoinSteps(outside, 'club').mine()).state).toBe('in')
  })
})

describe('admission through the runners of a P2P server', () => {
  afterEach(() => stopAll())

  const assigns = async (m: Member, room: string, to: string, role: string) =>
    (
      await m.store.db.getAllFromIndex(
        'events',
        'room_type_sort',
        IDBKeyRange.bound([room, 'assign', ''], [room, 'assign', '\uffff'])
      )
    ).filter(r => {
      const c = serverWire(r).c as Record<string, unknown> | undefined
      return r.aseq !== undefined && c?.to === to && c.role === role
    })

  test('of two moderators online, only the one whose turn comes first gives the role, and a device runs only with its setting on and the author agreed to', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    let bobRuns: DeviceRuns = NO_RUNS
    const asked: string[][] = []
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock, {
      servers: {
        automations: () => bobRuns,
        askAutomations: (_room, authors) => void asked.push(authors),
      },
    })
    const cora = await makeMember(hub, 'Cora', clock)
    const dan = await makeMember(hub, 'Dan', clock)
    const room = await a.servers.create('Guild')
    const lobby = general(a, room)
    await joinWithCode(clock, a, room, b)
    const gate = await runGate(
      a.servers,
      room,
      { role: null, name: 'Member', waitingRooms: [lobby], talk: false },
      10
    )
    const give = (ROLES | toWire(bit('AssignRoles'), rulesOf(a.servers.sumOf(room).rules))) >>> 0
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: give,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    await a.servers.roles.moveRole(room, mods, a.servers.sumOf(room).roles[gate.role].pos + 10)
    expect('ok' in (await p2pOnboarding(a.servers, room).save(config(gate.role, lobby)))).toBe(true)
    const sees = (m: Member, other: Member) => m.servers.gossip.online(room).has(other.node.ik)
    await pump(
      clock,
      () =>
        sees(a, b) &&
        sees(b, a) &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'Alice and Bob see each other online, Bob gives roles',
      1_000
    )
    const runner = (m: Member, ik: string) =>
      order(`onb\n${ik}`, [a.node.ik, b.node.ik])[0] === m.node.ik

    // Bob's device has not agreed to run Alice's onboarding: it asks, and Alice's lets Cora in.
    await joinWithCode(clock, a, room, cora)
    const coraSteps = p2pJoinSteps(cora.servers, room)
    await pump(clock, async () => (await coraSteps.mine()).state === 'pending', 'Cora waits')
    await coraSteps.agree(1)
    void coraSteps.answer({ why: ['art'] })
    const isIn = (m: Member) => () =>
      a.servers.sumOf(room).members[m.node.ik]?.roles.includes(gate.role) === true
    await pump(clock, isIn(cora), 'Cora is let in', 250)
    expect(asked.some(x => x.length === 1 && x[0] === a.node.ik)).toBe(true)
    const coraAssigns = await assigns(a, room, cora.node.ik, gate.role)
    expect(coraAssigns.map(r => r.sender)).toEqual([a.node.ik])

    // Agreed: both devices run it, and only the first in the order gives Dan the role.
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    await joinWithCode(clock, a, room, dan)
    const danSteps = p2pJoinSteps(dan.servers, room)
    await pump(clock, async () => (await danSteps.mine()).state === 'pending', 'Dan waits')
    await danSteps.agree(1)
    await danSteps.answer({ why: ['music'] })
    await pump(clock, isIn(dan), 'Dan is let in', 250)
    let turns = 0
    await pump(clock, () => ++turns > 40, 'every turn passes', 500)
    const first = runner(a, dan.node.ik) ? a : b
    for (const m of [a, b])
      expect((await assigns(m, room, dan.node.ik, gate.role)).map(r => r.sender)).toEqual([
        first.node.ik,
      ])
  }, 180_000)
})

describe('the waiting list of a P2P server', () => {
  afterEach(() => stopAll())

  test('two kicks of established members quarantine the moderator and Restore returns their roles and admin appointment', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const [a, b, c, d] = await Promise.all(
      ['Alice', 'Bob', 'Cora', 'Dan'].map(name => makeMember(hub, name, clock))
    )
    const room = await a.servers.create('Guild')
    const lobby = general(a, room)
    const { role } = await runGate(
      a.servers,
      room,
      { role: null, name: 'Member', waitingRooms: [lobby], talk: false },
      10
    )
    expect('ok' in (await p2pOnboarding(a.servers, room).save(config(role, lobby)))).toBe(true)
    const list = p2pWaiting(a.servers, room)
    for (const m of [b, c, d]) {
      await joinWithCode(clock, a, room, m)
      await list.letIn(m.node.ik, false)
    }
    const target = b.node.ik
    const badge = await a.servers.roles.createRole(room, { name: 'Veteran', color: null, bits: 0 })
    await a.servers.roles.assignRole(room, target, badge)
    const admin = { bits: KICK, adm: false }
    await a.servers.roles.setAdmin(room, target, admin)
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Staff safety',
      enabled: true,
      options: { locked: true },
      trigger: { type: 'staff_action_rate', actions: ['kick'], count: 1, minutes: 2 },
      actions: [{ aid: 'a1', type: 'quarantine', reason: 'Too many kicks' }],
    })
    expect(saved).toHaveProperty('ok')
    const member = (m: Member) => m.servers.sumOf(room).members[target]
    await pump(
      clock,
      () => !!member(b)?.admin && !!b.servers.sumOf(room).members[d.node.ik],
      'Bob can kick both members'
    )
    clock.t += 86_401_000
    await b.servers.roles.kick(room, c.node.ik)
    await pump(clock, () => a.servers.sumOf(room).members[c.node.ik]?.m === 'leave', 'first kick')
    expect(member(a).admin).toEqual(admin)
    await b.servers.roles.kick(room, d.node.ik)
    await pump(clock, () => !member(a).roles.includes(role), 'Alice quarantines Bob')
    expect(member(a).roles).toEqual([])
    expect(member(a).admin).toBeUndefined()
    expect(await list.list()).toMatchObject([{ id: target, state: 'held', quarantined: true }])
    expect(
      await list.letIn(target, false).then(
        () => null,
        (e: Error) => e.message
      )
    ).toContain('Restore')
    await list.restore!(target)
    expect(await list.list()).toEqual([])
    await pump(
      clock,
      () => !!member(b).admin && member(b).roles.includes(role),
      'Bob sees his restored roles'
    )
    for (const m of [a, b]) {
      expect([...member(m).roles].sort()).toEqual([badge, role].sort())
      expect(member(m).admin).toEqual(admin)
    }
  }, 180_000)

  test('a moderator lets in a member who waits for approval, holds them, and only a Let in brings them back', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    const lobby = general(a, room)
    const gate = await runGate(
      a.servers,
      room,
      { role: null, name: 'Member', waitingRooms: [lobby], talk: false },
      10
    )
    const c = { ...config(gate.role, lobby), requirements: { approval: true } }
    expect('ok' in (await p2pOnboarding(a.servers, room).save(c))).toBe(true)
    await joinWithCode(clock, a, room, b)
    const steps = p2pJoinSteps(b.servers, room)
    const list = p2pWaiting(a.servers, room)
    await pump(clock, async () => (await steps.mine()).state === 'pending', 'Bob waits')
    await steps.agree(1)
    void steps.answer({ why: ['music'] })
    await pump(
      clock,
      async () => (await list.list()).some(w => w.answers.why?.[0] === 'music'),
      "Alice has Bob's answers"
    )
    expect(await list.list()).toMatchObject([
      { id: b.node.ik, state: 'pending', missing: ['approval'] },
    ])
    const listed = () => a.servers.views.view(room)?.members.some(m => m.ik === b.node.ik)
    expect(listed()).toBe(false)
    expect(a.servers.views.view(room)?.joined).toBe(1)
    await list.letIn(b.node.ik, false)
    const has = () => a.servers.sumOf(room).members[b.node.ik]?.roles.includes(gate.role) === true
    await pump(clock, has, 'Bob has the role')
    expect(await list.list()).toEqual([])
    expect(listed()).toBe(true)
    expect(a.servers.views.view(room)?.joined).toBe(2)

    await list.hold(b.node.ik, 'Spam')
    await pump(clock, () => !has(), 'Bob lost the role')
    expect(listed()).toBe(false)
    expect(a.servers.views.view(room)?.joined).toBe(1)
    expect(await list.list()).toMatchObject([{ id: b.node.ik, state: 'held', missing: ['held'] }])
    await pump(clock, async () => (await steps.mine()).state === 'held', 'Bob sees the hold')
    const cora = await makeMember(hub, 'Cora', clock)
    await joinWithCode(clock, a, room, cora)
    const joined = (await list.list()).find(w => w.id === cora.node.ik)?.joinedAt
    expect(typeof joined).toBe('number')
    expect(await list.letInAll(joined!)).toBe(0)
    expect(await list.letInAll(joined! + 1)).toBe(1)
    expect((await list.list()).map(w => w.state)).toEqual(['held'])
    expect(a.servers.views.view(room)?.members.some(m => m.ik === cora.node.ik)).toBe(true)
    await steps.check()
    for (let i = 0; i < 5; i++) await pump(clock, () => true, 'time passes')
    expect(has()).toBe(false)
    await list.letIn(b.node.ik, false)
    await pump(clock, has, 'a Let in brings Bob back')
    expect(listed()).toBe(true)
  }, 120_000)
})

describe('changes queued during admission', () => {
  afterEach(stopAll)

  const pending = async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Owner', clock)
    const { servers } = owner
    const reader = await makeMember(hub, 'Reader', clock)
    const room = await servers.create('Guild')
    const lobby = general(owner, room)
    const { role } = await runGate(
      servers,
      room,
      {
        role: null,
        name: 'Member',
        waitingRooms: [lobby],
        talk: false,
      },
      10
    )
    const settings = p2pOnboarding(servers, room)
    expect('ok' in (await settings.save(config(role, lobby)))).toBe(true)
    await joinWithCode(clock, owner, room, reader)
    const ik = reader.node.ik
    const cx = servers as unknown as ServerCtx
    return { servers, cx, role, room, ik, settings, reader, clock, hub, owner }
  }

  const applicationRoom = async () => {
    const setup = await pending()
    const { settings, reader, room, clock } = setup
    const saved = await settings.save({
      ...(await settings.load()).config,
      requirements: { approval: true },
      application: [
        { id: 'intro', text: 'Introduce yourself', required: true, max: 5 },
        { id: 'more', text: 'Anything else?', required: false, max: 1000 },
      ],
    })
    expect(saved).toHaveProperty('ok')
    const steps = p2pJoinSteps(reader.servers, room)
    await pump(
      clock,
      async () => kinds((await steps.mine()).missing).includes('application'),
      'the joiner receives the application'
    )
    return { ...setup, steps }
  }

  test('private applications survive unrelated edits, can be cleared and wait for approval', async () => {
    const { steps, servers, room, ik, role } = await applicationRoom()
    const list = p2pWaiting(servers, room)
    const picks = { why: ['art'] }
    const invalid: Record<string, string>[] = [{ intro: 'abcdef' }, { gone: 'abc' }]
    for (const bad of invalid)
      await expect(steps.answer(picks, bad)).rejects.toThrow("don't fit this server's application")
    const submitted = await steps.answer(picks, { intro: '  hi 🐱!  ', more: '  ' })
    const application = { intro: 'hi 🐱!' }
    expect(submitted.application).toEqual(application)
    expect(kinds(submitted.missing)).toEqual(['rules', 'approval'])
    expect((await steps.agree(1)).application).toEqual(application)
    expect((await steps.answer({ why: ['music'] })).application).toEqual(application)
    expect(await list.list()).toMatchObject([
      { id: ik, application, answers: { why: ['music'] }, missing: ['approval'] },
    ])
    expect(kinds((await steps.answer(picks, {})).missing)).toEqual(['application', 'approval'])
    expect(await list.list()).toMatchObject([
      { application: {}, missing: ['application', 'approval'] },
    ])
    await steps.answer(picks, application)
    expect(servers.sumOf(room).members[ik].roles).not.toContain(role)
    await list.letIn(ik, false)
    expect(servers.sumOf(room).members[ik].roles).toContain(role)
  }, 120_000)

  test('older answer frames preserve the form and invalid replacements never reach the list', async () => {
    const { cx, room, ik, servers } = await applicationRoom()
    const replies: Message[] = []
    const strikes: string[] = []
    const session = {
      remote: { ik },
      send: async (m: Message) => replies.push(m),
      strike: ({ what }: { what: string }) => strikes.push(what),
    } as unknown as Session
    const frame = { t: 'onb_answer', room, v: 1, answers: { why: ['art'] } }
    await onAnswer(cx, { ...frame, application: { intro: ' hi ' } }, session)
    expect(replies.at(-1)).toMatchObject({ ok: false, left: ['approval'] })
    await onAnswer(cx, { ...frame, answers: { why: ['music'] } }, session)
    expect(replies.at(-1)).toMatchObject({ ok: false, left: ['approval'] })
    await onAnswer(cx, { ...frame, application: { intro: 'six!!!' } }, session)
    expect(replies.at(-1)?.ok).toBe(false)
    await onAnswer(cx, { ...frame, application: { intro: ['wrong type'] } }, session)
    expect(strikes).toEqual(['application'])
    expect(await servers.admission.waitingList(room)).toMatchObject([
      { application: { intro: 'hi' }, answers: { why: ['music'] }, missing: ['approval'] },
    ])
  }, 120_000)

  test('only current moderators receive or read a private application', async () => {
    const { servers, room, steps, ik, reader, clock, owner, hub } = await applicationRoom()
    const other = await makeMember(hub, 'Moderator', clock)
    await joinWithCode(clock, owner, room, other)
    const who = other.node.ik
    await servers.admission.letIn(room, who)
    const mod = await servers.roles.createRole(room, { name: 'Mods', color: null, bits: ROLES })
    const seesRole = (m: Member) => m.servers.sumOf(room).members[who]?.roles.includes(mod)
    await pump(clock, () => seesRole(reader) === false, 'the joiner sees an ordinary member')
    const application = { intro: 'hello' }
    await steps.answer({ why: ['art'] }, application)
    expect(await other.store.meta('onb_waiting')).toBeUndefined()
    await servers.roles.assignRole(room, who, mod)
    await pump(clock, () => !!seesRole(reader) && !!seesRole(other), 'a moderator is appointed')
    await steps.check()
    expect(await other.servers.admission.waitingList(room)).toMatchObject([{ ik, application }])
    await servers.roles.revokeRole(room, who, mod)
    await pump(clock, () => seesRole(other) === false, 'the moderator loses authority')
    expect(await other.servers.admission.waitingList(room)).toEqual([])
  }, 120_000)

  for (const path of ['moderator', 'setup', 'automatic']) {
    test(`a bridge published ahead of a queued ${path} grant never gets Member`, async () => {
      const { servers, cx, role, room, ik } = await pending()
      const turn = admission(cx, room, ik, role, cx.me, { v: 1, answers: { why: ['art'] } })
      expect(turn.allowed(servers.sumOf(room))).toBe(true)
      const publish = servers.emitter.setVisitors(room, { publish: ik })
      const grant =
        path === 'moderator'
          ? servers.admission.letIn(room, ik)
          : path === 'setup'
            ? servers.roles.grandfatherRole(room, ik, role)
            : turn.act()
      await Promise.all([publish, grant])
      expect(servers.sumOf(room).members[ik].roles).not.toContain(role)
      expect(await servers.admission.waitingList(room)).toEqual([])
    }, 120_000)
  }

  test('a runner checks the current rules again at its turn', async () => {
    const { servers, cx, role, room, ik, settings } = await pending()
    const turn = (v: number) =>
      admission(cx, room, ik, role, cx.me, { v, answers: { why: ['art'] } })
    const earlier = turn(1)
    expect((await settings.reprompt(false)).rulesVersion).toBe(2)
    await earlier.act()
    expect(servers.sumOf(room).members[ik].roles).not.toContain(role)
    await turn(2).act()
    expect(servers.sumOf(room).members[ik].roles).toContain(role)
  }, 120_000)

  test('a batch skips a role that this device lacks permission to grant', async () => {
    const { reader, clock, role, room, ik } = await pending()
    await pump(
      clock,
      async () => (await reader.servers.admission.myAdmission(room)).state === 'pending',
      'the reader waits'
    )
    expect((await reader.servers.admission.waitingList(room)).map(x => x.ik)).toEqual([ik])
    expect(await reader.servers.admission.letInAll(room, Infinity)).toBe(0)
    expect(reader.servers.sumOf(room).members[ik].roles).not.toContain(role)
  }, 120_000)

  test('a batch reports storage failures to the moderator', async () => {
    const { servers, cx, room } = await pending()
    const emit = cx.emitNow
    try {
      cx.emitNow = async () => {
        throw new ServerStorageFull('No space')
      }
      await expect(servers.admission.letInAll(room, Infinity)).rejects.toThrow('No space')
    } finally {
      cx.emitNow = emit
    }
  }, 120_000)

  test('simultaneous answers in different rooms survive together', async () => {
    const { servers } = await makeMember(new Hub(), 'Owner', new ManualClock())
    const first = await servers.create('First')
    const second = await servers.create('Second')
    await Promise.all([
      servers.admission.answer(first, 2, {}),
      servers.admission.answer(second, 3, {}),
    ])
    expect((await servers.admission.myAdmission(first)).rulesVersion).toBe(2)
    expect((await servers.admission.myAdmission(second)).rulesVersion).toBe(3)
  }, 120_000)
})

describe('the waiting list of a hosted server', () => {
  test('pages through the API and lets in and holds by username', async () => {
    const row = (username: string, state: string): WaitingMember =>
      ({
        user: { username, display_name: username },
        state,
        joined_at: 5,
        account_created_at: 1,
        has_phrase: false,
        has_sso: false,
        missing: [{ kind: state === 'held' ? 'held' : 'approval' }],
        answers: {},
        application: {},
        hold_reason: null,
        quarantined: username === 'gail',
      }) as unknown as WaitingMember
    const calls: string[] = []
    const api = {
      waitingMembers: async (_: string, cursor?: string) =>
        cursor
          ? { items: [row('gail', 'held')], next: null }
          : { items: [row('frank', 'pending')], next: 'c1' },
      letIn: async (_: string, who: string, anyway: boolean) => calls.push(`in ${who} ${anyway}`),
      letInAll: async (_: string, before: number) => {
        calls.push(`all ${before}`)
        return { count: 1 }
      },
      restore: async (_: string, who: string) => calls.push(`restore ${who}`),
      sendToWaitingRoom: async (_: string, who: string, why?: string) =>
        calls.push(`hold ${who} ${why}`),
    }
    const list = hostedWaiting(api, 'club')
    expect(await list.list()).toEqual([
      {
        id: 'frank',
        name: 'frank',
        quarantined: false,
        state: 'pending',
        joinedAt: 5000,
        missing: ['approval'],
        answers: {},
      },
      {
        id: 'gail',
        name: 'gail',
        state: 'held',
        quarantined: true,
        joinedAt: 5000,
        missing: ['held'],
        answers: {},
      },
    ])
    await list.letIn('frank', true)
    await list.hold('gail', 'Spam')
    await list.restore?.('gail')
    expect(await list.letInAll(6000)).toBe(1)
    expect(calls).toEqual(['in frank true', 'hold gail Spam', 'restore gail', 'all 6'])
  })
})
