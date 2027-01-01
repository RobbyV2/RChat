import { describe, expect, test } from 'bun:test'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { FakeRelay } from './bridge_relay'
import { bodies, general, Hub, joinWithCode, makeMember, ManualClock, pump } from './p2p_server_net'
import { startBridge } from '../p2p/bridge/bridge'
import { BRIDGE_NAME } from '../p2p/bridge/node'
import { BridgeRooms, GRACE_MS } from '../p2p/bridge/rooms'
import { blankRoom } from '../p2p/dag'
import { P2pStore } from '../p2p/db'
import { can, P } from '../p2p/state'

// The bridge as a member device, against real member nodes: it joins only with a code made by
// someone who holds Manage server, stays only while the room lists it, and forgets a room it has
// left or was removed from.

let seq = 0

const world = async (config = { on: true, servers_max: 5 }) => {
  const hub = new Hub()
  const clock = new ManualClock()
  const relay = new FakeRelay()
  relay.config = config
  const member = (name: string) =>
    makeMember(hub, name, clock, { node: { transport: relay.member(hub.transport()) } })
  const bridge = own(
    await startBridge({ open: relay.open, clock, db: `bridge-${seq++}-${Math.random()}` }),
    b => b.stop()
  )
  await pump(clock, () => relay.hello !== null && relay.rooms !== null, 'the bridge said hello', 50)
  const owner = await member('Owner')
  const room = await owner.servers.create('Book club')
  await pump(clock, () => owner.servers.myMembership(room) === 'join', 'the room exists', 50)
  const me = bridge.parts.node.ik
  const asked = async (code: string) => {
    let reply: Record<string, unknown> | null = null
    void relay.join(code).then(r => {
      reply = r
    })
    await pump(clock, () => reply !== null, 'the bridge answered', 1_000, 60_000)
    await bridge.rooms.settled()
    return reply as unknown as Record<string, unknown>
  }
  const holds = () => bridge.parts.servers.serverRooms().some(r => r.id === room)
  return { hub, clock, relay, member, bridge, owner, room, me, asked, holds }
}

describe('the widget bridge', () => {
  test('only reconciles memberships after reading the published rooms', async () => {
    const clock = new ManualClock()
    const changes: string[] = []
    const rooms = (load: () => Promise<unknown>) =>
      own(
        new BridgeRooms({
          clock,
          kept: { load, save: async () => changes.push('save') },
          max: () => 1,
          report: () => changes.push('report'),
          servers: {
            me: 'bridge',
            codes: { redeem: async () => 'room' },
            roles: {
              leave: async () => changes.push('leave'),
              forget: async () => changes.push('forget'),
            },
            myMembership: () => 'join',
            serverRooms: () => [{ ...blankRoom('room', '', clock.now()), kind: 'server' }],
            onChange: () => () => {},
            sumOf: () => {
              throw new Error('unexpected room lookup')
            },
          },
        }),
        r => r.stop()
      )
    await expect(rooms(() => Promise.reject(new Error('disk busy'))).start()).rejects.toThrow(
      'disk busy'
    )
    await expect(rooms(async () => [{ room: 'room' }]).start()).rejects.toThrow()
    expect(changes).toEqual([])
    await rooms(async () => []).start()
    expect(changes).toEqual(['leave', 'forget', 'report'])
  })

  test('a bad publication list stops the node before the link opens', async () => {
    const clock = testClock()
    const db = `bridge-${seq++}-startup`
    const store = own(await P2pStore.create(db), s => s.close())
    const bad = [{ room: 'book', since: 'unknown' }]
    await store.setMeta('bridge_rooms', bad)
    const relay = new FakeRelay()
    await expect(startBridge({ db, open: relay.open })).rejects.toThrow('bridge rooms')
    expect(clock.pending).toBe(0)
    expect(relay.hello).toBeNull()
    expect(await store.meta('bridge_rooms')).toEqual(bad)
    await store.setMeta('bridge_rooms', [])
    const restarted = own(await startBridge({ db, open: relay.open }), b => b.stop())
    expect(restarted.rooms.count()).toBe(0)
  })

  test('joins with a code of someone who holds Manage server and syncs through pipes', async () => {
    const { clock, relay, bridge, owner, room, me, asked } = await world()
    expect(relay.hello).toEqual({ ik: me, peer: bridge.parts.node.peerId })
    expect(relay.rooms).toEqual([])
    await owner.servers.emitter.setVisitors(room, { publish: me })
    const reply = await asked(await owner.servers.issueCode(room, 3_600_000))
    expect(reply).toMatchObject({ ok: true, room, name: 'Book club' })
    await pump(clock, () => relay.rooms?.length === 1, 'the room is reported')
    expect(relay.rooms).toEqual([
      { room, name: 'Book club', read: false, chat: false, voice: false },
    ])
    const ops = relay.said.map(m =>
      m.op === 'rooms' ? `rooms ${(m.rooms as unknown[]).length}` : m.op
    )
    expect(ops.indexOf('reply')).toBeLessThan(ops.indexOf('rooms 1'))
    await pump(
      clock,
      () =>
        owner.servers.views
          .view(room)
          ?.members.some(m => m.ik === me && m.m === 'join' && !m.owner) === true,
      'the owner sees the bridge'
    )
    expect(owner.servers.nameOf(me, room)).toBe(BRIDGE_NAME)

    const ch = general(owner, room)
    await owner.servers.messages.send(room, { ch, body: 'Chapter one tonight' })
    await pump(
      clock,
      async () => (await bodies(bridge.parts as never, room, ch)).includes('Chapter one tonight'),
      'the bridge holds the message'
    )

    await owner.servers.emitter.setVisitors(room, { read: true, voice: true })
    await pump(clock, () => relay.rooms?.[0]?.read === true, 'what visitors may do is reported')
    expect(relay.rooms).toEqual([{ room, name: 'Book club', read: true, chat: false, voice: true }])
    expect(await asked(await owner.servers.issueCode(room, 3_600_000))).toMatchObject({
      ok: true,
      room,
    })
    expect(bridge.rooms.count()).toBe(1)
  }, 120_000)

  test('leaves and forgets a room whose code was made without Manage server', async () => {
    const { clock, member, bridge, owner, room, me, asked, holds } = await world()
    const ann = await member('Ann')
    await joinWithCode(clock, owner, room, ann)
    await pump(
      clock,
      () => can(ann.servers.sumOf(room), ann.node.ik, P.Invite),
      'Ann may invite',
      1_000
    ).catch(async () => {
      const role = await owner.servers.roles.createRole(room, {
        name: 'Hosts',
        color: null,
        bits: P.Invite,
      })
      await owner.servers.roles.assignRole(room, ann.node.ik, role as string)
      await pump(clock, () => can(ann.servers.sumOf(room), ann.node.ik, P.Invite), 'Ann may invite')
    })
    expect(can(ann.servers.sumOf(room), ann.node.ik, P.ManageServer)).toBe(false)
    const reply = await asked(await ann.servers.issueCode(room, 3_600_000))
    expect(reply).toMatchObject({ ok: false, why: 'refused' })
    expect(holds()).toBe(false)
    expect(bridge.rooms.count()).toBe(0)
    expect(bridge.rooms.facts()).toEqual([])
    await pump(
      clock,
      () =>
        owner.servers.views.view(room)?.members.some(m => m.ik === me && m.m === 'join') !== true,
      'the bridge is not a member'
    )
    expect(await asked('not a code')).toMatchObject({ ok: false, why: 'refused' })
  }, 120_000)

  test('forgets a room it is banned from and stops reporting it', async () => {
    const { clock, relay, bridge, owner, room, me, asked, holds } = await world()
    await owner.servers.emitter.setVisitors(room, { publish: me, read: true })
    expect(await asked(await owner.servers.issueCode(room, 3_600_000))).toMatchObject({ ok: true })
    await pump(clock, () => relay.rooms?.length === 1, 'the room is reported')
    await owner.servers.ban(room, me, 'No bridges')
    await pump(clock, () => relay.rooms?.length === 0, 'the ban ends the publication')
    await bridge.rooms.settled()
    expect(holds()).toBe(false)
    expect(bridge.rooms.count()).toBe(0)
  }, 120_000)

  test('leaves a room that stops listing it, or never lists it', async () => {
    const { clock, relay, bridge, owner, room, me, asked, holds } = await world()
    expect(await asked(await owner.servers.issueCode(room, 3_600_000))).toMatchObject({ ok: true })
    expect(holds()).toBe(true)
    await clock.advance(GRACE_MS / 2)
    await bridge.rooms.settled()
    expect(holds()).toBe(true)
    await pump(clock, () => !holds(), 'a room that never lists the bridge is left', 30_000, 60_000)
    expect(relay.rooms).toEqual([])

    await owner.servers.emitter.setVisitors(room, { publish: me })
    await owner.servers.roles.unban(room, me).catch(() => {})
    expect(await asked(await owner.servers.issueCode(room, 3_600_000))).toMatchObject({ ok: true })
    await pump(clock, () => relay.rooms?.length === 1, 'published again')
    await owner.servers.emitter.setVisitors(room, { unpublish: me })
    await pump(clock, () => !holds(), 'unpublishing makes the bridge leave')
    expect(relay.rooms).toEqual([])
    expect(bridge.rooms.count()).toBe(0)
  }, 180_000)

  test('joins no more rooms than the instance allows, and none while it is off', async () => {
    const { clock, relay, bridge, owner, room, me, asked, holds } = await world({
      on: true,
      servers_max: 0,
    })
    await owner.servers.emitter.setVisitors(room, { publish: me })
    const code = await owner.servers.issueCode(room, 3_600_000)
    expect(await asked(code)).toMatchObject({ ok: false, why: 'full' })
    expect(holds()).toBe(false)
    relay.setConfig({ on: false, servers_max: 5 })
    await pump(clock, () => bridge.config().on === false, 'the switch is off', 50)
    expect(await asked(code)).toMatchObject({ ok: false, why: 'refused' })
    expect(holds()).toBe(false)
  }, 120_000)
})
