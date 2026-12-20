import { describe, expect, test } from 'bun:test'
import { readFileSync, statSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  AUTOMATION_MODULE,
  type AutomationModule,
  applyWant,
  automationChannelRefs,
  type AutoEvent,
  checkSave,
  collapseSlots,
  detectors,
  dryRun,
  gatherCard,
  keywordHit,
  loaded,
  localTime,
  mapAutomationRoles,
  mayRun,
  moderationComponents,
  needsProblems,
  missing,
  NO_AUTOMATIONS,
  p2pLimits,
  type PanelMode,
  pressChange,
  ready,
  renderTemplate,
  scheduleNext,
  scheduleOwed,
  selfService,
  topoOrder,
  undoOwners,
  unload,
  validateP2p,
  type Want,
  zoneOffsets,
} from '../automation'
import { KICK, P } from '../p2p/acl/rules'
import { LOCAL } from '../p2p/limits'
import { Perm } from '../perm_bits'
import { bit, type Rank, toWire } from '../perms'
import { automationJs, automationWasm, loadAutomation } from './helpers/automation'
import { built, wasmBuild } from './helpers/perms'

const file = (name: string) =>
  JSON.parse(
    readFileSync(
      fileURLToPath(
        new URL(`../../../../../crates/automation/vectors/${name}.json`, import.meta.url)
      ),
      'utf8'
    )
  ) as { cases: Record<string, unknown>[]; p2p?: unknown }

const text = (ids: unknown) => (ids as number[]).map(String)

const builds: [string, () => Promise<AutomationModule>][] = [
  ['WebAssembly', automationWasm],
  ['JavaScript', automationJs],
]

describe('the automation rules are their own module', () => {
  test('the module the app starts with carries none of them', async () => {
    const shared = await wasmBuild()
    expect(Object.keys(shared).filter(name => name.startsWith('automation'))).toEqual([])
    expect(statSync(built(`${AUTOMATION_MODULE}_bg.wasm`)).size).toBeGreaterThan(0)
  })

  test('a device that cannot load them says so, and a later load is tried again', async () => {
    unload()
    expect(loaded()).toBe(false)
    expect(() => topoOrder([])).toThrow(NO_AUTOMATIONS)
    const failed = await ready(() => Promise.reject(new Error('offline'))).then(
      () => null,
      (e: unknown) => e
    )
    expect(failed).toEqual(new Error('offline'))
    expect(loaded()).toBe(false)
    await ready(automationWasm)
    expect(loaded()).toBe(true)
    expect(topoOrder([])).toEqual([])
  })
})

for (const [name, build] of builds)
  describe(`the crate's vectors through the ${name} build`, () => {
    const load = () => loadAutomation(build)

    test('the device registry carries the P2P caps and timings of the shared rules', async () => {
      await load()
      const held = p2pLimits()
      expect(Object.keys(held).sort()).toEqual([
        'choices',
        'keywords',
        'opsPerHour',
        'perRoom',
        'questions',
        'regexes',
        'rules',
        'stableMs',
      ])
      expect(LOCAL.automation).toMatchObject(held)
    })

    test('whether an event fires an automation', async () => {
      await load()
      const cases = file('eval').cases
      expect(cases.length).toBeGreaterThanOrEqual(100)
      for (const c of cases) {
        const d = detectors()
        const fire = (event: AutoEvent, draws: number[]) =>
          d.fires('s', {
            id: c.id as string,
            body: c.automation,
            rules: null,
            event,
            draws,
            local: (c.local as { day: string; at: string } | undefined) ?? null,
          })
        for (const ev of (c.before as AutoEvent[] | undefined) ?? []) {
          d.observe('s', ev)
          fire(ev, [])
        }
        d.observe('s', c.event as AutoEvent)
        expect([
          c.case,
          fire(c.event as AutoEvent, (c.draws as number[] | undefined) ?? []),
        ]).toEqual([c.case, c.out])
      }
    })

    test('a P2P doc reads member bits as wire bits and never runs the profanity preset', async () => {
      await load()
      const d = detectors()
      const body = {
        name: 'Mods',
        trigger: { type: 'message_sent' },
        conditions: [{ type: 'has_perm', perm: Number(Perm.Kick) }],
        actions: [{ aid: 'a', type: 'notify', text: 'hi' }],
      }
      const event = (bits: number): AutoEvent => ({
        kind: 'message_sent',
        at: 1000,
        channel: 'c1',
        member: { name: 'ik1', bits },
        content: { text: 'hi' },
      })
      const fire = (bits: number) =>
        d.fires('room', { id: 'a1', body, rules: 5, event: event(bits), draws: [], local: null })
      expect(fire(KICK).fires).toBe(true)
      expect(fire(P.ManageServer).fires).toBe(false)
      const preset = {
        ...body,
        conditions: [{ type: 'keywords', list: ['zzz'], profanity_preset: true }],
      }
      expect(
        d.fires('room', {
          id: 'a1',
          body: preset,
          rules: 5,
          event: event(0),
          draws: [],
          local: null,
        }).conditions
      ).toEqual([{ type: 'keywords', met: 'no' }])
      expect(
        d.fires('room', {
          id: 'a1',
          body: 'nothing',
          rules: 5,
          event: event(0),
          draws: [],
          local: null,
        })
      ).toEqual({
        fires: false,
        trigger: false,
        chain: false,
        conditions: [],
      })
      for (let i = 0; i < 12; i++) d.observe('room', { kind: 'member_joined', at: 1000 + i })
      const rates = d.joinRates('room', 1011, [
        { ...body, trigger: { type: 'join_rate', joins: 10, seconds: 30 } },
      ])
      expect(rates).toEqual([
        { key: '30:33', event: { kind: 'join_rate', at: 1011, joins: { count: 12, seconds: 30 } } },
      ])
    })

    test('schedules: the next slot, and the slot a device owes, by its own time zone database', async () => {
      await load()
      const cases = file('schedules').cases
      expect(cases.length).toBe(53)
      const slots = cases.filter(c => c.due === undefined)
      expect(slots.length).toBe(48)
      for (const c of slots) {
        const tz = c.tz as string
        const got =
          c.since === undefined
            ? scheduleNext(c.schedule, tz, c.after as number)
            : scheduleOwed(c.schedule, tz, c.since as number, c.now as number)
        const want = (c.since === undefined ? c.next : c.owed) as number | null
        expect([c.note, got]).toEqual([c.note, want])
      }
      const daily = { kind: 'daily', every: 1, at: '09:00' }
      expect(scheduleNext(daily, 'Not/AZone', 1_714_435_200)).toBeNull()
      expect(scheduleOwed(daily, 'Not/AZone', 0, 1_714_554_000)).toBeNull()
      expect(scheduleNext({ kind: 'never' }, 'UTC', 1_714_435_200)).toBeNull()
    })

    test('a dry run says what would run and what its owner lacks', async () => {
      await load()
      const body = {
        name: 'Spam',
        trigger: { type: 'message_sent' },
        conditions: [{ type: 'keywords', list: ['spam'] }],
        actions: [{ aid: 'k', type: 'kick' }],
      }
      const said = (text: string) => ({
        kind: 'message_sent',
        at: 1,
        channel: '1',
        member: { name: 'm' },
        content: { text },
      })
      const input = { id: 'd', body, rules: null, draws: [], local: null }
      const ran = dryRun({ ...input, event: said('buy spam'), ownerBits: 0 })
      expect(ran.verdict.fires).toBe(true)
      expect(ran.actions).toEqual([{ aid: 'k', type: 'kick', after: 0, lacking: ['Kick'] }])
      const allowed = dryRun({ ...input, event: said('buy spam'), ownerBits: Number(Perm.Kick) })
      expect(allowed.actions[0].lacking).toEqual([])
      expect(dryRun({ ...input, event: said('hello'), ownerBits: 0 }).actions).toEqual([])
      expect(
        dryRun({ ...input, body: 'nothing', event: said('spam'), ownerBits: 0 }).verdict.fires
      ).toBe(false)
    })

    test('keywords', async () => {
      await load()
      for (const c of file('keywords').cases) {
        const list = c.list as string[]
        const hit = keywordHit(c.text as string, list, c.allow as string[])
        expect(hit === null ? null : list[hit]).toBe(c.hit as string | null)
      }
    })

    test('templates', async () => {
      await load()
      const cases = file('templates').cases.filter(c => c.spans === undefined)
      expect(cases.length).toBe(39)
      for (const c of cases)
        expect(
          renderTemplate(c.text as string, {
            name: (c.name as string | undefined) ?? 'bob',
            display: c.display as string,
            values: c.values as Record<string, string>,
            ping: c.ping as boolean,
          })
        ).toBe(c.out as string)
    })

    test('what a member has left to do', async () => {
      await load()
      const cases = file('onboarding').cases
      expect(cases.length).toBe(27)
      for (const c of cases) expect(missing(c.config, c.facts)).toEqual(c.missing as never)
      expect(missing({ enabled: 'yes' }, {})).toBeNull()
    })

    test('wants and presses', async () => {
      await load()
      const strings = (out: { add: number[]; remove: number[]; refused?: string }) => ({
        ...out,
        add: text(out.add),
        remove: text(out.remove),
      })
      for (const c of file('wants').cases) {
        const want = Array.isArray(c.want) ? text(c.want) : (c.want as Want)
        const got = applyWant(
          want,
          text(c.held),
          text(c.panel),
          String(c.role),
          c.mode as PanelMode
        )
        expect(got).toEqual(strings(c.out as never) as never)
      }
      const presses = file('panels').cases.filter(c => c.op === 'press' || c.op === 'select')
      expect(presses.length).toBeGreaterThan(0)
      for (const c of presses)
        expect(
          pressChange({
            mode: c.mode as PanelMode,
            held: text(c.held),
            panel: text(c.panel),
            role: c.op === 'press' ? String(c.role) : undefined,
            values: c.op === 'select' ? text(c.values) : undefined,
            picked: c.picked as boolean,
          })
        ).toEqual(strings(c.out as never) as never)
    })

    test('the self-service grant rule', async () => {
      await load()
      const MENTION = P.MentionEveryone
      expect(selfService(0, false, MENTION | KICK, 5)).toBeNull()
      expect(selfService(MENTION, false, MENTION | KICK, 5)).toBeNull()
      expect(selfService(KICK, false, MENTION | KICK, 5)).toBe('gives_permissions')
      expect(selfService(KICK, true, MENTION | KICK, 5)).toBeNull()
      expect(selfService(KICK, true, MENTION, 5)).toBe('owner_cant_grant')
    })

    test("whose rights a device's run has", async () => {
      await load()
      const p2p = file('run_check').p2p as {
        rules: number
        ranks: Rank[]
        rows: [number, number, number, number, number, number, number | null, number][]
      }
      expect(p2p.rows.length).toBe(3600)
      let allowed = 0
      for (const [author, authorRank, runner, runnerRank, needs, target, role, out] of p2p.rows) {
        const got = mayRun({
          rules: p2p.rules,
          needs,
          author: { bits: author, rank: p2p.ranks[authorRank] },
          runner: { bits: runner, rank: p2p.ranks[runnerRank] },
          target: { rank: p2p.ranks[target] },
          role: role === null ? undefined : p2p.ranks[role],
        })
        if (got !== (out === 1))
          throw new Error(`${author} ${authorRank} ${runner} ${runnerRank} ${needs} ${target}`)
        if (got) allowed++
      }
      expect(allowed).toBe(374)
    })

    test("a run on the server or a channel needs only both sides' bits", async () => {
      await load()
      const low: Rank = { tier: 'role', pos: 1, tie: 'r1' }
      const run = (author: number, runner: number) =>
        mayRun({
          rules: 5,
          needs: P.ManageChannels,
          author: { bits: author, rank: low },
          runner: { bits: runner, rank: low },
        })
      expect(run(P.ManageChannels, P.ManageChannels)).toBe(true)
      expect(run(P.ManageChannels, 0)).toBe(false)
      expect(run(0, P.ManageChannels)).toBe(false)
    })

    test('the undos a replay of timed changes leaves owed', async () => {
      await load()
      const lock = { kind: 'lock' as const, channel: 'c1' }
      const role = { kind: 'role' as const, server: 'r', user: 'u', role: 'fans' }
      expect(
        undoOwners([
          { object: lock, undo: 'a' },
          { object: role, undo: 'b' },
          { object: lock },
          { object: { kind: 'ban', server: 'r', user: 'v' }, undo: 'c' },
        ])
      ).toEqual(['b', 'c'])
      expect(undoOwners([])).toEqual([])
    })

    test('order, collapse and doc validation', async () => {
      await load()
      const runner = file('runner').cases
      const topo = runner.find(c => c.case === 'topo') as {
        events: { id: string; deps: string[] }[]
        order: string[]
      }
      expect(topoOrder(topo.events)).toEqual(topo.order)
      const forged = runner.find(c => c.case === 'forged slot') as {
        posts: { id: string; author: string; pos: number; slot: string; via: string }[]
        shown: string[]
        labelled: string[]
      }
      const got = collapseSlots(forged.posts.map(p => ({ ...p, valid: p.author === 'alice' })))
      expect(got).toEqual({ shown: forged.shown, labelled: forged.labelled })
      const doc = {
        name: 'Greeter',
        trigger: { type: 'member_joined' },
        actions: [{ aid: 'a', type: 'add_role', role: 'r-new' }],
      }
      expect('ok' in validateP2p(doc, 5)).toBe(true)
      expect(validateP2p({ ...doc, name: '' }, 5)).toEqual({
        problems: [{ path: 'name', reason: 'too_short' }],
      })
      expect(validateP2p('nothing', 5)).toEqual({ problems: [{ path: '', reason: 'missing' }] })
    })

    test('the save check, the needs and the role map of both sides', async () => {
      await load()
      const place = {
        rules: 5,
        textChannels: ['c1', 'c2'],
        voiceChannels: ['v1'],
        categories: ['k1'],
        roles: { r1: 0, r2: P.Kick },
        ownerBits: toWire(bit('AssignRoles'), 5) | P.SendMessages,
        views: ['c1', 'v1'],
      }
      const doc = {
        name: 'Greeter',
        trigger: { type: 'member_admitted' },
        actions: [
          { aid: 'a', type: 'add_role', role: 'r1' },
          { aid: 'b', type: 'send_message', channel: { channel: 'c1' }, text: 'Hi' },
        ],
      }
      const saved = checkSave(doc, place)
      expect('ok' in saved && saved.ok.name).toBe('Greeter')
      expect(
        checkSave(
          {
            ...doc,
            actions: [
              ...doc.actions,
              { aid: 'c', type: 'kick' },
              { aid: 'd', type: 'send_message', channel: { channel: 'c2' }, text: 'Hi' },
              { aid: 'e', type: 'counter_add', name: 'xp', amount: { fixed: 1 } },
            ],
          },
          place
        )
      ).toEqual({
        problems: [
          { path: 'actions.4', reason: 'not_allowed' },
          { path: 'actions.3.channel', reason: 'unknown_channel' },
          { path: 'actions.2', reason: 'missing_permission' },
          { path: 'actions.4', reason: 'missing_permission' },
        ],
      })
      expect(
        checkSave(
          {
            ...doc,
            conditions: [{ type: 'keywords', list: ['x'], profanity_preset: true }],
          },
          place
        )
      ).toEqual({ problems: [{ path: 'conditions.0.profanity_preset', reason: 'not_allowed' }] })
      expect(checkSave('nothing', place)).toEqual({ problems: [{ path: '', reason: 'missing' }] })
      expect(needsProblems(doc, { ...place, ownerBits: 0 })).toEqual([
        { path: 'actions.0', reason: 'missing_permission' },
      ])
      expect(needsProblems(doc, place)).toEqual([])
      const hosted = { ...place, rules: null, textChannels: ['1'], views: ['1'], roles: { '5': 0 } }
      const numbered = {
        ...doc,
        actions: [
          { aid: 'a', type: 'add_role', role: 5 },
          { aid: 'b', type: 'send_message', channel: { channel: 1 }, text: 'Hi' },
        ],
      }
      expect('ok' in checkSave(numbered, { ...hosted, ownerBits: Number(Perm.AssignRoles) })).toBe(
        true
      )
      expect(automationChannelRefs(doc)).toEqual(['c1'])
      expect(automationChannelRefs(numbered)).toEqual(['1'])
      expect(automationChannelRefs('nothing')).toEqual([])
      expect(mapAutomationRoles(doc, { r1: 'R1' })?.actions).toMatchObject([
        { aid: 'a', type: 'add_role', role: 'R1' },
        { aid: 'b', type: 'send_message', channel: { channel: 'c1' }, text: 'Hi' },
      ])
      expect(mapAutomationRoles(doc, {})).toBeNull()
      expect(mapAutomationRoles('nothing', {})).toBeNull()
    })
  })

describe('the wall clock of a time zone', () => {
  test('a unix time reads as the day and time of the zone', () => {
    expect(localTime('UTC', 1_700_000_000)).toEqual({ day: 'tue', at: '22:13' })
    expect(localTime('Asia/Tokyo', 1_700_000_000)).toEqual({ day: 'wed', at: '07:13' })
    expect(localTime('Not/AZone', 1_700_000_000)).toBeNull()
  })

  test('a zone gives its seconds east of UTC at a unix time', () => {
    expect(zoneOffsets('UTC')?.at(1_700_000_000)).toBe(0)
    expect(zoneOffsets('Asia/Kolkata')?.at(1_700_000_000)).toBe(19_800)
    const berlin = zoneOffsets('Europe/Berlin')
    expect(berlin?.at(1_711_846_799)).toBe(3600)
    expect(berlin?.at(1_711_846_800)).toBe(7200)
    expect(berlin?.at(1_729_990_800)).toBe(3600)
    expect(zoneOffsets('America/New_York')?.at(1_700_000_000)).toBe(-18_000)
    expect(zoneOffsets('Europe/Berlin')).toBe(berlin)
    expect(zoneOffsets('Not/AZone')).toBeNull()
  })
})

for (const [name, build] of builds)
  test(name + ' creates moderation controls from the same event and member gate', async () => {
    await loadAutomation(build)
    const buttons = (kind: string, gate: number) =>
      moderationComponents({ kind, at: 10, member: { name: 'alex', gate } })
    for (const gate of [1, 2]) {
      const rows = buttons('member_joined', gate)
      expect(rows[0]).toHaveLength(2)
      expect(rows[0][0]).toMatchObject({
        cid: 'mod-let-in',
        do: 'moderation',
        action: 'let_in',
        target: 'alex',
      })
      expect(rows[0][1]).toMatchObject({ cid: 'mod-timeout', action: 'timeout', target: 'alex' })
    }
    expect(buttons('member_joined', 0)[0]).toHaveLength(1)
    expect(
      moderationComponents({ kind: 'message_sent', at: 20, message: 'm' })[0][0]
    ).toMatchObject({ cid: 'mod-delete', target: 'm', do: 'moderation', action: 'delete_message' })
    expect(moderationComponents({ kind: 'message_sent', at: 20 })).toEqual([])
    expect(moderationComponents({ kind: 'member_left', at: 20, banned: true })).toEqual([])
  })

test('the shared card rules gather ten items, bound IDs and keep overflow private', async () => {
  await loadAutomation()
  let body = ''
  for (let n = 1; n <= 20; n++) {
    const next = gatherCard(60, true, body, n, 'event ' + n, 4000)
    expect(next.summary).toBe(false)
    expect(next.ids).toBe(500)
    body = next.text
  }
  expect(body.split('\n')).toEqual([
    '20 entries',
    ...Array.from({ length: 10 }, (_, i) => 'event ' + (i + 1)),
  ])
  expect(gatherCard(59, false, '', 1, 'allowed', 4000).text).toBe('allowed')
  const summary = gatherCard(60, false, '', 440, 'sensitive', 4000)
  expect(summary.summary).toBe(true)
  expect(summary.text.startsWith('and 440 more')).toBe(true)
  expect(summary.text).not.toContain('sensitive')
})
