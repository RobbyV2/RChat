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

// Log and alert cards on a P2P server: a runner posts the card in the channel the action names,
// without the message's text.

const plain = (text: string) => text.replaceAll('⁠', '')

describe('log cards on the net', () => {
  afterEach(() => stopAll())

  test('an alert posts its text and the card in its channel', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    const modlog = await a.servers.addChannel(room, 'mod-log', {})
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Help',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'keywords', list: ['help'] }],
      actions: [
        { aid: 'a', type: 'alert', channel: modlog, text: 'Someone asks: {member}' },
        { aid: 'l', type: 'log', channel: modlog },
      ],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () => (await c.servers.docsOf(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    await c.servers.send(room, { ch, body: 'help me' })
    const cards = async () =>
      (await a.servers.loadChannel(room, modlog, { limit: 10_000 })).messages
        .filter(x => !x.system)
        .map(x => plain(x.body))
        .sort()
    await pump(clock, async () => (await cards()).length === 2, 'the cards are posted', 1_000)
    expect(await cards()).toEqual([
      'Message sent · Cora · in #general',
      'Someone asks: Cora\n\nMessage sent · Cora · in #general',
    ])
  }, 180_000)
})
