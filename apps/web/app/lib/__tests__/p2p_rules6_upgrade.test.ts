import { afterEach, describe, expect, test } from 'bun:test'
import { genesisBundle } from '../p2p/acl/binding'
import {
  carriedBits,
  carriedRule,
  contentLack,
  everyoneBits,
  hookManagerBits,
  knownRules,
  P,
  readsHistory,
  RULES_ADMINS,
  RULES_NEXT,
  RULES_VERSION,
  rulesOf,
} from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import { b64u, randomBytes } from '../p2p/canonical'
import { blankRoom } from '../p2p/dag'
import type { RoomRecord } from '../p2p/db'
import { buildEvent2, type WireV2 } from '../p2p/event_v2'
import { keyId } from '../p2p/keys'
import { CARRY_MEMBER_REGISTERS } from '../p2p/server/transfer'
import {
  can,
  chanFactsOf,
  historyOf,
  managesAutomationsIn,
  managesReports,
  outranks,
} from '../p2p/state'
import { upgradeChanges, upgradeOffered } from '../p2p_upgrade'
import { p2pAutomations, p2pOnboarding } from '../automation_source'
import { carriedOnboarding } from '../p2p/server/transfer'
import { bit, toWire } from '../perms'
import { loadPerms, wasmBuild } from './helpers/perms'
import { loadAutomation } from './helpers/automation'
import {
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
  type Member,
} from './p2p_server_net'

afterEach(stopAll)

const sumOf = (m: Member, room: string) =>
  (m.servers as unknown as { sumOf: (room: string) => Summary }).sumOf(room)

const wire6 = (...names: string[]) =>
  toWire(
    names.map(bit).reduce((a, b) => a | b, 0n),
    RULES_ADMINS
  )
const POLLS = () => wire6('CreatePolls')
const HISTORY = () => wire6('ReadHistory')
const REPORTS = () => wire6('ManageReports')
const HOOKS = () => wire6('ManageWebhooks')
const AUTOMATIONS = () => wire6('ManageAutomations')

describe('rules 6', () => {
  test('are the current rules, and rooms of rules 2, 4 and 5 are read', async () => {
    await loadPerms(wasmBuild)
    expect(RULES_VERSION).toBe(6)
    expect([2, 3, 4, 5, 6, 7].map(knownRules)).toEqual([true, false, true, true, true, false])
    expect([5, 7, undefined].map(rulesOf)).toEqual([5, 6, 6])
    expect([2, 4, 5, 6].map(upgradeOffered)).toEqual([true, true, true, false])
    expect(upgradeChanges(5)).toHaveLength(6)
    expect(upgradeChanges(4).slice(-6)).toEqual(upgradeChanges(5))
    expect(upgradeChanges(5).at(-1)).toContain('Quantum-safe')
    expect(upgradeChanges(6)).toEqual([])
  })

  test('a new server lets everyone make polls and read history', async () => {
    await loadPerms(wasmBuild)
    const every = everyoneBits()
    expect(every & POLLS()).toBe(POLLS())
    expect(every & HISTORY()).toBe(HISTORY())
  })

  test('an upgrade from rules 5 gives what stood in for the new permissions', async () => {
    await loadPerms(wasmBuild)
    const got = (bits: number, everyone = false) => carriedBits(bits, everyone, RULES_NEXT)
    expect(got(0, true)).toBe((POLLS() | HISTORY()) >>> 0)
    expect(got(P.Kick)).toBe((P.Kick | REPORTS()) >>> 0)
    expect(got(P.Ban)).toBe((P.Ban | REPORTS()) >>> 0)
    expect(got(P.ManageMessages)).toBe((P.ManageMessages | REPORTS()) >>> 0)
    expect(got(P.ManageServer)).toBe((P.ManageServer | HOOKS() | AUTOMATIONS()) >>> 0)
    expect(got(P.SendMessages | P.Invite)).toBe(P.SendMessages | P.Invite)
    expect(carriedBits(P.Kick, false, RULES_VERSION)).toBe(P.Kick)
    expect(carriedRule({ allow: P.SendMessages, deny: P.ViewChannel }, RULES_NEXT)).toEqual({
      allow: (P.SendMessages | POLLS()) >>> 0,
      deny: P.ViewChannel,
    })
    const rule = { allow: P.SendMessages, deny: 0 }
    expect(carriedRule(rule, RULES_VERSION)).toBe(rule)
    // From rules 4, both upgrades' grants.
    expect(carriedBits(P.Kick, false, 4) & REPORTS()).toBe(REPORTS())
  })

  test('an admin is carried while they are one, into a copy that has admins', () => {
    const entry = CARRY_MEMBER_REGISTERS.find(r => r.type === 'admin')!
    const was = {
      members: [],
      bans: [],
      holds: {},
      roles: {},
      channels: {},
      settings: null,
      admins: { b: { bits: P.Kick, adm: true } },
    }
    const at = (rules: number, admin?: object) =>
      ({ rules, members: { b: { m: 'join', ...(admin ? { admin } : {}) } } }) as unknown as Summary
    const now = at(6, { bits: P.Kick, adm: true })
    expect(entry.content(was, 'b', now, at(6), 0)).toEqual({
      to: 'b',
      on: true,
      bits: P.Kick,
      adm: true,
    })
    expect(entry.content(was, 'b', at(6), at(6), 0)).toBeNull()
    expect(entry.content(was, 'b', now, at(5), 0)).toBeNull()
    expect(entry.content(was, 'c', now, at(6), 0)).toBeNull()
    expect(entry.has(now, 'b')).toBe(true)
  })
})

// A rules-5 room `a` owns, as an app of that version made it.
const rules5Room = async (a: Member, clock: ManualClock) => {
  const author = a.node.author()!
  const dk = keyId(author.dk.pk)
  const bare = {
    rules: RULES_NEXT,
    nonce: b64u(randomBytes(16)),
    owners: [{ ik: a.node.ik, dk }],
    everyone_bits: (everyoneBits() & ~(POLLS() | HISTORY())) >>> 0,
    name: 'Club',
  }
  const { id: room, wire } = buildEvent2(
    author,
    null,
    'genesis',
    'a',
    { ...bare, owners: [genesisBundle(author.ik, dk, bare)] },
    { seq: 0 },
    clock.now(),
    RULES_VERSION
  )
  const inner = a.servers as unknown as {
    putRoom(r: RoomRecord): Promise<void>
    take(r: string, id: string, w: WireV2, now: number): Promise<{ status: string }>
  }
  await inner.putRoom({
    ...blankRoom(room, '', clock.now()),
    kind: 'server',
    name: 'Club',
    chans: {},
    since: clock.now(),
  })
  expect((await inner.take(room, room, wire as WireV2, clock.now())).status).toBe('new')
  return room
}

const POLL = { question: 'Lunch?', kind: 'yes_no', show_results: 'always' } as const
const att = [{ h: 'A'.repeat(43), size: 1, blocks: 1, name: 'a.txt', mime: 'text/plain' }]

// What `ik` may do in channel `ch` and in the room, as the room's rules decide it.
const abilities = (s: Summary, ik: string, ch: string) => {
  const F = chanFactsOf(s)
  const ok = (t: string, c: Record<string, unknown>) => contentLack(F, ik, ch, t, c) === null
  return {
    send: ok('msg', { body: 'hi' }),
    poll: ok('msg', { body: 'Lunch?', poll: POLL }),
    files: ok('msg', { body: '', att }),
    react: ok('react', { target: 't', key: 'x', on: true }),
    pin: ok('pin', { target: 't', on: true }),
    history: readsHistory(F, ik, ch, historyOf(s) === 'joined'),
    reports: managesReports(s, ik),
    hooks: s.owners.includes(ik) || can(s, ik, hookManagerBits(s.rules)),
    automations: managesAutomationsIn(s, ik),
  }
}

describe('a rules-5 room upgraded to rules 6', () => {
  test('keeps its members, roles, channel rules, registers, polls and webhooks, and what everyone may do, until someone changes it', async () => {
    await loadPerms(wasmBuild)
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const d = await makeMember(hub, 'Dan', clock)
    const room = await rules5Room(a, clock)
    const main = await a.servers.addChannel(room, 'general')
    for (const m of [b, c, d]) await joinWithCode(clock, a, room, m)
    expect(sumOf(a, room).rules).toBe(RULES_NEXT)
    expect(a.servers.views.view(room)?.rules).toBe(RULES_NEXT)

    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: P.Kick | P.ManageMessages,
    })
    const managers = await a.servers.roles.createRole(room, {
      name: 'Managers',
      color: null,
      bits: P.ManageServer,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    await a.servers.roles.assignRole(room, c.node.ik, managers)
    const quiet = await a.servers.addChannel(room, 'quiet')
    await a.servers.setOverwrite(room, quiet, 'r:everyone', 0, P.SendMessages)
    await a.servers.setOverwrite(room, quiet, `r:${mods}`, P.SendMessages, 0)
    const staff = await a.servers.addChannel(room, 'staff', { restrictView: true })
    await a.servers.setOverwrite(room, staff, `r:${managers}`, P.ViewChannel, 0)
    await a.servers.setOverwrite(room, staff, `u:${d.node.ik}`, 0, P.SendMessages)
    await a.servers.emitter.setHistory(room, 'joined')
    await a.servers.emitter.setAbout(room, { text: 'A club' })
    await a.servers.emitter.setColors(room, { banner: '#336699', name: null })
    await a.servers.storage.setProfileMode(room, 'no_names')
    await a.servers.emitter.setJoinMode(room, 'name')
    await a.servers.emitter.setJoinsPause(room, { until: null })
    await a.servers.emitter.setFileKeep(room, 86_400)
    const cat = await a.servers.categories.createCategory(room, 'Talk')
    const lounge = await a.servers.addChannelIn(room, 'lounge', cat)
    const hook = await a.servers.hooks.createHook(room, { name: 'Deploys', ch: main })
    const poll = await c.servers.messages.send(room, { ch: main, body: 'Lunch?', poll: POLL })
    await pump(
      clock,
      async () =>
        (await d.servers.loadChannel(room, main)).messages.some(x => x.id === poll && !!x.poll),
      'Dan has the poll'
    )
    await pump(clock, () => Object.keys(sumOf(d, room).hooks).length === 1, 'Dan has it all')

    const old = sumOf(a, room)
    const chans = [main, quiet, staff, lounge]
    const people = [a, b, c, d].map(m => m.node.ik)
    const before = people.map(ik => chans.map(ch => abilities(old, ik, ch)))
    const ranks = people.map(x => people.map(y => outranks(old, x, y)))

    await a.servers.transfer.transfer(room, a.node.ik)
    await pump(clock, () => !!a.servers.views.view(room)?.next, 'new copy')
    const next = a.servers.views.view(room)!.next!
    await pump(
      clock,
      () =>
        [b, c, d].every(m => m.servers.myMembership(next) === 'join') &&
        a.servers.views.view(next)?.carry === null &&
        Object.keys(sumOf(d, next).hooks).length === 1,
      'everyone in the new copy',
      1_000,
      240_000
    )
    const now = sumOf(a, next)
    expect(now.rules).toBe(RULES_VERSION)
    // Owners read every channel's history under rules 6; nobody else gains or loses anything.
    const owner = before[0].map(x => ({ ...x, history: true }))
    expect(people.map(ik => chans.map(ch => abilities(now, ik, ch)))).toEqual([
      owner,
      ...before.slice(1),
    ])
    expect(people.map(x => people.map(y => outranks(now, x, y)))).toEqual(ranks)

    // Every register is there.
    const seen = sumOf(d, next)
    for (const key of [
      'about',
      'colors',
      'profiles',
      'joinMode',
      'joins',
      'files',
      'hooks',
      'categories',
    ] as const)
      expect([key, seen[key]]).toEqual([key, old[key]])
    expect(seen.chcats[lounge]?.cat).toBe(cat)
    expect(seen.hooks[hook]?.name).toBe('Deploys')
    expect(historyOf(seen)).toBe('joined')

    // The old copy keeps its poll for everyone.
    const kept = await d.servers.loadChannel(room, main)
    expect(kept.messages.find(x => x.id === poll)?.poll?.poll?.kind).toBe('yes_no')

    // A change after the upgrade is what changes what people may do.
    expect(abilities(seen, d.node.ik, main).poll).toBe(true)
    await a.servers.roles.setRoleBit(next, 'everyone', POLLS(), false)
    await pump(clock, () => !abilities(sumOf(d, next), d.node.ik, main).poll, 'polls are off')
    expect(abilities(sumOf(d, next), d.node.ik, main).send).toBe(true)
  }, 600_000)
})

describe('onboarding at an upgrade', () => {
  test('names the carried roles, and drops a role that was not carried', () => {
    const body = {
      enabled: true,
      member_role: 'm1',
      may_give: ['a1', 'gone'],
      items: [{ id: 'why', options: [{ id: 'art', roles: ['a1', 'gone'] }, 'odd'] }],
    }
    expect(carriedOnboarding(body, { m1: 'M2', a1: 'A2' })).toEqual({
      enabled: true,
      member_role: 'M2',
      may_give: ['A2'],
      items: [{ id: 'why', options: [{ id: 'art', roles: ['A2'] }, 'odd'] }],
    })
    expect(carriedOnboarding({ member_role: 'gone' }, {})).toEqual({})
  })

  test('a rules-5 room keeps its onboarding in the new copy', async () => {
    await loadPerms(wasmBuild)
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await rules5Room(a, clock)
    await a.servers.addChannel(room, 'general')
    await joinWithCode(clock, a, room, b)
    const members = await a.servers.roles.createRole(room, { name: 'Member', color: null, bits: 0 })
    const artists = await a.servers.roles.createRole(room, {
      name: 'Artists',
      color: null,
      bits: 0,
    })
    const saved = await p2pOnboarding(a.servers, room).save({
      enabled: true,
      member_role: members,
      rules: { intro: 'Read these', items: [{ id: 'kind', text: 'Be kind' }] },
      questions: [
        {
          id: 'why',
          title: 'Why are you here?',
          kind: 'single',
          required: true,
          when: 'before',
          options: [{ id: 'art', label: 'Art', roles: [artists] }],
        },
      ],
      welcome: { message: 'Hello' },
    })
    expect('ok' in saved).toBe(true)
    await a.servers.transfer.transfer(room, a.node.ik)
    await pump(clock, () => !!a.servers.views.view(room)?.next, 'new copy')
    const next = a.servers.views.view(room)!.next!
    await pump(
      clock,
      () => b.servers.myMembership(next) === 'join' && a.servers.views.view(next)?.carry === null,
      'Bob in the new copy and the carry done',
      1_000,
      240_000
    )
    const roleOf = (name: string) =>
      Object.entries(sumOf(a, next).roles).find(([, r]) => r.name === name)?.[0]
    const theirs = p2pOnboarding(b.servers, next)
    await pump(
      clock,
      async () => (await theirs.load()).config.welcome?.message === 'Hello',
      'Bob reads the carried onboarding',
      1_000,
      120_000
    )
    const got = (await theirs.load()).config
    expect(got.enabled).toBe(true)
    expect(got.member_role).toBe(roleOf('Member'))
    expect(got.rules).toMatchObject({ version: 1, items: [{ id: 'kind', text: 'Be kind' }] })
    expect(got.questions?.[0]?.options?.[0]?.roles).toEqual([roleOf('Artists') ?? 'none'])
    expect((await theirs.load()).savedBy).toEqual([a.node.ik])
  }, 600_000)
})

describe('automations at an upgrade', () => {
  test('a rules-5 room keeps its automations with the new role ids, and its pause', async () => {
    await loadPerms(wasmBuild)
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await rules5Room(a, clock)
    const main = await a.servers.addChannel(room, 'general')
    await joinWithCode(clock, a, room, b)
    const artists = await a.servers.roles.createRole(room, {
      name: 'Artists',
      color: null,
      bits: 0,
    })
    const members = await a.servers.roles.createRole(room, { name: 'Member', color: null, bits: 0 })
    const source = p2pAutomations(a.servers, room)
    const saved = await source.create({
      name: 'Artists',
      trigger: { type: 'member_admitted' },
      conditions: [{ type: 'lacks_role', roles: [members] }],
      actions: [
        { aid: 'a', type: 'add_role', role: artists },
        { aid: 'b', type: 'send_message', channel: { channel: main }, text: 'Welcome' },
      ],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await source.setPaused(true)
    await a.servers.transfer.transfer(room, a.node.ik)
    await pump(clock, () => !!a.servers.views.view(room)?.next, 'new copy')
    const next = a.servers.views.view(room)!.next!
    await pump(
      clock,
      () => b.servers.myMembership(next) === 'join' && a.servers.views.view(next)?.carry === null,
      'Bob in the new copy and the carry done',
      1_000,
      240_000
    )
    const roleOf = (name: string) =>
      Object.entries(sumOf(a, next).roles).find(([, r]) => r.name === name)?.[0]
    const theirs = p2pAutomations(b.servers, next)
    await pump(
      clock,
      async () => (await theirs.list()).automations.length === 1,
      'Bob reads the carried automation',
      1_000,
      120_000
    )
    const [got] = (await theirs.list()).automations
    expect(got.id).toBe(saved.ok.id)
    expect(got.owner).toBe(a.node.ik)
    expect(got.body.conditions).toMatchObject([{ type: 'lacks_role', roles: [roleOf('Member')] }])
    expect(got.body.actions).toMatchObject([
      { aid: 'a', type: 'add_role', role: roleOf('Artists') },
      { aid: 'b', type: 'send_message', channel: { channel: main }, text: 'Welcome' },
    ])
    expect(roleOf('Artists')).not.toBe(artists)
    expect(await theirs.paused()).toBe(true)
  }, 600_000)
})
