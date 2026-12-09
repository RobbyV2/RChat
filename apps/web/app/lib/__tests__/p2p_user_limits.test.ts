import { testSession } from './test_account'
import { peerStorage } from '../client/keys'
import { createPeerFixture } from './peer_fixture'
const peerOwner = testSession(home)
const peerApp = createPeerFixture(peerOwner, 'ann')
const { useP2p, startDeps } = peerApp
import { afterEach, beforeAll, describe, expect, test } from 'bun:test'
import { ctxFor } from '../actions/ctx'
import { registerAppActions } from '../actions/index'
import { itemFor } from '../actions/menu'
import { actionsFor, runAction } from '../actions/registry'
import { endpointsFrom, InstanceConnection } from '../instances'
import { home } from './home_instance'
import { autoDefaults, parseAuto, autoChoices } from '../p2p/app'
import { LOCAL, localDefaults, RANGES, type Local } from '../p2p/limits'
import {
  accountLimits,
  applyUser,
  instanceLimits,
  limitChoices,
  limitsFor,
  limitText,
  parseUserLimits,
  readUserLimits,
  runtimeLimits,
  USER_LIMITS,
  userLimitsKey,
  writeUserLimits,
} from '../p2p/user_limits'
const accountStore = peerOwner.store

import { me, memoryStorage } from './fixtures'
import { Hub, ManualClock } from './p2p_net'
import {
  deliver,
  general,
  joinWithCode,
  makeMember,
  pump,
  restart,
  stopMember,
  withLimits,
  type Member,
} from './p2p_server_net'

import type { InstanceInfo } from '../types'
import { RULES_VERSION } from '../p2p/acl/rules'
import { genesisBundle } from '../p2p/acl/binding'
import { b64u, randomBytes } from '../p2p/canonical'
import { blankRoom } from '../p2p/dag'
import { buildEvent2 } from '../p2p/event_v2'
import type { Wire } from '../p2p/event_v1'
import { keyId } from '../p2p/keys'

// The user's Advanced overrides on top of the instance's P2P_LIMITS, and where the result goes.

const MIB = 1024 * 1024
const GIB = 1024 * MIB

Object.assign(globalThis, { localStorage: memoryStorage })

afterEach(() => {
  memoryStorage.clear()
})

describe('user P2P limits', () => {
  test('bad stored overrides fall back', () => {
    for (const raw of [null, '', '{', '[]', '{"v":2}', '{"v":1,"roomBytes":"x"}', 'null', '7'])
      expect(parseUserLimits(raw)).toEqual({ v: 1 })
  })

  test('stored overrides keep their good fields and drop the rest', () =>
    expect(
      parseUserLimits(
        JSON.stringify({
          v: 1,
          roomBytes: 64 * MIB,
          serverBytes: Number.MAX_VALUE * 2,
          totalBytes: null,
          hiddenPauseMs: 60_000,
          sessions: 4,
        })
      )
    ).toEqual({ v: 1, roomBytes: 64 * MIB, hiddenPauseMs: 60_000 }))

  test('user values clamp to the registry', () => {
    const l = applyUser(LOCAL, { v: 1, roomBytes: 1, totalBytes: 1e18 })
    expect(l.dag.roomBytes).toBe(RANGES['dag.roomBytes'][0])
    expect(l.dag.totalBytes).toBe(RANGES['dag.totalBytes'][1])
    expect(l.dag.serverBytes).toBe(LOCAL.dag.serverBytes)
    expect(LOCAL.dag.roomBytes).toBe(200 * MIB)
  })

  test('each field maps to its registry name', () => {
    const l = applyUser(LOCAL, {
      v: 1,
      roomBytes: 64 * MIB,
      serverBytes: 2 * GIB,
      totalBytes: 4 * GIB,
      hiddenPauseMs: 15 * 60_000,
      sfuAt: 3,
      lastN: 4,
    })
    expect([
      l.dag.roomBytes,
      l.dag.serverBytes,
      l.dag.totalBytes,
      l.node.hiddenPauseMs,
      l.voice.sfuAt,
      l.voice.lastN,
    ]).toEqual([64 * MIB, 2 * GIB, 4 * GIB, 15 * 60_000, 3, 4])
    expect(USER_LIMITS).toEqual({
      roomBytes: 'dag.roomBytes',
      serverBytes: 'dag.serverBytes',
      totalBytes: 'dag.totalBytes',
      hiddenPauseMs: 'node.hiddenPauseMs',
      sfuAt: 'voice.sfuAt',
      lastN: 'voice.lastN',
    })
  })

  test('instance values are the local names of P2P_LIMITS', () => {
    expect(
      instanceLimits({
        'local.gossip.perRoom': 4,
        'local.node.backoff.1': 90_000,
        'agreed.devCap': 4,
        'gossip.outTarget': 2,
        'local.sync.horizon': '9',
      })
    ).toEqual({ 'gossip.perRoom': 4, 'node.backoff.1': 90_000 })
    for (const bad of [undefined, null, 7, 'x', [1, 2], true])
      expect(instanceLimits(bad)).toEqual({})
  })

  test('an account takes the instance values, then its own', () => {
    const info = {
      limits: {
        p2p: {
          'local.dag.roomBytes': 512 * MIB,
          'local.dag.totalBytes': 4 * GIB,
          'local.gossip.perRoom': 1e9,
        },
      },
    }
    const l = accountLimits(info, JSON.stringify({ v: 1, roomBytes: 64 * MIB }))
    expect(l.dag.roomBytes).toBe(64 * MIB)
    expect(l.dag.totalBytes).toBe(4 * GIB)
    expect(l.gossip.perRoom).toBe(RANGES['gossip.perRoom'][1])
    expect(accountLimits(null, null)).toEqual(localDefaults())
    expect(accountLimits({ limits: { p2p: 'junk' } }, '{')).toEqual(localDefaults())
  })

  test('an instance that puts a refresh over half its expiry leaves both at their defaults', () => {
    const p2p = {
      'local.gossip.typingMs': 1000,
      'local.session.pingMs': 120_000,
      'local.gossip.presenceMs': 300_000,
      'local.gossip.presenceTtl': 15_000,
      'local.gossip.perRoom': 4,
    }
    const l = accountLimits({ limits: { p2p } }, null)
    expect(l.gossip).toEqual({ ...LOCAL.gossip, perRoom: 4 })
    expect(l.session).toEqual(LOCAL.session)
    const at = accountLimits(
      {
        limits: {
          p2p: { 'local.gossip.typingMs': 6000, 'local.session.pingMs': 30_000 },
        },
      },
      null
    )
    expect([at.gossip.typingRelayMs, at.gossip.typingMs]).toEqual([3000, 6000])
    expect([at.session.pingMs, at.session.deadMs]).toEqual([30_000, 60_000])
  })

  test('an instance that breaks a voice refresh rule leaves voice at its defaults', () => {
    const voice = (p2p: Record<string, number>) => accountLimits({ limits: { p2p } }, null).voice
    const broken = {
      refreshMs: 40_000,
      relayMs: 40_000,
      lostMs: 10_000,
      ttlMs: 30_000,
      gapMs: 10_000,
    }
    for (const [name, v] of Object.entries(broken))
      expect(voice({ [`local.voice.${name}`]: v })).toEqual(LOCAL.voice)
    const edges = {
      refreshMs: 25_000,
      relayMs: 10_000,
      lostMs: 25_000,
      ttlMs: 40_000,
      gapMs: 9999,
    }
    for (const [name, v] of Object.entries(edges))
      expect(voice({ [`local.voice.${name}`]: v })).toEqual({ ...LOCAL.voice, [name]: v })
    const local = (given: Record<string, number>) =>
      Object.fromEntries(Object.entries(given).map(([k, v]) => [`local.voice.${k}`, v]))
    expect(voice(local({ gapMs: 30_000, lostMs: 25_000 }))).toEqual(LOCAL.voice)
    const relayed = { gapMs: 30_000, refreshMs: 5000, relayMs: 30_000, ttlMs: 60_000 }
    expect(voice(local({ ...relayed, lostMs: 35_000 }))).toEqual(LOCAL.voice)
    expect(voice(local({ ...relayed, lostMs: 35_001 }))).toEqual({
      ...LOCAL.voice,
      ...relayed,
      lostMs: 35_001,
    })
    expect(voice(local({ gapMs: 30_000, refreshMs: 5000, ttlMs: 59_999, lostMs: 35_001 }))).toEqual(
      { ...LOCAL.voice, refreshMs: 5000, lostMs: 35_001 }
    )
  })

  test('a fraction for a whole-number limit is not taken, from the instance or the user', () => {
    const info = {
      limits: {
        p2p: {
          'local.bulk.batch': 1.5,
          'local.gossip.perRoom': 4.5,
          'local.dag.totalBytes': 4 * GIB + 0.5,
          'local.share.room': 0.5,
        },
      },
    }
    const l = accountLimits(info, JSON.stringify({ v: 1, roomBytes: 64 * MIB + 0.5 }))
    expect(l.bulk.batch).toBe(LOCAL.bulk.batch)
    expect(l.gossip.perRoom).toBe(LOCAL.gossip.perRoom)
    expect(l.dag.totalBytes).toBe(LOCAL.dag.totalBytes)
    expect(l.share.room).toBe(0.5)
    expect(l.dag.roomBytes).toBe(LOCAL.dag.roomBytes)
    expect(applyUser(LOCAL, { v: 1, hiddenPauseMs: 90_000.5 }).node.hiddenPauseMs).toBe(
      LOCAL.node.hiddenPauseMs
    )
    writeUserLimits('ann', { v: 1, roomBytes: 64 * MIB + 0.5, totalBytes: 4 * GIB }, home)
    expect(readUserLimits('ann', home)).toEqual({ v: 1, totalBytes: 4 * GIB })
  })

  test('main retains its stored key while extra identities use their own overrides', () => {
    const conn = new InstanceConnection(endpointsFrom('https://two.example', null))
    memoryStorage.setItem(
      peerStorage(conn, 'ann').scoped(userLimitsKey('ann')),
      JSON.stringify({ v: 1, roomBytes: 64 * MIB })
    )
    writeUserLimits('ann', { v: 1, roomBytes: GIB }, conn, 'work')
    expect(limitsFor('ann', conn).dag.roomBytes).toBe(64 * MIB)
    expect(limitsFor('ann', conn, 'work').dag.roomBytes).toBe(GIB)
    expect(readUserLimits('ann', home, 'work')).toEqual({ v: 1 })
    writeUserLimits('ann', { v: 1 }, conn, 'work')
    expect(readUserLimits('ann', conn, 'work')).toEqual({ v: 1 })
    expect(readUserLimits('ann', conn)).toEqual({ v: 1, roomBytes: 64 * MIB })
  })

  test('overrides are kept per account and only when they differ', () => {
    writeUserLimits(
      'ann',
      { v: 1, roomBytes: 64 * MIB, hiddenPauseMs: LOCAL.node.hiddenPauseMs },
      home
    )
    expect(readUserLimits('ann', home)).toEqual({ v: 1, roomBytes: 64 * MIB })
    expect(readUserLimits('bob', home)).toEqual({ v: 1 })
    expect(
      JSON.parse(localStorage.getItem(peerStorage(home, 'ann').scoped(userLimitsKey('ann'))) ?? '')
    ).toEqual({
      v: 1,
      roomBytes: 64 * MIB,
    })
    writeUserLimits('ann', { v: 1 }, home)
    expect(localStorage.getItem(peerStorage(home, 'ann').scoped(userLimitsKey('ann')))).toBeNull()
    localStorage.setItem(
      peerStorage(home, 'ann').scoped(userLimitsKey('ann')),
      '{"v":1,"roomBytes":'
    )
    expect(readUserLimits('ann', home)).toEqual({ v: 1 })
  })

  test('choices stay inside the range and include the default and the current value', () => {
    for (const field of Object.keys(USER_LIMITS) as (keyof typeof USER_LIMITS)[]) {
      const [lo, hi] = RANGES[USER_LIMITS[field]]
      const list = limitChoices(field, lo + 1, hi)
      expect(list.every(v => lo <= v && v <= hi)).toBe(true)
      expect(list).toContain(lo + 1)
      expect(list).toContain(hi)
      expect([...list].sort((a, b) => a - b)).toEqual(list)
      expect(new Set(list).size).toBe(list.length)
      expect(list.length).toBeGreaterThanOrEqual(4)
    }
  })

  test('choices read as sizes and durations', () => {
    expect(limitText('roomBytes', 200 * MIB)).toBe('200.0 MB')
    expect(limitText('totalBytes', GIB)).toBe('1.00 GB')
    expect(limitText('hiddenPauseMs', 60_000)).toBe('1 minute')
    expect(limitText('hiddenPauseMs', 15 * 60_000)).toBe('15 minutes')
    expect(limitText('hiddenPauseMs', 4 * 60 * 60_000)).toBe('4 hours')
    expect(limitText('hiddenPauseMs', 90_000)).toBe('90 seconds')
  })

  test('P2P server auto-download defaults to 10 MB', () => {
    expect(parseAuto(null).server).toBe(10 * MIB)
    expect(autoDefaults().server).toBe(10 * MIB)
    expect(LOCAL.files.autoServer).toBe(10 * MIB)
  })

  test('auto-download choices include the resolved default', () => {
    const l = localDefaults({ 'files.autoServer': 3 * MIB, 'files.autoDm': 7 * MIB })
    expect(parseAuto(null, l)).toEqual({ dm: 7 * MIB, server: 3 * MIB, daily: LOCAL.dm.autoDaily })
    expect(autoChoices(l).server).toEqual([0, MIB, 3 * MIB, 5 * MIB, 10 * MIB])
    expect(autoChoices(l).dm).toContain(7 * MIB)
    expect(parseAuto(JSON.stringify({ v: 1, dm: 0, server: 3 * MIB }), l).server).toBe(3 * MIB)
    expect(parseAuto(JSON.stringify({ v: 1, server: 3 * MIB })).server).toBe(10 * MIB)
  })
})

describe('P2P limits actions', () => {
  beforeAll(registerAppActions)
  const ctx = () => ctxFor(accountStore.getState(), { kind: 'none' }, 'menu', peerOwner, peerApp)
  const ids = () => actionsFor(ctx(), 'p2p').map(a => a.id)
  test('open the settings, and reset only when something was changed', async () => {
    accountStore.setState({ me: me('ann'), guest: false, activeDialog: null })
    useP2p.setState({ account: 'ann', enabled: false })
    expect(ids()).toEqual([])
    useP2p.setState({ enabled: true })
    expect(ids()).toEqual(['p2p_limits'])
    expect(itemFor('p2p_limits', ctx())?.label).toBe('P2P storage settings')
    await runAction('p2p_limits', ctx())
    expect(accountStore.getState().activeDialog).toEqual({
      kind: 'settings',
      section: 'p2p',
      focus: 'p2p_limits',
    })
    writeUserLimits('ann', { v: 1, totalBytes: 4 * GIB }, home)
    expect(ids()).toEqual(['p2p_limits', 'p2p_limits_reset'])
    expect(itemFor('p2p_limits_reset', ctx())?.label).toBe('Reset P2P limits')
    await runAction('p2p_limits_reset', ctx())
    expect(readUserLimits('ann', home)).toEqual({ v: 1 })
    expect(ids()).toEqual(['p2p_limits'])
    accountStore.setState({ me: null, guest: true })
    expect(ids()).toEqual([])
    useP2p.setState({ account: null, enabled: false })
  })
})

describe('the P2P runtime', () => {
  test('instance values reach the runtime', async () => {
    const info = {
      limits: { p2p: { 'local.gossip.perRoom': 4, 'local.node.hiddenPauseMs': 2 * 60_000 } },
    }
    const rt = runtimeLimits(accountLimits(info, JSON.stringify({ v: 1, roomBytes: 64 * MIB })))
    const clock = new ManualClock()
    const hub = new Hub()
    const names = ['Alice', 'Bob', 'Carol', 'Dave', 'Erin', 'Fay']
    const members: Member[] = []
    for (const name of names)
      members.push(
        await makeMember(hub, name, clock, { node: rt.node, dms: rt.dms, servers: rt.servers })
      )
    const [a, ...rest] = members
    expect(a.node.limits.hiddenPauseMs).toBe(2 * 60_000)
    expect(a.servers.gossip.limits.perRoom).toBe(4)
    expect(a.dms.sync.limits.horizon).toBe(LOCAL.sync.horizon)
    const room = await a.servers.create('Budget')
    for (const m of rest) await joinWithCode(clock, a, room, m)
    // Everyone has joined: links settle within the budget, and someone uses all of it.
    const end = clock.now() + 2 * 60_000
    let most = 0
    await pump(
      clock,
      () => {
        for (const m of members) {
          const n = m.servers.sync.linksOf(room).length
          expect(n).toBeLessThanOrEqual(4)
          most = Math.max(most, n)
        }
        return clock.now() >= end
      },
      'the links',
      5_000,
      60_000
    )
    expect(most).toBe(4)
  }, 120_000)

  test('P2P starts with the instance values and the account overrides', () => {
    const was = home.info
    const p2p = { 'local.gossip.perRoom': 4 }
    home.info = { ...was, limits: { ...was?.limits, p2p } } as InstanceInfo
    try {
      writeUserLimits('ann', { v: 1, roomBytes: 64 * MIB, hiddenPauseMs: 60_000 }, home)
      const d = startDeps('ann')
      expect(d.limits.gossip.perRoom).toBe(4)
      expect(d.servers.local.gossip.perRoom).toBe(4)
      expect([d.dms.local.dag.roomBytes, d.servers.local.dag.roomBytes]).toEqual([
        64 * MIB,
        64 * MIB,
      ])
      expect([d.dms.local.dag.totalBytes, d.servers.local.dag.serverBytes]).toEqual([
        LOCAL.dag.totalBytes,
        LOCAL.dag.serverBytes,
      ])
      expect(d.node.limits.hiddenPauseMs).toBe(60_000)
      expect(d.node.session).toEqual(LOCAL.session)
      expect(d.dms.local.sync).toEqual(LOCAL.sync)
      expect(d.node.host).toBe(home.host)
      expect(startDeps('bob').dms.local.dag.roomBytes).toBe(LOCAL.dag.roomBytes)
    } finally {
      home.info = was
    }
  })

  test('a server marked full is not full after a start with a higher limit', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Budget')
    const fill = () =>
      a.store.updateRoom(room, cur => (cur ? { ...cur, full: true, fullWhy: 'bytes' } : null))
    await fill()
    // Content that fits is stored, and the room isn't full any more.
    await a.servers.messages.send(room, { ch: general(a, room), body: 'hi' })
    expect((await a.store.room(room))?.full).toBe(false)
    const bytes = (await a.store.room(room))!.bytes!
    await fill()
    let m = a
    for (const [roomBytes, full] of [
      [bytes, true],
      [10 * bytes, false],
    ] as const) {
      stopMember(m)
      m.store.close()
      m = await makeMember(hub, 'Alice', clock, { db: m.db, servers: { roomBytes } })
      expect(m.servers.views.view(room)?.full).toBe(full)
      expect((await m.store.room(room))?.full).toBe(full)
    }
  }, 60_000)

  test('a full server of unknown rules stays full after a start', async () => {
    const clock = new ManualClock()
    const hub = new Hub()
    const unknown = (n: number) => (l: Local) => {
      l.dag.unknownEvents = n
    }
    const a = await withLimits(unknown(3), () => makeMember(hub, 'Alice', clock))
    const author = a.node.author()!
    const dk = keyId(author.dk.pk)
    const bare = {
      rules: RULES_VERSION + 1,
      nonce: b64u(randomBytes(16)),
      owners: [{ ik: a.node.ik, dk }],
    }
    const g = buildEvent2(
      author,
      null,
      'genesis',
      'a',
      { ...bare, owners: [genesisBundle(author.ik, dk, bare)] },
      { seq: 0 },
      clock.now(),
      RULES_VERSION
    )
    const room = g.id
    await (a.servers as unknown as { putRoom: (r: unknown) => Promise<void> }).putRoom({
      ...blankRoom(room, '', 0),
      kind: 'server',
      name: 'Future',
    })
    const kick = (i: number) =>
      buildEvent2(author, room, 'kick', 'a', { to: i }, { seq: i, ap: [room] }, 1, RULES_VERSION)
        .wire as unknown as Wire
    const out: string[] = []
    for (const w of [g.wire as unknown as Wire, kick(1), kick(2), kick(3)])
      out.push(await deliver(a, room, w, clock.now()))
    expect(out).toEqual(['new', 'new', 'new', 'full'])
    stopMember(a)
    let m = await withLimits(unknown(3), () => restart(hub, a, clock))
    expect((await m.store.room(room))?.full).toBe(true)
    expect(m.servers.views.view(room)?.full).toBe(true)
    expect(await deliver(m, room, kick(3), clock.now())).toBe('full')
    // It is judged by what this build stores of such a server.
    stopMember(m)
    m = await withLimits(unknown(10), () => restart(hub, m, clock))
    expect((await m.store.room(room))?.full).toBe(false)
    expect(m.servers.views.view(room)?.full).toBe(false)
    expect(await deliver(m, room, kick(3), clock.now())).toBe('new')
  }, 60_000)
})
