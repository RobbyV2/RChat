import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { ROLES } from '../p2p/acl/rules'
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

// The schedule slots of a P2P server's automations: the devices that run automations take turns
// on each slot as it comes due, and a device that was away owes one slot at most.

const SLOT_MS = 600_000

const posting = (name: string, ch: string, schedule: unknown) => ({
  name,
  trigger: { type: 'schedule', schedule },
  actions: [{ aid: 's', type: 'send_message', channel: { channel: ch }, text: name }],
})

const posted = async (m: Member, room: string, ch: string, text: string) =>
  (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
    x => !x.system && x.body === text
  )

// Moves the clock to a minute after a ten-minute slot, so the next one is nine minutes away.
const afterASlot = (clock: ManualClock) => clock.advance(SLOT_MS - (clock.now() % SLOT_MS) + 60_000)

describe('schedule slots on the net', () => {
  afterEach(() => stopAll())

  test('two runners post each slot once, and no slot from before the automation was saved', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    let bobRuns = NO_RUNS
    const b = await makeMember(hub, 'Bob', clock, { servers: { automations: () => bobRuns } })
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    for (const m of [b, c]) await joinWithCode(clock, a, room, m)
    const mods = await a.servers.roles.createRole(room, { name: 'Mods', color: null, bits: ROLES })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    bobRuns = consent(NO_RUNS, room, a.node.ik)
    const ch = general(a, room)
    await afterASlot(clock)
    const saved = await p2pAutomations(a.servers, room).create(
      posting('Standup', ch, { kind: 'every', minutes: 10 })
    )
    expect('ok' in saved).toBe(true)
    const first = clock.now() - (clock.now() % SLOT_MS) + SLOT_MS
    await pump(
      clock,
      async () =>
        (await b.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await c.servers.docs.roomDocs(room)).autos.length === 1 &&
        b.servers.sumOf(room).members[b.node.ik]?.roles.includes(mods) === true,
      'everyone has the automation',
      1_000
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'ticks pass', 10)
    expect(clock.now()).toBeLessThan(first)
    for (const m of [a, b, c]) expect((await posted(m, room, ch, 'Standup')).length).toBe(0)

    await clock.advance(first - clock.now())
    await pump(
      clock,
      async () => (await posted(c, room, ch, 'Standup')).length > 0,
      'the slot is posted',
      1_000
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    for (const m of [a, b, c]) {
      const shown = await posted(m, room, ch, 'Standup')
      expect(shown.length).toBe(1)
      expect(shown[0].auto).toBe('Standup')
    }

    await clock.advance(first + SLOT_MS - clock.now())
    await pump(
      clock,
      async () => (await posted(c, room, ch, 'Standup')).length > 1,
      'the next slot is posted',
      1_000
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'the second turn passes', 10)
    for (const m of [a, b, c]) expect((await posted(m, room, ch, 'Standup')).length).toBe(2)
  }, 240_000)

  test('a device that was away owes the latest slot of the last hour once, and none older', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const room = await a.servers.create('Guild')
    const ch = general(a, room)
    await afterASlot(clock)
    const automations = p2pAutomations(a.servers, room)
    const every = await automations.create(posting('Standup', ch, { kind: 'every', minutes: 10 }))
    const once = await automations.create(
      posting('Launch', ch, { kind: 'once', at: Math.floor(clock.now() / 1000) + 300 })
    )
    expect('ok' in every && 'ok' in once).toBe(true)
    await pump(
      clock,
      async () => (await a.servers.docs.roomDocs(room)).autos.length === 2,
      'saved',
      1_000
    )
    stopMember(a)
    await clock.advance(3 * 3_600_000)
    const back = await restart(hub, a, clock)
    await pump(
      clock,
      async () => (await posted(back, room, ch, 'Standup')).length > 0,
      'the owed slot is posted',
      1_000
    )
    await clock.advance(30_000)
    await pump(clock, () => true, 'later turns pass', 10)
    expect((await posted(back, room, ch, 'Standup')).length).toBe(1)
    expect((await posted(back, room, ch, 'Launch')).length).toBe(0)

    const next = clock.now() - (clock.now() % SLOT_MS) + SLOT_MS
    await clock.advance(next - clock.now())
    await pump(
      clock,
      async () => (await posted(back, room, ch, 'Standup')).length > 1,
      'the next slot is posted',
      1_000
    )
    expect((await posted(back, room, ch, 'Standup')).length).toBe(2)
    expect((await posted(back, room, ch, 'Launch')).length).toBe(0)
  }, 240_000)
})
