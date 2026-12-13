import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import type { Summary } from '../p2p/acl/summary'
import { ROLES } from '../p2p/acl/rules'
import { order } from '../p2p/automation_runner'
import type { EventRecord } from '../p2p/db'
import { autoEvents, type AutomationRan, type Lookup, reportEvent } from '../p2p/server/triggers'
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

// The events a P2P server's automations read, made from the records a device admits, and the
// devices that run them taking turns on the in-memory net.

const rec = (
  id: string,
  type: string,
  sender: string,
  c: Record<string, unknown>,
  extra: Partial<EventRecord> = {}
): EventRecord =>
  ({
    id,
    room: 'r',
    type,
    sender,
    wire: { ev: { t: type }, c },
    depth: 0,
    effTs: 1_700_000_000_000,
    sortKey: id,
    receivedAt: 0,
    seq: 0,
    redacted: false,
    layer: 'c',
    ...extra,
  }) as unknown as EventRecord

const acl = (id: string, type: string, sender: string, c: Record<string, unknown>) =>
  rec(id, type, sender, c, { layer: 'a', aseq: 1 })

const s = {
  rules: 5,
  owners: ['own'],
  roles: { mem: { pos: 1, bits: 0 }, mods: { pos: 2, bits: ROLES } },
  members: {
    own: { m: 'join', perms: 0x7fffffff, roles: [], rank: [9, ''] },
    bob: { m: 'join', perms: 3, roles: ['mem'], rank: [1, ''], joinTs: 1_699_999_000_000 },
    carol: { m: 'join', perms: 1, roles: [], rank: [0, ''] },
  },
  chcats: { c1: { cat: 'k1', sync: false } },
} as unknown as Summary

const msg = rec(
  'm1',
  'msg',
  'bob',
  { ch: 'c1', body: 'hello', mentions: ['carol'], roles: ['mods'], everyone: true },
  { chan: 'c1' }
)
const M1 = 'A'.repeat(43)
const ZZ = `${'B'.repeat(42)}A`
const held: Record<string, EventRecord> = { m1: msg, [M1]: { ...msg, id: M1 } }

const look = (over: Partial<Lookup> = {}): Lookup => ({
  s,
  memberRole: 'mem',
  name: ik => `${ik}!`,
  target: id => Promise.resolve(held[id]),
  reactions: () => Promise.resolve({ '👍': 2 }),
  hidden: () => false,
  ...over,
})

const kinds = async (recs: EventRecord[], l = look()) =>
  (await autoEvents(recs, l)).map(e => e.event.kind)

describe('what records make for automations', () => {
  test('a message: its channel and category, author, text and mentions', async () => {
    const [e] = await autoEvents([msg], look())
    expect(e.key).toBe('message_sent\nm1')
    expect(e.event).toEqual({
      kind: 'message_sent',
      at: 1_700_000_000,
      channel: 'c1',
      category: 'k1',
      member: { name: 'bob', display: 'bob!', roles: ['mem'], bits: 3, joined_at: 1_699_999_000 },
      author: { kind: 'member' },
      message: 'm1',
      content: {
        text: 'hello',
        mentions: ['carol', 'rmods', 'everyone'],
        attachments: 0,
        poll: false,
        reply: false,
        thread: false,
      },
    })
  })

  test('a hidden or redacted message and unknown kinds make nothing', async () => {
    const redacted = { ...msg, id: 'm2', redacted: true }
    const odd = rec('x1', 'sparkle', 'bob', { ch: 'c1' }, { chan: 'c1' })
    const oddAcl = acl('x2', 'role_dance', 'bob', {})
    expect(await kinds([redacted, odd, oddAcl])).toEqual([])
    expect(await kinds([msg], look({ hidden: id => id === 'm1' }))).toEqual([])
  })

  test("a guest's bridge post is a message no member sent; one a member signs for a guest is theirs", async () => {
    const guest = rec('g1', 'msg', 'bridge', { ch: 'c1', body: 'hi', g: 'guest1' }, { chan: 'c1' })
    const [e] = await autoEvents([guest], look({ guest: id => id === 'g1' }))
    expect(e.event.kind).toBe('message_sent')
    expect(e.event.author).toEqual({ kind: 'guest' })
    expect(e.event.member).toBeUndefined()
    expect(e.event.content?.text).toBe('hi')
    const [forged] = await autoEvents([guest], look())
    expect(forged.event.author).toEqual({ kind: 'member' })
    expect(forged.event.member?.name).toBe('bridge')
  })

  test('edits, deletes and purges name the message and who deleted it', async () => {
    const edit = rec('e1', 'edit', 'bob', { target: 'm1', body: 'changed' })
    const notMine = rec('e2', 'edit', 'carol', { target: 'm1', body: 'nope' })
    const redact = rec('d1', 'redact', 'own', { target: 'm1' })
    const purge = rec('p1', 'purge', 'own', { ids: [M1, ZZ] }, { chan: 'c1' })
    const out = await autoEvents([edit, notMine, redact, purge], look())
    expect(out.map(e => [e.event.kind, e.event.message, e.event.by])).toEqual([
      ['message_edited', 'm1', undefined],
      ['message_deleted', 'm1', 'own'],
      ['message_deleted', M1, 'own'],
      ['message_deleted', ZZ, 'own'],
    ])
    expect(out[0].event.content?.text).toBe('changed')
    expect(out.map(e => e.key)).toEqual([
      'message_edited\ne1',
      'message_deleted\nd1',
      `message_deleted\np1\n${M1}`,
      `message_deleted\np1\n${ZZ}`,
    ])
  })

  test('reactions carry the emoji and the counts on the message', async () => {
    const on = rec('r1', 'react', 'carol', { target: 'm1', key: '👍', on: true }, { chan: 'c1' })
    const off = rec('r2', 'react', 'carol', { target: 'm1', key: '👍', on: false }, { chan: 'c1' })
    const out = await autoEvents([on, off], look())
    expect(out.map(e => [e.event.kind, e.event.emoji, e.event.member?.name])).toEqual([
      ['reaction_added', '👍', 'carol'],
      ['reaction_removed', '👍', 'carol'],
    ])
    expect(out[0].event.content).toEqual({ reactions: { '👍': 2 } })
  })

  test('joins, leaves, removals, roles, the Member role and profiles', async () => {
    const recs = [
      acl('a1', 'join', 'carol', { code: 'h' }),
      acl('a2', 'leave', 'carol', {}),
      acl('a3', 'kick', 'own', { to: 'carol' }),
      acl('a4', 'ban', 'own', { to: 'carol' }),
      acl('a5', 'assign', 'own', { to: 'carol', role: 'mem' }),
      acl('a6', 'assign', 'own', { to: 'carol', role: 'mods' }),
      acl('a7', 'revoke', 'own', { to: 'bob', role: 'mem' }),
      acl('a8', 'profile', 'bob', { name: 'Bobby' }),
      { ...acl('a9', 'join', 'dan', {}), aseq: undefined },
    ]
    const out = (await autoEvents(recs, look())).filter(e => e.event.kind !== 'audit_entry')
    expect(
      out.map(e => [
        e.event.kind,
        e.event.member?.name,
        e.event.role,
        e.event.by,
        !!e.event.kicked,
        !!e.event.banned,
      ])
    ).toEqual([
      ['member_joined', 'carol', undefined, undefined, false, false],
      ['member_left', 'carol', undefined, undefined, false, false],
      ['member_left', 'carol', undefined, 'own', true, false],
      ['member_left', 'carol', undefined, 'own', false, true],
      ['member_admitted', 'carol', undefined, 'own', false, false],
      ['role_added', 'carol', 'mods', 'own', false, false],
      ['role_removed', 'bob', 'mem', 'own', false, false],
      ['profile_updated', 'bob', undefined, undefined, false, false],
    ])
    expect(out[0].event.via).toBe('link')
    expect(out[0].event.member?.gate).toBe(1)
    const noOnboarding = await autoEvents([recs[4]], look({ memberRole: null }))
    expect(noOnboarding.map(e => [e.event.kind, e.event.role])).toEqual([
      ['role_added', 'mem'],
      ['audit_entry', undefined],
    ])
  })

  test('the moderation log as audit entries, with the actions hosted servers name', async () => {
    const recs = [
      acl('a1', 'kick', 'own', { to: 'carol' }),
      acl('a2', 'role_create', 'own', { name: 'x', pos: 1, bits: 0 }),
      acl('a3', 'settings', 'own', {}),
      acl('a4', 'join', 'carol', {}),
    ]
    const audit = (await autoEvents(recs, look())).filter(e => e.event.kind === 'audit_entry')
    expect(audit.map(e => [e.event.action, e.event.member?.name])).toEqual([
      ['member.kick', 'carol'],
      ['role.create', undefined],
      ['server.update', undefined],
    ])
  })

  test('a report a moderator took names its reporter and reason', () => {
    const e = reportEvent(look(), 'rep1', 'carol', 'spam', 1_700_000_005_000)
    expect(e).toEqual({
      key: 'report_filed\nrep1',
      event: {
        kind: 'report_filed',
        at: 1_700_000_005,
        member: { name: 'carol', display: 'carol!', roles: [], bits: 1, gate: 1 },
        reason: 'spam',
      },
    })
  })
})

const doc = (trigger: Record<string, unknown>, conditions: unknown[] = []) => ({
  name: 'Watch',
  trigger,
  conditions,
  actions: [{ aid: 'n', type: 'notify', text: 'Noted' }],
})

describe('the runners of a P2P server', () => {
  afterEach(() => stopAll())

  test('of two devices that run automations, only the one whose turn comes first carries out a doc a message fires', async () => {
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
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: ROLES,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const saved = await p2pAutomations(a.servers, room).create(
      doc({ type: 'message_sent' }, [{ type: 'keywords', list: ['spam'] }])
    )
    expect('ok' in saved).toBe(true)
    const sees = (m: Member, other: Member) => m.servers.gossip.online(room).has(other.node.ik)
    await pump(
      clock,
      async () =>
        sees(a, b) &&
        sees(b, a) &&
        (await b.servers.docs.roomDocs(room)).autos.length === 1 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'Alice and Bob see each other and the doc',
      1_000
    )
    const ch = general(c, room)
    await c.servers.messages.send(room, { ch, body: 'hello there' })
    await c.servers.messages.send(room, { ch, body: 'buy spam here' })
    await pump(clock, () => ran.length > 0, 'a device carries it out', 100)
    const id = 'ok' in saved ? saved.ok.id : ''
    const event = `${ran[0].ran.event}\n${id}`
    const [first] = order(event, [a.node.ik, b.node.ik])
    expect(ran.map(r => r.who)).toEqual([first === a.node.ik ? 'alice' : 'bob'])
    expect(ran[0].ran).toMatchObject({
      automation: id,
      carried: [{ aid: 'n', kind: 'notify', carried: 'not_built' }],
    })
    expect(ran[0].ran.verdict.conditions).toEqual([{ type: 'keywords', met: 'yes' }])
  }, 180_000)

  test('a burst of joins fires a join rate doc once a window', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const ran: AutomationRan[] = []
    const a = await makeMember(hub, 'Alice', clock, {
      servers: { automationRan: (_room, r) => void ran.push(r) },
    })
    const room = await a.servers.create('Guild')
    const saved = await p2pAutomations(a.servers, room).create(
      doc({ type: 'join_rate', joins: 2, seconds: 3600 })
    )
    expect('ok' in saved).toBe(true)
    for (const name of ['Cora', 'Dan', 'Erin', 'Finn'])
      await joinWithCode(clock, a, room, await makeMember(hub, name, clock))
    await pump(clock, () => ran.length > 0, 'the join rate fires', 100)
    await clock.advance(30_000)
    expect(ran.map(r => r.event.split('\n')[0])).toEqual(['join_rate'])
    expect(ran[0].verdict.fires).toBe(true)
  }, 180_000)
})
