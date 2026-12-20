import { describe, expect, test } from 'bun:test'
import { ApiError } from '../api'
import type { OnboardingConfig, ServerAutomation, ServerOnboarding } from '../api/gen'
import {
  type AutomationRow,
  type AutomationSaved,
  hostedAutomations,
  hostedOnboarding,
  LOCKED,
  NEEDS_TEXT,
  NOT_MANAGER,
  p2pAutomations,
  p2pOnboarding,
  type OnboardingState,
  type Saved,
} from '../automation_source'
import { automationManagerBits, RULES_VERSION } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import type { EventRecord } from '../p2p/db'
import type { ServerCtx } from '../p2p/server/context'
import { getFor as serveGetFor } from '../p2p/server/serve'
import { managesAutomationsIn } from '../p2p/state'
import { loadAutomation } from './helpers/automation'
import { general, Hub, joinWithCode, makeMember, ManualClock, pump } from './p2p_server_net'

await loadAutomation()

const stored = (o: Partial<ServerOnboarding> = {}): ServerOnboarding => ({
  enabled: true,
  version: 4,
  rules_version: 2,
  config: { enabled: true, rules: { version: 2, intro: '', items: [] } },
  owner: 'alice',
  proof: null,
  status: 'ok',
  status_detail: null,
  ...o,
})

const refused = (problems: { path: string; reason: string }[]) =>
  new ApiError('Fix the problems in the onboarding', 400, {
    error: 'Fix the problems in the onboarding',
    reason: { kind: 'invalid', field: 'config', problems },
  })

const failure = (p: Promise<unknown>) =>
  p.then(
    () => 'ok',
    (e: Error) => e.message
  )

const ok = (saved: Saved): OnboardingState => {
  if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
  return saved.ok
}

describe('a hosted server', () => {
  test('reads and saves through the API, and a refusal with problems comes back as them', async () => {
    const calls: unknown[] = []
    let answer: ServerOnboarding | ApiError = stored({ version: 5 })
    const source = hostedOnboarding(
      {
        serverOnboarding: async name => {
          calls.push(['get', name])
          return stored({ owner: null, status: null })
        },
        saveServerOnboarding: async (name, config) => {
          calls.push(['put', name, config])
          if (answer instanceof ApiError) throw answer
          return answer
        },
        askToAgreeAgain: async (name, hold) => {
          calls.push(['ask', name, hold])
          return stored({ rules_version: 3 })
        },
      },
      'club'
    )
    expect(await source.load()).toEqual({
      enabled: true,
      version: 4,
      rulesVersion: 2,
      config: { enabled: true, rules: { version: 2, intro: '', items: [] } },
      savedBy: [],
    })
    const config: OnboardingConfig = { enabled: true }
    expect(ok(await source.save(config))).toMatchObject({ version: 5, savedBy: ['alice'] })
    answer = refused([{ path: 'questions.0.title', reason: 'too_short' }])
    expect(await source.save(config)).toEqual({
      problems: [{ path: 'questions.0.title', reason: 'too_short' }],
    })
    answer = new ApiError('Missing permission', 403, {
      error: 'Missing permission',
      reason: { kind: 'perm', control: 'ManageChannels' },
    })
    expect(await failure(source.save(config))).toBe('Missing permission')
    expect((await source.reprompt(true)).rulesVersion).toBe(3)
    expect(calls).toEqual([
      ['get', 'club'],
      ['put', 'club', config],
      ['put', 'club', config],
      ['put', 'club', config],
      ['ask', 'club', true],
    ])
  })
})

const docs = async (db: { getAll(store: 'events'): Promise<EventRecord[]> }, type = 'onb') =>
  (await db.getAll('events')).filter(e => e.type === type)

const partOf = (e: EventRecord) => (e.wire.c as { part?: string } | null)?.part

const rules = (text: string) => ({ intro: 'Read these', items: [{ id: 'kind', text }] })

describe('a P2P server', () => {
  test('saves each changed part as a signed doc and reads them back as one config', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    const source = p2pOnboarding(a.servers, room)
    expect(await source.load()).toMatchObject({
      enabled: false,
      version: null,
      rulesVersion: 0,
      savedBy: [],
    })
    const config: OnboardingConfig = {
      enabled: true,
      rules: rules('Be kind'),
      welcome: { message: 'Welcome' },
      default_channels: [general(a, room)],
    }
    const first = ok(await source.save(config))
    expect(first).toMatchObject({ enabled: true, rulesVersion: 1, savedBy: [a.node.ik] })
    expect(first.config.welcome?.message).toBe('Welcome')
    expect(first.config.default_channels).toEqual([general(a, room)])
    expect((await docs(a.store.db)).map(partOf).sort()).toEqual([
      'requirements',
      'rules',
      'welcome',
    ])
    expect((await docs(a.store.db)).every(e => e.chan === general(a, room))).toBe(true)
    ok(await source.save(config))
    expect((await docs(a.store.db)).length).toBe(3)
    const intro = ok(await source.save({ ...config, rules: { ...rules('Be kind'), intro: 'New' } }))
    expect(intro.rulesVersion).toBe(1)
    const reworded = ok(await source.save({ ...config, rules: rules('Be kinder') }))
    expect(reworded.rulesVersion).toBe(2)
    expect((await docs(a.store.db)).map(partOf).sort()).toEqual([
      'requirements',
      'rules',
      'rules',
      'rules',
      'welcome',
    ])
    expect(
      await source.save({
        ...config,
        requirements: { sso: true },
        default_channels: ['nowhere'],
      })
    ).toEqual({
      problems: [
        { path: 'requirements.sso', reason: 'not_allowed' },
        { path: 'default_channels.0', reason: 'unknown_channel' },
      ],
    })
    expect((await docs(a.store.db)).length).toBe(5)
    await joinWithCode(clock, a, room, b)
    const theirs = p2pOnboarding(b.servers, room)
    await pump(
      clock,
      async () => (await theirs.load()).rulesVersion === 2,
      'Bob reads the onboarding'
    )
    expect((await theirs.load()).config.welcome?.message).toBe('Welcome')
    expect(await failure(theirs.save(config))).toBe(NOT_MANAGER)
  }, 90_000)
})

describe('serving docs under history `joined`', () => {
  test('a joiner gets the docs that apply, never a superseded one, an old message or a channel they cannot view', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Fresh starts')
    const ch = general(a, room)
    await a.servers.emitter.setHistory(room, 'joined')
    const source = p2pOnboarding(a.servers, room)
    ok(await source.save({ enabled: true, rules: rules('Be kind'), welcome: { message: 'Hi' } }))
    const superseded = (await docs(a.store.db)).find(e => partOf(e) === 'rules')!.id
    ok(await source.save({ enabled: true, rules: rules('Be kinder'), welcome: { message: 'Hi' } }))
    const live = (await a.servers.docs.roomDocs(room)).onboarding
    const liveIds = Object.values(live).map(h => h.event)
    expect(liveIds).not.toContain(superseded)
    expect(liveIds.length).toBe(3)
    const staff = await a.servers.addChannel(room, 'staff', { restrictView: true })
    const hidden = await a.servers.postDoc(room, 'onb', staff, {
      part: 'questions',
      v: 1,
      body: { items: [{ id: 'q', title: 'Why?', options: [{ id: 'a', label: 'Art' }] }] },
    })
    expect((await a.servers.docs.roomDocs(room)).onboarding.questions?.event).toBe(hidden)
    await a.servers.messages.send(room, { ch, body: 'old secret' })
    await joinWithCode(clock, a, room, b)
    await a.servers.messages.send(room, { ch, body: 'welcome' })
    const held = async () => new Set((await b.store.db.getAll('events')).map(e => e.id))
    const holdsLive = async () => {
      const h = await held()
      return liveIds.every(id => h.has(id))
    }
    await pump(clock, holdsLive, 'Bob holds every live doc')
    b.servers.messages.loadOlder(room)
    await pump(clock, () => !b.servers.views.pulling(room), 'Bob asked for older')
    const link = a.servers.sync.linksOf(room).find(l => l.ik === b.node.ik)!
    const getFor = (l: typeof link, ids: string[]) =>
      serveGetFor(a.servers as unknown as ServerCtx, l, ids)
    const old = (await a.store.db.getAll('events')).find(
      e => e.type === 'msg' && (e.wire.c as { body?: string }).body === 'old secret'
    )!.id
    expect(
      (await getFor(link, [...liveIds, superseded, hidden, old])).map(r => r.id).sort()
    ).toEqual([...liveIds].sort())
    const mine = await held()
    for (const id of liveIds) expect(mine.has(id)).toBe(true)
    for (const id of [superseded, hidden, old]) expect(mine.has(id)).toBe(false)
  }, 90_000)
})

const row = (o: Partial<ServerAutomation> = {}): ServerAutomation => ({
  id: 7,
  name: 'Welcome',
  enabled: true,
  kit: null,
  body: { name: 'Welcome', trigger: { type: 'member_admitted' }, actions: [] },
  status: 'ok',
  status_detail: null,
  owner: 'alice',
  runs: 3,
  last_run_at: 9,
  created_by: 'alice',
  created_at: 1,
  updated_by: 'alice',
  updated_at: 2,
  ...o,
})

const saved = (s: AutomationSaved): AutomationRow => {
  if (!('ok' in s)) throw new Error(JSON.stringify(s.problems))
  return s.ok
}

describe('automations on a hosted server', () => {
  test('every call goes through the API and a refusal with problems comes back as them', async () => {
    const calls: unknown[] = []
    let answer: ServerAutomation | ApiError = row()
    const answered = async () => {
      if (answer instanceof ApiError) throw answer
      return answer
    }
    const source = hostedAutomations(
      {
        automations: async name => {
          calls.push(['list', name])
          return {
            automations: [row({ body: { options: { locked: true } } })],
            paused: true,
            version: 4,
            role_memory: 'alice',
          }
        },
        createAutomation: async (name, body) => {
          calls.push(['create', name, body])
          return answered()
        },
        updateAutomation: async (name, id, change) => {
          calls.push(['update', name, id, change])
          return answered()
        },
        deleteAutomation: async (name, id) => {
          calls.push(['delete', name, id])
          return { ok: true }
        },
        takeOverAutomation: async (name, id) => {
          calls.push(['takeover', name, id])
          return answered()
        },
        pauseAutomations: async (name, paused) => {
          calls.push(['pause', name, paused])
          return {}
        },
        automationRuns: async (name, id) => {
          calls.push(['runs', name, id])
          return {
            next: null,
            runs: [
              {
                id: 5,
                at: 40,
                outcome: 'ok',
                detail: { done: ['a1'], skipped: [{ aid: 'a2', why: 'lacking', target: 'bob' }] },
              },
              { id: 4, at: 30, outcome: 'paused', detail: { paused: 'owner_left', extra: 1 } },
              { id: 3, at: 20, outcome: 'skipped', detail: { done: 'not a list' } },
            ],
          }
        },
        setRoleMemory: async (name, on) => {
          calls.push(['memory', name, on])
          return {}
        },
        postRolePanel: async (name, id) => {
          calls.push(['panel', name, id])
          return {}
        },
        tryAutomation: async (name, body, event) => {
          calls.push(['try', name, body, event])
          if (answer instanceof ApiError) throw answer
          return {
            fires: true,
            trigger: true,
            conditions: [{ type: 'is_staff', met: 'no' }],
            actions: [{ aid: 'a1', type: 'kick', after: 0, lacking: ['Kick'] }],
          }
        },
      },
      'club'
    )
    const listed = await source.list()
    expect(listed).toMatchObject({ paused: true, version: 4, roleMemory: 'alice' })
    expect(listed.automations[0]).toMatchObject({
      id: '7',
      owner: 'alice',
      runs: 3,
      lastRunAt: 9,
      locked: true,
      statusDetail: null,
    })
    const body = { name: 'Welcome' }
    expect(saved(await source.create(body))).toMatchObject({ id: '7', locked: false })
    answer = new ApiError('Fix the problems in the automation', 400, {
      error: 'Fix the problems in the automation',
      reason: {
        kind: 'invalid',
        field: 'body',
        problems: [{ path: 'actions.0', reason: 'missing_permission' }],
      },
    })
    expect(await source.update('7', body)).toEqual({
      problems: [{ path: 'actions.0', reason: 'missing_permission' }],
    })
    answer = new ApiError(LOCKED, 403, {
      error: LOCKED,
      reason: { kind: 'perm', control: 'creator' },
    })
    expect(await failure(source.setEnabled('7', false))).toBe(LOCKED)
    answer = row({ owner: 'bob' })
    expect(saved(await source.takeover('7')).owner).toBe('bob')
    await source.remove('7')
    await source.setPaused(false)
    expect(await source.paused()).toBe(true)
    await source.setRoleMemory(false)
    expect(await source.runs('7')).toEqual([
      {
        id: '5',
        at: 40_000,
        outcome: 'ok',
        done: ['a1'],
        skipped: [{ aid: 'a2', why: 'lacking' }],
        why: null,
      },
      { id: '4', at: 30_000, outcome: 'paused', done: [], skipped: [], why: 'owner_left' },
      { id: '3', at: 20_000, outcome: 'skipped', done: [], skipped: [], why: null },
    ])
    const event = { kind: 'message_sent', at: 1, channel: '3' }
    expect(await source.tryIt(body, event)).toEqual({
      ok: {
        fires: true,
        trigger: true,
        conditions: [{ type: 'is_staff', met: 'no' }],
        actions: [{ aid: 'a1', type: 'kick', after: 0, lacking: ['Kick'] }],
      },
    })
    answer = new ApiError('Fix the problems in the automation', 400, {
      error: 'Fix the problems in the automation',
      reason: { kind: 'invalid', field: 'body', problems: [{ path: 'name', reason: 'empty' }] },
    })
    expect(await source.tryIt(body, event)).toEqual({
      problems: [{ path: 'name', reason: 'empty' }],
    })
    expect(calls).toEqual([
      ['list', 'club'],
      ['create', 'club', body],
      ['update', 'club', 7, { body }],
      ['update', 'club', 7, { enabled: false }],
      ['takeover', 'club', 7],
      ['delete', 'club', 7],
      ['pause', 'club', false],
      ['list', 'club'],
      ['memory', 'club', false],
      ['runs', 'club', 7],
      ['try', 'club', body, { kind: 'message_sent', at: 1, channel: '3' }],
      ['try', 'club', body, { kind: 'message_sent', at: 1, channel: '3' }],
    ])
  })
})

const sumOf = (s: { sumOf(room: string): Summary }, room: string) => s.sumOf(room)

describe('automations on a P2P server', () => {
  test('signed docs save, list, change, turn off, hand over, remove and pause them', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    const ch = general(a, room)
    const mine = p2pAutomations(a.servers, room)
    expect(await mine.list()).toEqual({
      paused: false,
      version: null,
      automations: [],
      roleMemory: null,
    })
    const greet = {
      name: 'Greeter',
      trigger: { type: 'member_admitted' },
      actions: [{ aid: 'a', type: 'send_message', channel: { channel: ch }, text: 'Hi' }],
    }
    const made = saved(await mine.create(greet))
    expect(made).toMatchObject({
      name: 'Greeter',
      enabled: true,
      owner: a.node.ik,
      locked: false,
      status: 'ok',
      runs: null,
    })
    expect(/^[A-Za-z0-9_-]{16}$/.test(made.id)).toBe(true)
    expect((await docs(a.store.db, 'auto')).map(e => e.chan)).toEqual([ch])
    expect(
      await mine.create({
        ...greet,
        actions: [{ aid: 'a', type: 'send_message', channel: { channel: 'nope' }, text: 'Hi' }],
      })
    ).toEqual({ problems: [{ path: 'actions.0.channel', reason: 'unknown_channel' }] })
    const admitted = { kind: 'member_admitted', at: 100, member: { name: a.node.ik } }
    expect(
      await mine.tryIt(
        {
          ...greet,
          actions: [{ aid: 'a', type: 'counter_add', name: 'xp', amount: { fixed: 1 } }],
        },
        admitted
      )
    ).toMatchObject({ ok: { fires: true, actions: [{ aid: 'a', type: 'counter_add' }] } })
    expect(await mine.tryIt(greet, admitted)).toEqual({
      ok: {
        fires: true,
        trigger: true,
        conditions: [],
        actions: [{ aid: 'a', type: 'send_message', after: 0, lacking: [] }],
      },
    })
    expect(await mine.tryIt(greet, { kind: 'member_left', at: 100 })).toMatchObject({
      ok: { fires: false, trigger: false, actions: [] },
    })
    expect(await mine.tryIt({ ...greet, name: '' }, admitted)).toEqual({
      problems: [{ path: 'name', reason: 'too_short' }],
    })
    expect(await mine.runs(made.id)).toEqual([])
    expect(saved(await mine.update(made.id, { ...greet, name: 'Hello' })).name).toBe('Hello')
    expect(saved(await mine.setEnabled(made.id, false)).enabled).toBe(false)
    expect((await mine.list()).automations.map(x => [x.id, x.name, x.enabled])).toEqual([
      [made.id, 'Hello', false],
    ])

    await joinWithCode(clock, a, room, b)
    const theirs = p2pAutomations(b.servers, room)
    await pump(
      clock,
      async () => (await theirs.list()).automations.length === 1,
      'Bob reads the automation'
    )
    expect(await failure(theirs.create(greet))).toBe(NOT_MANAGER)
    const managers = await a.servers.roles.createRole(room, {
      name: 'Managers',
      color: null,
      bits: automationManagerBits(RULES_VERSION),
    })
    await a.servers.roles.assignRole(room, b.node.ik, managers)
    await pump(
      clock,
      () => managesAutomationsIn(sumOf(b.servers, room), b.node.ik),
      'Bob manages automations'
    )
    expect(saved(await theirs.takeover(made.id)).owner).toBe(b.node.ik)
    await pump(
      clock,
      async () => (await mine.list()).automations[0]?.owner === b.node.ik,
      'Alice sees Bob own it'
    )

    expect(await failure(theirs.create({ ...greet, options: { locked: true } }))).toBe(LOCKED)
    await b.servers.postDoc(room, 'auto', ch, {
      id: 'forged',
      v: 1,
      body: { ...greet, options: { locked: true } },
    })
    expect((await theirs.list()).automations.map(x => x.id)).toEqual([made.id])
    expect(saved(await mine.update(made.id, { ...greet, options: { locked: true } })).locked).toBe(
      true
    )
    await pump(
      clock,
      async () => (await theirs.list()).automations[0]?.locked === true,
      'Bob sees it locked'
    )
    expect(await failure(theirs.setEnabled(made.id, false))).toBe(LOCKED)
    expect(await failure(theirs.remove(made.id))).toBe(LOCKED)
    await b.servers.postDoc(room, 'auto', ch, { id: made.id, v: 1, gone: true })
    expect((await theirs.list()).automations.map(x => [x.id, x.owner])).toEqual([
      [made.id, a.node.ik],
    ])

    const kicker = saved(
      await mine.create({
        name: 'Bouncer',
        trigger: { type: 'message_sent' },
        conditions: [{ type: 'keywords', list: ['spam'] }],
        actions: [{ aid: 'k', type: 'kick' }],
      })
    )
    await pump(
      clock,
      async () => (await theirs.list()).automations.some(x => x.id === kicker.id),
      'Bob reads the bouncer'
    )
    expect(await failure(theirs.remove(kicker.id))).toBe(NEEDS_TEXT)
    await mine.remove(kicker.id)
    expect((await mine.list()).automations.map(x => x.id)).toEqual([made.id])

    expect(await mine.paused()).toBe(false)
    await theirs.setPaused(true)
    expect(await theirs.paused()).toBe(true)
    await pump(clock, () => mine.paused(), 'Alice sees every automation paused')
    expect((await mine.list()).paused).toBe(true)
    await mine.setPaused(false)
    expect(await mine.paused()).toBe(false)
  }, 120_000)
})
