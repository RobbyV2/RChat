import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { CHANNELS, MESSAGES } from '../p2p/acl/rules'
import { mayCarryCleanup } from '../p2p/server/cleanup_runs'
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

// Channel cleanup on a P2P server: the runner signs one purge of the old messages it may delete,
// for the doc, and the log names the automation.

const HOUR = 60 * 60_000

describe('channel cleanup on the net', () => {
  afterEach(() => stopAll())

  test('the runner purges old messages it may delete and keeps pinned, recent and its own; with nothing left nobody acts', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    const bodies = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages
        .filter(x => !x.system)
        .map(x => x.body)
    await c.servers.messages.send(room, { ch, body: 'old cora' })
    const pinned = await c.servers.messages.send(room, { ch, body: 'old pinned' })
    await a.servers.messages.send(room, { ch, body: 'old alice' })
    await pump(clock, async () => (await bodies(a)).length === 3, 'Alice has them', 1_000)
    await a.servers.messages.pin(room, pinned, true)
    await clock.advance(2 * HOUR)
    await c.servers.messages.send(room, { ch, body: 'fresh cora' })
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Cleanup',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'keywords', list: ['tidy'] }],
      actions: [{ aid: 'd', type: 'delete_older', channel: ch, age_seconds: 3600 }],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    const doc = saved.ok.id
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    await c.servers.messages.send(room, { ch, body: 'tidy please' })
    await pump(
      clock,
      async () => !(await bodies(a)).includes('old cora'),
      'the old message goes',
      1_000
    )
    expect((await bodies(a)).sort()).toEqual(
      ['fresh cora', 'old alice', 'old pinned', 'tidy please'].sort()
    )
    await pump(clock, async () => !(await bodies(c)).includes('old cora'), 'on Cora too', 1_000)
    const runs = a.servers.runLog.runsOf(room, doc)
    expect(runs[0].carried).toEqual([{ aid: 'd', kind: 'delete_older', carried: 'done' }])
    const log = await a.servers.modlog.moderationLog(room, null)
    const purge = log.events.find(e => e.t === 'purge')
    expect(purge?.auto).toBe('Cleanup')
    expect(purge?.c.via).toEqual({ auto: doc })

    await c.servers.messages.send(room, { ch, body: 'tidy again' })
    await pump(
      clock,
      async () => (await bodies(a)).includes('tidy again'),
      'Alice has the second ask',
      1_000
    )
    await clock.advance(30_000)
    expect(a.servers.runLog.runsOf(room, doc).length).toBe(1)
    expect(
      (await a.servers.modlog.moderationLog(room, null)).events.filter(e => e.t === 'purge').length
    ).toBe(1)
  }, 120_000)

  test('the author and the runner must each delete messages in the channel', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    const ch = general(a, room)
    const mods = await a.servers.roles.createRole(room, {
      name: 'Mods',
      color: null,
      bits: CHANNELS | MESSAGES,
    })
    await a.servers.roles.assignRole(room, b.node.ik, mods)
    const run = () => ({
      s: a.servers.sumOf(room),
      author: b.node.ik,
      me: a.node.ik,
      doc: 'x',
      now: clock.now(),
    })
    const clean = { aid: 'd', channel: ch, ageSeconds: 3600 }
    expect(mayCarryCleanup(run(), clean)).toBe(true)
    await a.servers.setOverwrite(room, ch, `r:${mods}`, 0, MESSAGES)
    expect(mayCarryCleanup(run(), clean)).toBe(false)
  })
})
