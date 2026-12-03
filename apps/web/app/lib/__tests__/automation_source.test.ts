import { describe, expect, test } from 'bun:test'
import { ApiError } from '../api'
import type { OnboardingConfig, ServerOnboarding } from '../api/gen'
import {
  hostedOnboarding,
  NOT_MANAGER,
  p2pOnboarding,
  type OnboardingState,
  type Saved,
} from '../automation_source'
import type { EventRecord } from '../p2p/db'
import { loadAutomation } from './helpers/automation'
import { general, Hub, joinWithCode, makeMember, ManualClock, pump } from './p2p_server_net'

await loadAutomation()

const stored = (o: Partial<ServerOnboarding> = {}): ServerOnboarding => ({
  enabled: true,
  version: 4,
  rules_version: 2,
  config: { enabled: true, rules: { version: 2, intro: '', items: [] } },
  owner: 'alice',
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
    await a.servers.setHistory(room, 'joined')
    const source = p2pOnboarding(a.servers, room)
    ok(await source.save({ enabled: true, rules: rules('Be kind'), welcome: { message: 'Hi' } }))
    const superseded = (await docs(a.store.db)).find(e => partOf(e) === 'rules')!.id
    ok(await source.save({ enabled: true, rules: rules('Be kinder'), welcome: { message: 'Hi' } }))
    const live = (await a.servers.docsOf(room)).onboarding
    const liveIds = Object.values(live).map(h => h.event)
    expect(liveIds).not.toContain(superseded)
    expect(liveIds.length).toBe(3)
    const staff = await a.servers.addChannel(room, 'staff', { restrictView: true })
    const hidden = await a.servers.postDoc(room, 'onb', staff, {
      part: 'questions',
      v: 1,
      body: { items: [{ id: 'q', title: 'Why?', options: [{ id: 'a', label: 'Art' }] }] },
    })
    expect((await a.servers.docsOf(room)).onboarding.questions?.event).toBe(hidden)
    await a.servers.send(room, { ch, body: 'old secret' })
    await joinWithCode(clock, a, room, b)
    await a.servers.send(room, { ch, body: 'welcome' })
    const held = async () => new Set((await b.store.db.getAll('events')).map(e => e.id))
    const holdsLive = async () => {
      const h = await held()
      return liveIds.every(id => h.has(id))
    }
    await pump(clock, holdsLive, 'Bob holds every live doc')
    b.servers.loadOlder(room)
    await pump(clock, () => !b.servers.pulling(room), 'Bob asked for older')
    const link = a.servers.sync.linksOf(room).find(l => l.ik === b.node.ik)!
    const getFor = (
      a.servers as unknown as { getFor: (l: unknown, ids: string[]) => Promise<EventRecord[]> }
    ).getFor.bind(a.servers)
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
