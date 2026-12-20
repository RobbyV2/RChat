import { afterEach, describe, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { HIDDEN, SHOW } from '../guard_text'
import { KICK, MESSAGES, ROLES } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import type { Docs } from '../p2p/automation_docs'
import type { P2pMessage } from '../p2p/dm'
import {
  draftOf,
  flaggedIds,
  guardEvent,
  readOf,
  roomGuards,
  type GuardDraft,
  type GuardHost,
} from '../p2p/rule_guard'
import {
  answered,
  NO_RULE_HIDE,
  OFFERED_MAX,
  offered,
  parseRuleHide,
  ruleHideText,
} from '../p2p/rule_hide'
import type { ServerCtx } from '../p2p/server/context'
import {
  carryOut,
  mayCarry,
  nothingFor,
  type ModAction,
  type ModRun,
} from '../p2p/server/moderation_runs'
import type { AutomationRan } from '../p2p/server/triggers'
import { RuleHiddenRow } from '../../components/p2p/rule_hide'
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

// The guards of P2P servers: the shared verdict warns a sender and hides for a reader who asked,
// and runners carry out a guard's block as a deletion of what it matched, never punishing a guest
// as a member.

const summary = {
  rules: 5,
  owners: ['own'],
  roles: { mem: { pos: 1, bits: 0 } },
  members: {
    own: { m: 'join', perms: 0x7fffffff, roles: [], rank: [9, ''] },
    bob: { m: 'join', perms: 0x7fffffff, roles: [], rank: [5, ''] },
    dan: { m: 'join', perms: 1, roles: ['mem'], rank: [2, ''] },
  },
  channels: { c1: {} },
  overwrites: {},
  chcats: {},
} as unknown as Summary

const trap = {
  name: 'No nitro',
  trigger: { type: 'message_sent', channels: 'all', guard: true },
  conditions: [{ type: 'keywords', list: ['free nitro'] }],
  actions: [
    { aid: 'b', type: 'block', message: 'No scams' },
    { aid: 'k', type: 'ban', purge_hours: 0 },
  ],
}

const greeter = {
  name: 'Hello',
  trigger: { type: 'message_sent', channels: 'all' },
  conditions: [{ type: 'keywords', list: ['hello'] }],
  actions: [{ aid: 'r', type: 'reply', text: 'Hi' }],
}

const held = (id: string, body: Record<string, unknown>) => ({
  doc: { id, v: 1 as const, body, gone: false },
  event: `ev-${id}`,
  author: 'own',
})

const host = (bodies: Record<string, unknown>[]): GuardHost => ({
  sumOf: () => summary,
  docs: {
    roomDocs: () =>
      Promise.resolve({
        autos: bodies.map((b, i) => held(`d${i}`, b)),
        onboarding: {},
      } as Docs),
  },
})

const draft = (body: string, sender = 'dan'): GuardDraft => ({
  ch: 'c1',
  sender,
  body,
  mentions: [],
  attachments: 0,
  reply: false,
  thread: false,
  guest: false,
  at: 1_700_000_000,
})

describe('the rule hiding setting', () => {
  test('is off by default and anything unreadable reads as off', () => {
    for (const raw of [null, '', '{', 'null', '[]', '{"v":2,"on":true,"offered":[]}', '{"v":1}'])
      expect(parseRuleHide(raw)).toEqual(NO_RULE_HIDE)
    expect(parseRuleHide('{"v":1,"on":true,"offered":["r1"],"later":1}')).toEqual({
      on: true,
      offered: ['r1'],
    })
    expect(parseRuleHide('{"v":1,"on":true,"offered":[3]}')).toEqual(NO_RULE_HIDE)
  })

  test('an answered offer is kept once per server, and only Turn on turns it on', () => {
    const later = answered(NO_RULE_HIDE, 'r1', null)
    expect(later).toEqual({ on: false, offered: ['r1'] })
    expect(offered(later, 'r1')).toBe(true)
    expect(answered(later, 'r1', null)).toEqual(later)
    expect(answered(later, 'r2', true)).toEqual({ on: true, offered: ['r1', 'r2'] })
    const many = Array.from({ length: OFFERED_MAX + 3 }, (_, i) => `r${i}`)
    const kept = parseRuleHide(ruleHideText({ on: false, offered: many }))
    expect(kept.offered.length).toBe(OFFERED_MAX)
    expect(kept.offered[0]).toBe('r3')
  })
})

describe('a sender warned by the rules', () => {
  test('only a message a guard matches asks first', async () => {
    await loadAutomation()
    const check = await roomGuards(host([trap, greeter]), 'r1')
    expect(check).not.toBeNull()
    expect(check!(draft('get FREE nitro now'))).toBe(true)
    expect(check!(draft('hello there'))).toBe(false)
    expect(check!(draft('nothing to see'))).toBe(false)
  })

  test('a server without guards never asks', async () => {
    await loadAutomation()
    expect(await roomGuards(host([greeter]), 'r1')).toBeNull()
    expect(await roomGuards(host([]), 'r1')).toBeNull()
  })

  test('a late read cannot replace newer rules or invalidate a returned check', async () => {
    await loadAutomation()
    const old = await host([trap]).docs.roomDocs('r1')
    const next = await host([
      { ...trap, conditions: [{ type: 'keywords', list: ['coupon'] }] },
    ]).docs.roomDocs('r1')
    const slow = Promise.withResolvers<Docs>()
    const reads = [slow.promise, Promise.resolve(next), Promise.resolve(old)]
    const server = { sumOf: () => summary, docs: { roomDocs: () => reads.shift()! } }
    const pending = roomGuards(server, 'r1')
    const check = await roomGuards(server, 'r1')
    expect(check!(draft('coupon'))).toBe(true)
    slow.resolve(old)
    const late = await pending
    expect(check!(draft('coupon'))).toBe(true)
    expect(late!(draft('free nitro'))).toBe(false)
    expect(late!(draft('coupon'))).toBe(true)
    const newest = await roomGuards(server, 'r1')
    expect(newest!(draft('free nitro'))).toBe(true)
    expect(check!(draft('free nitro'))).toBe(true)
  })
})

const message = (id: string, sender: string, body: string): P2pMessage =>
  ({
    id,
    sender,
    body,
    ts: 1_700_000_000_000,
    mentions: [],
    att: [],
    reply: null,
    system: null,
  }) as unknown as P2pMessage

describe('a reader hiding what the rules flag', () => {
  test('reader guards see threads, polls, file-only posts and their actual author kinds', async () => {
    await loadAutomation()
    const conditions = [
      { type: 'has_attachment', at_least: 1 },
      { type: 'has_poll' },
      { type: 'in_thread' },
    ]
    const check = await roomGuards(host(conditions.map(c => ({ ...trap, conditions: [c] }))), 'r1')
    const items = [
      { ...message('file', 'dan', ''), att: [{}] },
      { ...message('poll', 'dan', 'Lunch?'), poll: { poll: { question: 'Lunch?' } } },
      { ...message('reply', 'dan', 'yes'), thread: 'root' },
      message('ordinary', 'dan', 'yes'),
    ] as unknown as P2pMessage[]
    expect([...flaggedIds(true, items, 'c1', 'bob', check)]).toEqual(['file', 'poll', 'reply'])
    const as = (fields: Partial<P2pMessage>) =>
      guardEvent(summary, draftOf({ ...items[0], ...fields }, 'c1'))
    expect(as({ autoId: 'bot' }).author).toEqual({ kind: 'automation', id: 'bot' })
    expect(as({ autoId: 'bot' }).member).toBeUndefined()
    expect(as({ hook: {} as P2pMessage['hook'] }).author).toEqual({ kind: 'webhook' })
    expect(as({ guest: 'g' }).member).toBeUndefined()
  })
  test('hides only with hiding on, never the reader own message', async () => {
    await loadAutomation()
    const check = await roomGuards(host([trap]), 'r1')
    const list = [
      message('m1', 'dan', 'free nitro'),
      message('m2', 'dan', 'hi all'),
      message('m3', 'bob', 'free nitro'),
    ]
    expect([...flaggedIds(false, list, 'c1', 'bob', check)]).toEqual([])
    expect([...flaggedIds(true, list, 'c1', 'bob', check)]).toEqual(['m1'])
    expect([...flaggedIds(true, list, 'c1', 'bob', null)]).toEqual([])
  })

  test('reads a forwarded copy and a poll with the text', async () => {
    await loadAutomation()
    const check = await roomGuards(host([trap]), 'r1')
    const poll = { question: 'Want free nitro?', options: [{ text: 'Yes' }, { text: 'No' }] }
    expect(readOf({ body: 'look', fwd: { body: 'free nitro' } })).toBe('look\nfree nitro')
    expect(readOf({ body: '', poll })).toBe('Want free nitro?\nYes\nNo')
    expect(
      readOf({
        body: 'a',
        fwd: { body: 'b', poll: { question: 'c', options: [{ text: 'd' }, 3] } },
        poll: 7,
      })
    ).toBe('a\nb\nc\nd')
    const list = [
      { ...message('m1', 'dan', ''), fwd: { name: 'Eve', ts: 1, body: 'FREE nitro here' } },
      { ...message('m2', 'dan', ''), poll: { poll } },
      { ...message('m3', 'dan', ''), fwd: { name: 'Eve', ts: 1, body: 'hi all' } },
      { ...message('m4', 'dan', 'Lunch?'), poll: { poll: { question: 'Lunch?', options: [] } } },
    ] as unknown as P2pMessage[]
    expect([...flaggedIds(true, list, 'c1', 'bob', check)]).toEqual(['m1', 'm2'])
  })

  test('a hidden message says so and offers Show', () => {
    const html = renderToStaticMarkup(<RuleHiddenRow onShow={() => {}} />)
    expect(html).toContain(HIDDEN.replace("'", '&#x27;'))
    expect(html).toContain(`>${SHOW}</button>`)
    expect(html).toContain('data-rule-hidden')
  })
})

const action = (kind: ModAction['kind']): ModAction => ({
  aid: kind,
  kind,
  seconds: 600,
  purgeH: 0,
  thenUnban: false,
  reason: '',
})

// An owner's device that records the content it would sign instead of signing it.
const recorder = () => {
  const ops: { t: string; c: Record<string, unknown> }[] = []
  const post = { id: 'm9', room: 'r', layer: 'c', chan: 'c1', sender: 'bridge', type: 'msg' }
  const cx = {
    me: 'own',
    sumOf: () => summary,
    clock: { now: () => 1_700_000_000_000 },
    db: { get: (store: string) => Promise.resolve(store === 'events' ? post : undefined) },
    sync: { redactWaiting: () => {} },
    emit: (_room: string, t: string, build: () => Record<string, unknown>) => {
      ops.push({ t, c: build() })
      return Promise.resolve(`op${ops.length}`)
    },
  } as unknown as ServerCtx
  return { cx, ops }
}

describe('a runner carrying out a guard', () => {
  test("a guest's post is deleted, and no member action acts on a guest", async () => {
    await loadAutomation()
    const guestRun: ModRun = {
      s: summary,
      now: 0,
      author: 'own',
      me: 'own',
      event: {
        kind: 'message_sent',
        at: 1,
        channel: 'c1',
        author: { kind: 'guest' },
        message: 'm9',
      },
      memberRole: 'mem',
      writer: 'bridge',
    }
    expect(nothingFor(guestRun, action('ban'))).toBe(true)
    expect(nothingFor(guestRun, action('block'))).toBe(false)
    expect(mayCarry(guestRun, action('block'))).toBe(true)
    const { cx, ops } = recorder()
    expect(await carryOut(cx, 'r', guestRun, action('ban'), 'd1')).toBe('skipped')
    expect(await carryOut(cx, 'r', guestRun, action('kick'), 'd1')).toBe('skipped')
    expect(ops).toEqual([])
    expect(await carryOut(cx, 'r', guestRun, action('block'), 'd1')).toBe('done')
    expect(ops).toEqual([{ t: 'redact', c: { target: 'm9', ch: 'c1', via: { auto: 'd1' } } }])
  })
})

describe('guards on the net', () => {
  afterEach(() => stopAll())

  test('a guard match is deleted and its writer banned once, by one runner', async () => {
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
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: ROLES | KICK | MESSAGES,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const saved = await p2pAutomations(a.servers, room).create(trap)
    if (!('ok' in saved)) throw new Error('not saved')
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
    await pump(
      clock,
      async () =>
        sees(a, b) &&
        sees(b, a) &&
        (await b.servers.docs.roomDocs(room)).autos.length === 1 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'Alice and Bob see each other and the guard',
      1_000
    )
    const id = await c.servers.messages.send(room, {
      ch: general(c, room),
      body: 'free nitro inside',
    })
    const gone = async (m: Member) => {
      const r = await m.servers.loadChannel(room, general(m, room))
      return !r.messages.some(x => x.id === id)
    }
    const banned = (m: Member) => m.servers.sumOf(room).members[c.node.ik]?.m === 'ban'
    await pump(
      clock,
      async () => banned(a) && banned(b) && (await gone(a)) && (await gone(b)),
      'Cora is banned and her message deleted',
      200
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const runs = ran.filter(r => r.ran.automation === saved.ok.id)
    expect(runs.length).toBe(1)
    expect(runs[0].ran.carried).toEqual([
      { aid: 'b', kind: 'block', carried: 'done' },
      { aid: 'k', kind: 'ban', carried: 'done' },
    ])
  }, 240_000)
})
