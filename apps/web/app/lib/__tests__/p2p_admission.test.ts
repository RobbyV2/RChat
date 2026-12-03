import { afterEach, describe, expect, test } from 'bun:test'
import { ready } from '../automation'
import {
  hostedJoinSteps,
  hostedWaiting,
  p2pJoinSteps,
  p2pOnboarding,
  p2pWaiting,
  type OnboardingConfig,
} from '../automation_source'
import type { MyOnboarding, ServerOnboarding, WaitingMember } from '../api/gen'
import { memberRole, missingFor, waits } from '../p2p/server/admission'
import type { Summary } from '../p2p/acl/summary'
import { runGate } from '../p2p/member_gate'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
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

describe('the waiting list of a P2P server', () => {
  afterEach(() => stopAll())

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
    await list.letIn(b.node.ik, false)
    const has = () => a.servers.sumOf(room).members[b.node.ik]?.roles.includes(gate.role) === true
    await pump(clock, has, 'Bob has the role')
    expect(await list.list()).toEqual([])

    await list.hold(b.node.ik, 'Spam')
    await pump(clock, () => !has(), 'Bob lost the role')
    expect(await list.list()).toMatchObject([{ id: b.node.ik, state: 'held', missing: ['held'] }])
    await pump(clock, async () => (await steps.mine()).state === 'held', 'Bob sees the hold')
    await steps.check()
    for (let i = 0; i < 5; i++) await pump(clock, () => true, 'time passes')
    expect(has()).toBe(false)
    await list.letIn(b.node.ik, false)
    await pump(clock, has, 'a Let in brings Bob back')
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
      }) as unknown as WaitingMember
    const calls: string[] = []
    const api = {
      waitingMembers: async (_: string, cursor?: string) =>
        cursor
          ? { items: [row('gail', 'held')], next: null }
          : { items: [row('frank', 'pending')], next: 'c1' },
      letIn: async (_: string, who: string, anyway: boolean) => calls.push(`in ${who} ${anyway}`),
      sendToWaitingRoom: async (_: string, who: string, why?: string) =>
        calls.push(`hold ${who} ${why}`),
    }
    const list = hostedWaiting(api, 'club')
    expect(await list.list()).toEqual([
      {
        id: 'frank',
        name: 'frank',
        state: 'pending',
        joinedAt: 5000,
        missing: ['approval'],
        answers: {},
      },
      { id: 'gail', name: 'gail', state: 'held', joinedAt: 5000, missing: ['held'], answers: {} },
    ])
    await list.letIn('frank', true)
    await list.hold('gail', 'Spam')
    expect(calls).toEqual(['in frank true', 'hold gail Spam'])
  })
})
