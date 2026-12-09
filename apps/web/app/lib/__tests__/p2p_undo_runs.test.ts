import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS, setRunsHere } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { assignBit, CHANNELS, KICK, P, ROLES, SEND, SERVER } from '../p2p/acl/rules'
import type { Summary } from '../p2p/acl/summary'
import type { EventRecord } from '../p2p/db'
import type { ServerCtx } from '../p2p/server/context'
import { owedIn, mayUndo, restored, type Timed } from '../p2p/server/undo_runs'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  restart,
  stopAll,
  stopMember,
  type Member,
} from './p2p_server_net'

// The undo of the timed changes P2P runners make: which are still owed, who may sign them, and
// the runners taking turns on them when they end.

const CH = 'AAAAAAAAAAA'
const via = (until: number, was = 0) => ({ auto: 'd1', until, was })

let seq = 0
const rec = (type: string, c: Record<string, unknown>): EventRecord =>
  ({ id: `e${++seq}`, type, aseq: seq, wire: { ev: { t: type }, c } }) as unknown as EventRecord

// A device whose room holds `recs`.
const holding = (recs: EventRecord[]) =>
  ({
    db: {
      getAllFromIndex: (_s: string, _i: string, range: IDBKeyRange) =>
        Promise.resolve(recs.filter(r => r.type === (range.lower as string[])[1])),
    },
  }) as unknown as ServerCtx

const owed = async (recs: EventRecord[]) => (await owedIn(holding(recs), 'r')).map(t => t.op)

describe('what is owed its undo', () => {
  test('a timed change is owed until any later change of the same object', async () => {
    await loadAutomation()
    seq = 0
    const lock = rec('chperm', { ch: CH, subj: 'r:everyone', allow: 0, deny: SEND, via: via(5) })
    const role = rec('assign', { to: 'dan', role: 'fans', via: via(5) })
    const slow = rec('channel', { id: CH, name: 'general', slow: 30, via: via(5, 4) })
    const ban = rec('ban', { to: 'eve', via: via(5) })
    expect(await owed([lock, role, slow, ban])).toEqual(['e1', 'e2', 'e3', 'e4'])
    const renamed = rec('channel', { id: CH, name: 'quiet', slow: 30 })
    const other = rec('assign', { to: 'cora', role: 'fans' })
    expect(await owed([lock, role, slow, ban, renamed, other])).toEqual(['e1', 'e2', 'e3', 'e4'])
    const relock = rec('chperm', { ch: CH, subj: 'r:everyone', allow: 0, deny: SEND })
    const given = rec('assign', { to: 'dan', role: 'fans' })
    const slower = rec('channel', { id: CH, name: 'quiet', slow: 60 })
    const banned = rec('ban', { to: 'eve' })
    expect(await owed([lock, role, slow, ban, relock])).toEqual(['e2', 'e3', 'e4'])
    expect(await owed([lock, role, slow, ban, given, slower, banned])).toEqual(['e1'])
    const forged = rec('assign', { to: 'dan', role: 'fans', via: { auto: 'd1' } })
    expect(await owed([role, forged])).toEqual([])
    const unreadable = rec('ban', { to: 'eve', via: { auto: 'd1', until: 'soon' } })
    expect(await owed([unreadable])).toEqual([])
  })

  test('the undo is signed within its signer’s own rights, and seen once it is so', async () => {
    await loadAutomation()
    const s = {
      rules: 6,
      owners: ['own'],
      roles: { fans: { pos: 1, bits: 0 }, top: { pos: 8, bits: 0 } },
      members: {
        own: { m: 'join', perms: 0x7fffffff, roles: [], rank: [9, ''] },
        bob: { m: 'join', perms: CHANNELS | P.ViewChannel, roles: [], rank: [5, ''] },
        dan: { m: 'join', perms: 0, roles: ['fans'], rank: [1, 'fans'] },
        eve: { m: 'ban', perms: 0, roles: [], rank: [-1, ''] },
      },
      channels: { [CH]: { name: 'general', kind: 'text', pos: 0, slow: 30 } },
      overwrites: { [CH]: { 'r:everyone': { allow: 0, deny: SEND } } },
      everyone: P.ViewChannel | P.SendMessages,
    } as unknown as Summary
    const t = (undo: Timed['undo']): Timed => ({ op: 'e1', doc: 'd1', until: 0, undo })
    const lock = t({ kind: 'lock', ch: CH })
    const role = t({ kind: 'role', to: 'dan', role: 'fans' })
    const ban = t({ kind: 'ban', to: 'eve' })
    expect(mayUndo(s, 'bob', lock)).toBe(true)
    expect(mayUndo(s, 'bob', role)).toBe(false)
    expect(mayUndo(s, 'bob', ban)).toBe(false)
    expect(mayUndo(s, 'own', role)).toBe(true)
    expect(mayUndo(s, 'own', ban)).toBe(true)
    expect(mayUndo(s, 'dan', lock)).toBe(false)
    expect(restored(s, lock)).toBe(false)
    expect(restored(s, t({ kind: 'slow', ch: CH, was: 30 }))).toBe(true)
    expect(restored(s, role)).toBe(false)
    expect(restored(s, t({ kind: 'role', to: 'dan', role: 'top' }))).toBe(true)
    expect(restored(s, ban)).toBe(false)
  })
})

const lockdown = (role: string) => ({
  name: 'Lockdown',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['raid'] }],
  actions: [
    { aid: 'l', type: 'lock_channel', for_seconds: 60 },
    { aid: 'f', type: 'add_role', role, for_seconds: 60 },
  ],
})

describe('runners undo timed changes on the net', () => {
  afterEach(() => stopAll())

  const setup = async (aliceRuns = true) => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    let runs = NO_RUNS
    let bobRuns = NO_RUNS
    const a = await makeMember(hub, 'Alice', clock, { servers: { automations: () => runs } })
    const b = await makeMember(hub, 'Bob', clock, { servers: { automations: () => bobRuns } })
    const room = await a.servers.create('Guild')
    if (!aliceRuns) runs = setRunsHere(NO_RUNS, room, false)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    await joinWithCode(clock, a, room, b)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: 0x2e7d32,
      bits: ROLES | assignBit(6) | KICK | CHANNELS | SERVER | P.ViewChannel | P.SendMessages,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    const c = await makeMember(hub, 'Cora', clock)
    await joinWithCode(clock, a, room, c)
    const fans = await a.servers.roles.createRole(room, { name: 'Fans', color: 0x1565c0, bits: 0 })
    const saved = await p2pAutomations(a.servers, room).create(lockdown(fans))
    if (!('ok' in saved)) throw new Error('not saved')
    const sees = (m: Member, o: Member) => m.servers.gossip.online(room).has(o.node.ik)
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
    const locked = (m: Member) =>
      ((m.servers.sumOf(room).overwrites[ch]?.['r:everyone']?.deny ?? 0) & SEND) !== 0
    const given = (m: Member) =>
      m.servers.sumOf(room).members[c.node.ik]?.roles.includes(fans) === true
    const raid = async () => {
      await c.servers.messages.send(room, { ch, body: 'raid incoming' })
      await pump(clock, () => locked(a) && locked(b) && given(a), 'locked, Cora has Fans', 100)
    }
    const ops = async (m: Member, t: string) =>
      ((await m.servers.modlog.moderationLog(room, null))?.events ?? []).filter(e => e.t === t)
    return { clock, hub, a, b, c, room, ch, fans, doc: saved.ok.id, locked, given, raid, ops }
  }

  test('at the end one of two devices undoes the lock and the role, the other stands down', async () => {
    const { clock, a, b, c, raid, locked, given, ops, doc } = await setup()
    await raid()
    const lock = (await ops(a, 'chperm'))[0]
    expect((lock?.c.via as { until?: number }).until).toBeGreaterThan(clock.now())
    await clock.advance(30_000)
    await pump(clock, () => true, 'half the time passes', 10)
    expect(locked(a) && given(a)).toBe(true)
    await pump(clock, () => !locked(a) && !locked(c) && !given(a), 'the lock and the role end')
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    const unlocks = (await ops(a, 'chperm')).filter(e => ((e.c.deny as number) & SEND) === 0)
    expect(unlocks.length).toBe(1)
    expect(unlocks[0].c.via).toEqual({ auto: doc })
    expect(unlocks[0].auto).toBe('Lockdown')
    const revokes = (await ops(a, 'revoke')).filter(e => e.c.to === c.node.ik)
    expect(revokes.length).toBe(1)
    expect(revokes[0].auto).toBe('Lockdown')
    expect(locked(b)).toBe(false)
  }, 240_000)

  test('a moderator’s change before the end keeps what they did', async () => {
    const { clock, a, b, c, room, ch, fans, raid, locked, given, ops } = await setup()
    await raid()
    await a.servers.setOverwrite(room, ch, 'r:everyone', 0, P.SendMessages)
    await a.servers.roles.revokeRole(room, c.node.ik, fans)
    await a.servers.roles.assignRole(room, c.node.ik, fans)
    await pump(clock, () => locked(b) && given(b), 'Bob sees Alice’s changes', 100)
    await clock.advance(120_000)
    await pump(clock, () => true, 'the end passes', 10)
    expect(locked(a) && locked(b) && given(a)).toBe(true)
    const unlocks = (await ops(a, 'chperm')).filter(e => ((e.c.deny as number) & SEND) === 0)
    expect(unlocks.length).toBe(0)
    expect((await ops(a, 'revoke')).filter(e => e.c.to === c.node.ik).length).toBe(1)
  }, 240_000)

  test('a device that comes online after the end undoes it then, once', async () => {
    const { clock, hub, a, b, raid, locked, ops } = await setup(false)
    await raid()
    stopMember(b)
    await clock.advance(120_000)
    await pump(clock, () => true, 'the end passes with nobody to undo it', 10)
    expect(locked(a)).toBe(true)
    const back = await restart(hub, b, clock)
    await pump(clock, () => !locked(a) && !locked(back), 'Bob undoes the lock', 5_000, 60_000)
    await clock.advance(60_000)
    await pump(clock, () => true, 'later turns pass', 10)
    const unlocks = (await ops(a, 'chperm')).filter(e => ((e.c.deny as number) & SEND) === 0)
    expect(unlocks.length).toBe(1)
  }, 240_000)
})
