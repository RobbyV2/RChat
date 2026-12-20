import { beforeAll, describe, expect, test } from 'bun:test'
import { presets, validateHosted, validateP2p } from '../automation'
import {
  ACTIONS,
  CONDITIONS,
  REPEATS,
  TRIGGERS,
  blankAutomation,
  bundledRoles,
  panelChoice,
  grantsPermissions,
  fitOf,
  fitted,
  freshAid,
  freshSchedule,
  groupsOf,
  hereFits,
  inUnits,
  kitOf,
  moved,
  problemAt,
  problemLine,
  retyped,
  sampleEvent,
  scopeOf,
  scopeView,
  specOf,
  toSeconds,
  triggerOf,
  unfilled,
  whyLine,
  withAction,
  withCondition,
  type Rec,
} from '../automation_builder'
import { RULES_VERSION } from '../p2p/acl/rules'
import { loadAutomation } from './helpers/automation'

beforeAll(() => loadAutomation())

const named = (body: Rec): Rec => ({ ...body, name: 'Test' })

// Every id still to pick, as a P2P server's text id.
const filled = (x: unknown): unknown => {
  if (Array.isArray(x)) return x.map(filled)
  if (typeof x !== 'object' || x === null) return x
  return Object.fromEntries(
    Object.entries(x).map(([k, v]) => [
      k,
      ['channel', 'category', 'role'].includes(k) && v === 0 ? 'x1' : filled(v),
    ])
  )
}

const problemsOf = (out: { ok: Rec } | { problems: { path: string; reason: string }[] }) =>
  'problems' in out ? out.problems : []
const p2pProblems = (body: Rec) => problemsOf(validateP2p(body, RULES_VERSION))
const hostedProblems = (body: Rec) => problemsOf(validateHosted(body))

const valid = (body: Rec) => expect(p2pProblems(filled(body) as Rec)).toEqual([])

const withTrigger = (type: string): Rec => {
  const spec = TRIGGERS.find(t => t.type === type)!
  return { ...named(blankAutomation()), trigger: retyped({}, spec) }
}

describe('the builder offers only what the shared rules take', () => {
  const text: Record<string, Rec> = {
    notify: { text: 'Hi' },
    reply: { text: 'Hi' },
    send_message: { text: 'Hi' },
    react: { emojis: ['👋'] },
    alert: { text: 'Look' },
    rename_channel: { text: 'renamed' },
  }
  const asked: Record<string, Rec> = {
    command: { name: 'roll' },
    component: { panel: 'go' },
    role_added: { roles: ['x1'] },
    role_removed: { roles: ['x1'] },
    audit_entry: { actions: ['member.kick'] },
  }
  const triggers = TRIGGERS.flatMap(spec =>
    ['message_sent', 'member_joined'].includes(spec.type)
      ? [spec, { ...spec, guard: true }]
      : [spec]
  )

  test('every action the builder offers for a trigger saves with it, on both sides', () => {
    const offered: Record<string, string[]> = {}
    for (const spec of triggers) {
      const guard = 'guard' in spec
      const body = {
        ...named(blankAutomation()),
        trigger: { ...retyped({}, spec), ...asked[spec.type], ...(guard ? { guard } : {}) },
      }
      for (const [side, validate] of [
        ['p2p', p2pProblems],
        ['hosted', hostedProblems],
      ] as const) {
        const fits = ACTIONS.flatMap(a => {
          const fit = fitOf(validate, body, 'actions', a)
          return fit === 'no' ? [] : [[a, fit] as const]
        })
        offered[`${side} ${spec.type}${guard ? '+guard' : ''}`] = fits.map(
          ([a, fit]) => a.type + (fit === 'after_post' ? '+after' : '')
        )
        for (const [a, fit] of fits) {
          const next = fitted(body, 'actions', a, fit, hereFits(validate, body))
          const actions = next.actions as Rec[]
          actions[0] = { ...actions[0], ...text[a.type] }
          expect(validate(filled(next) as Rec)).toEqual([])
        }
      }
    }
    expect(offered['hosted staff_action_rate']).toContain('quarantine')
    expect(offered['p2p staff_action_rate']).toContain('quarantine')
    expect(offered['hosted message_sent']).not.toContain('quarantine')
    expect(offered['hosted message_sent']).toContain('webhook_out')
    expect(offered['p2p message_sent']).toContain('webhook_out')
    expect(offered['p2p message_sent']).toContain('reply')
    expect(offered['p2p message_sent']).not.toContain('block')
    expect(offered['p2p message_sent+guard']).toContain('block')
    expect(offered['p2p message_sent+guard']).toContain('reply+after')
    expect(offered['p2p schedule']).toContain('alert')
    expect(offered['p2p schedule']).not.toContain('kick')
    expect(offered['hosted member_joined']).toContain('kick')
    expect(offered['hosted member_joined']).not.toContain('pin')
  })

  test('every condition the builder offers for a trigger saves with it', () => {
    const fill: Record<string, Rec> = {
      has_role: { roles: ['x1'] },
      lacks_role: { roles: ['x1'] },
      keywords: { list: ['spam'] },
      regex: { patterns: ['sp(a)+m'] },
      name: { list: ['admin'] },
      reactions: { emoji: '⭐' },
      any: { of: [{ type: 'is_staff' }] },
    }
    const alert = ACTIONS.find(a => a.type === 'alert')!
    let offered = 0
    for (const spec of TRIGGERS) {
      const body = withAction(
        { ...named(blankAutomation()), trigger: { ...retyped({}, spec), ...asked[spec.type] } },
        alert
      )
      ;(body.actions as Rec[])[0].text = 'Look'
      for (const c of CONDITIONS) {
        if (fitOf(p2pProblems, body, 'conditions', c) === 'no') continue
        offered++
        const next = withCondition(body, c)
        const conditions = next.conditions as Rec[]
        conditions[0] = { ...conditions[0], ...fill[c.type] }
        expect(p2pProblems(filled(next) as Rec)).toEqual([])
      }
    }
    expect(offered).toBeGreaterThan(CONDITIONS.length)
  })

  test('every schedule as the builder starts one', () => {
    for (const [kind] of REPEATS) {
      const body = withAction(
        withTrigger('schedule'),
        ACTIONS.find(a => a.type === 'alert')!
      )
      ;(body.trigger as Rec).schedule = freshSchedule(kind, { at: '18:30' }, 1_900_000_000)
      ;(body.actions as Rec[])[0].text = 'Tick'
      valid(body)
    }
    expect(freshSchedule('weekly', { at: '18:30' }, 0)).toEqual({
      kind: 'weekly',
      days: ['mon'],
      at: '18:30',
    })
  })

  test('every preset of the gallery reads, and its picks are left to fill', () => {
    const all = presets()
    const safety = all.find(p => p.id === 'staff_safety')!
    expect(safety.gated).toBe(true)
    expect(safety.automations[0].options).toMatchObject({ locked: true })
    expect(p2pProblems(filled(safety.automations[0]) as Rec)).toEqual([])
    expect(all.map(p => p.id)).toContain('honeypot')
    const honeypot = all.find(p => p.id === 'honeypot')!
    expect(honeypot.offer_locked).toBe(true)
    expect(unfilled(honeypot.automations[0])).toBe(2)
    expect(all.find(p => p.id === 'starboard')?.gated).toBe(false)
    const giveaway = all.find(p => p.id === 'giveaway')!
    expect(giveaway.gated).toBe(false)
    expect(kitOf(giveaway.automations[0])?.spec.fields.map(f => f.key)).toEqual([
      'prize',
      'channel',
      'winners',
      'ends_at',
      'requirements',
    ])
    valid(filled(giveaway.automations[0]) as Rec)
    const sticky = all.find(p => p.id === 'sticky')!.automations[0]
    expect(kitOf(sticky)?.spec.fields.map(f => f.key)).toEqual([
      'channel',
      'text',
      'every',
      'min_seconds',
    ])
    expect(kitOf({ kit: { kit: 'rooms' } })).toBeNull()
    for (const p of ['starboard', 'sticky'])
      valid(filled(all.find(x => x.id === p)!.automations[0]) as Rec)
  })
})

describe('editing an automation', () => {
  test('actions get ids they keep, and keep them through a change of kind', () => {
    const kick = ACTIONS.find(a => a.type === 'kick')!
    const ban = ACTIONS.find(a => a.type === 'ban')!
    let body = withAction(withAction(blankAutomation(), kick), kick)
    expect((body.actions as Rec[]).map(a => a.aid)).toEqual(['a1', 'a2'])
    body = { ...body, actions: [(body.actions as Rec[])[1]] }
    expect(freshAid(body.actions as Rec[])).toBe('a3')
    const delayed = { ...(body.actions as Rec[])[0], after: 30 }
    expect(retyped(delayed, ban)).toEqual({ aid: 'a2', after: 30, type: 'ban', purge_hours: 0 })
  })

  test('moving stops at the ends', () => {
    expect(moved(['a', 'b', 'c'], 0, 1)).toEqual(['b', 'a', 'c'])
    expect(moved(['a', 'b', 'c'], 2, -1)).toEqual(['a', 'c', 'b'])
    expect(moved(['a', 'b', 'c'], 0, -1)).toEqual(['a', 'b', 'c'])
    expect(moved(['a', 'b', 'c'], 2, 1)).toEqual(['a', 'b', 'c'])
  })

  test('durations read in the largest whole unit', () => {
    expect(inUnits(600)).toEqual({ amount: 10, unit: 'minutes' })
    expect(inUnits(7200)).toEqual({ amount: 2, unit: 'hours' })
    expect(inUnits(172800)).toEqual({ amount: 2, unit: 'days' })
    expect(inUnits(90)).toEqual({ amount: 90, unit: 'seconds' })
    expect(inUnits(0)).toEqual({ amount: 0, unit: 'minutes' })
    expect(toSeconds(10, 'minutes')).toBe(600)
    expect(toSeconds(-1, 'hours')).toBe(0)
  })

  test('scopes read and write channels and categories', () => {
    expect(scopeView('all')).toEqual({ mode: 'all', channels: [], categories: [] })
    expect(scopeView({ only: [{ channel: 0 }] })).toEqual({
      mode: 'only',
      channels: [],
      categories: [],
    })
    const view = scopeView({ except: [{ channel: 4 }, { category: 9 }] })
    expect(view).toEqual({ mode: 'except', channels: ['4'], categories: ['9'] })
    expect(scopeOf(view, Number)).toEqual({ except: [{ channel: 4 }, { category: 9 }] })
    expect(scopeOf({ ...view, mode: 'only' }, id => id)).toEqual({
      only: [{ channel: '4' }, { category: '9' }],
    })
    expect(scopeOf({ ...view, mode: 'all' }, Number)).toBe('all')
  })

  test('a kind the builder does not offer edits its own fields', () => {
    const spec = specOf(ACTIONS, { aid: 'a1', type: 'future_action', channel: 3, text: 'Pick' })
    expect(spec.label).toBe('future action')
    expect(spec.fields.map(f => [f.key, f.kind])).toEqual([
      ['channel', 'json'],
      ['text', 'json'],
    ])
    expect(specOf(ACTIONS, { type: 'kick' }).label).toBe('Kick')
  })

  test('the list groups automations by what they do', () => {
    const body = {
      actions: [{ type: 'kick' }, { type: 'reply' }, { type: 'add_role' }],
    }
    expect(groupsOf(body).sort()).toEqual(['messages', 'moderation', 'roles'])
    expect(groupsOf({ actions: [], kit: { kit: 'role_panel' } })).toEqual(['roles'])
  })
})

describe('trying an automation', () => {
  const sample = { member: 'carol', channel: '4', text: 'free stuff', emoji: '⭐', role: '7' }

  test('the sample becomes the event of the trigger', () => {
    expect(sampleEvent({ type: 'message_sent' }, sample, 50, Number) as unknown).toEqual({
      kind: 'message_sent',
      at: 50,
      channel: 4,
      member: { name: 'carol' },
      content: { text: 'free stuff' },
    })
    expect(sampleEvent({ type: 'reaction_added' }, sample, 50, id => id)).toMatchObject({
      channel: '4',
      emoji: '⭐',
    })
    expect(sampleEvent({ type: 'role_added' }, sample, 50, Number) as unknown).toEqual({
      kind: 'role_added',
      at: 50,
      member: { name: 'carol' },
      role: 7,
    })
    expect(sampleEvent({ type: 'schedule' }, sample, 50, Number)).toEqual({
      kind: 'schedule',
      at: 50,
    })
    expect(sampleEvent({ type: 'join_rate', joins: 8, seconds: 30 }, sample, 50, Number)).toEqual({
      kind: 'join_rate',
      at: 50,
      joins: { count: 8, seconds: 30 },
    })
    expect(sampleEvent({ type: 'component', panel: 'go' }, sample, 50, Number)).toMatchObject({
      component: 'go',
      channel: 4,
    })
    expect(triggerOf({})).toEqual({ type: '' })
  })

  test('the run history says why a run or action came to nothing', () => {
    expect(whyLine('conditions')).toBe("Its conditions weren't met")
    expect(whyLine('cant_act')).toBe("It can't act on that member")
    expect(whyLine('refused')).toBe("It wasn't allowed")
    expect(whyLine('some_new_reason')).toBe('some new reason')
  })

  test('problems land on the part they name', () => {
    expect(problemAt('trigger.channels')).toBe('trigger')
    expect(problemAt('actions.2.role')).toBe('actions.2')
    expect(problemAt('conditions.0')).toBe('conditions.0')
    expect(problemAt('name')).toBe('')
    expect(problemAt('kit.channel')).toBe('kit')
    expect(problemLine('kit.channel', 'unknown_channel')).toBe('channel: unknown channel')
    expect(problemLine('actions.2.role', 'unknown_role')).toBe('role: unknown role')
    expect(problemLine('conditions.0', 'not_allowed')).toBe('not allowed')
    expect(problemLine('name', 'empty')).toBe('name: empty')
  })
})

test('a replacement panel role needs its own confirmation, with either kind of id', () => {
  const picks = [
    { id: '1', name: 'Art' },
    { id: '2', name: 'Music', privileged: true },
  ]
  for (const wire of [String, Number]) {
    const first = panelChoice({ label: 'Role', role: 0 }, picks, '1', wire)
    expect(first).toEqual({ label: 'Art', role: wire('1'), may_give: false })
    expect(panelChoice({ ...first, may_give: true }, picks, '2', wire)).toEqual({
      label: 'Music',
      role: wire('2'),
      may_give: false,
    })
    expect(
      panelChoice({ ...first, label: 'Band', emoji: '🎼', may_give: true }, picks, '2', wire)
    ).toEqual({ label: 'Band', emoji: '🎼', role: wire('2'), may_give: false })
    const action = { type: 'add_role', role: wire('2') }
    const body = { trigger: { type: 'role_added', roles: [wire('1')] }, actions: [action] }
    expect(grantsPermissions(action, picks)).toBe(true)
    expect(grantsPermissions({ ...action, type: 'remove_role' }, picks)).toBe(false)
    expect(bundledRoles([body], picks)).toEqual(new Map([['1', new Set(['Music'])]]))
    expect(bundledRoles([{ ...body, enabled: false }], picks).size).toBe(0)
  }
})
