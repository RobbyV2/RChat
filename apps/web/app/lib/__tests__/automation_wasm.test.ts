import { describe, expect, test } from 'bun:test'
import { readFileSync, statSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import {
  AUTOMATION_MODULE,
  type AutomationModule,
  applyWant,
  checkSave,
  collapseSlots,
  keywordHit,
  loaded,
  mapAutomationRoles,
  mayRun,
  needsProblems,
  missing,
  NO_AUTOMATIONS,
  p2pLimits,
  type PanelMode,
  pressChange,
  ready,
  renderTemplate,
  selfService,
  topoOrder,
  unload,
  validateP2p,
  type Want,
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
      expect(cases.length).toBe(36)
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
      expect(cases.length).toBe(25)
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
      expect(mapAutomationRoles(doc, { r1: 'R1' })?.actions).toMatchObject([
        { aid: 'a', type: 'add_role', role: 'R1' },
        { aid: 'b', type: 'send_message', channel: { channel: 'c1' }, text: 'Hi' },
      ])
      expect(mapAutomationRoles(doc, {})).toBeNull()
      expect(mapAutomationRoles('nothing', {})).toBeNull()
    })
  })
