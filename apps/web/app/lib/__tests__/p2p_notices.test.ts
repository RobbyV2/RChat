import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { loadAutomation } from './helpers/automation'
import {
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  stopAll,
} from './p2p_server_net'

// Replies only a member sees in a P2P server: their own device works out what the `notify`
// actions say on events about them, and nobody else's device shows them.

describe('notices on the net', () => {
  afterEach(() => stopAll())

  test('the member who wrote sees the notice in that channel, on their device alone', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Thanks',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'keywords', list: ['help'] }],
      actions: [{ aid: 'n', type: 'notify', text: 'A moderator will answer soon' }],
    })
    if (!('ok' in saved)) throw new Error('not saved')
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    await c.servers.messages.send(room, { ch, body: 'hello there' })
    await pump(clock, () => true, 'a message no rule matches', 10)
    expect(c.servers.notices.noticesOf(room)).toEqual([])
    await c.servers.messages.send(room, { ch, body: 'help please' })
    await pump(
      clock,
      () => c.servers.notices.noticesOf(room).length > 0,
      'Cora sees the notice',
      1_000
    )
    const [shown] = c.servers.notices.noticesOf(room)
    expect(shown).toMatchObject({
      channel: ch,
      text: 'A moderator will answer soon',
      from: 'Thanks',
    })
    await pump(clock, () => true, 'Alice takes the message', 50)
    expect(a.servers.notices.noticesOf(room)).toEqual([])
    const kept = c.servers.notices.noticesOf(room)
    await pump(clock, () => true, 'nothing new', 10)
    expect(c.servers.notices.noticesOf(room)).toBe(kept)
    c.servers.notices.dismissNotice(room, shown.id)
    expect(c.servers.notices.noticesOf(room)).toEqual([])
  }, 120_000)
})
