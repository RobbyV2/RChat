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

// The runs a P2P runner keeps of what it carried out, and trying a doc on an event with nothing
// done.

const greeter = {
  name: 'Greeter',
  trigger: { type: 'message_sent' },
  conditions: [{ type: 'keywords', list: ['hello'] }],
  actions: [{ aid: 'r', type: 'reply', text: 'Hi there' }],
}

describe('runs and dry runs on the net', () => {
  afterEach(() => stopAll())

  test('the runner keeps what it ran, and a dry run says what would run without doing it', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    const saved = await p2pAutomations(a.servers, room).create(greeter)
    if (!('ok' in saved)) throw new Error('not saved')
    const doc = saved.ok.id
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    const replies = async () =>
      (await a.servers.loadChannel(room, ch, { limit: 10_000 })).messages.filter(
        x => !x.system && x.body === 'Hi there'
      )
    const event = (text: string) => ({
      kind: 'message_sent',
      at: Math.floor(clock.now() / 1000),
      channel: ch,
      member: { name: c.node.ik },
      content: { text },
    })
    const tried = await a.servers.tryDoc(room, greeter, event('hello friends'))
    expect(tried.verdict.fires).toBe(true)
    expect(tried.verdict.conditions).toEqual([{ type: 'keywords', met: 'yes' }])
    expect(tried.actions).toEqual([{ aid: 'r', type: 'reply', after: 0, lacking: [] }])
    expect((await a.servers.tryDoc(room, greeter, event('bye'))).actions).toEqual([])
    await clock.advance(30_000)
    expect(await replies()).toEqual([])
    expect(a.servers.runLog.runsOf(room, doc)).toEqual([])

    await c.servers.messages.send(room, { ch, body: 'hello everyone' })
    await pump(clock, async () => (await replies()).length > 0, 'Alice replies', 1_000)
    const runs = a.servers.runLog.runsOf(room, doc)
    expect(runs.length).toBe(1)
    expect(runs[0].verdict.fires).toBe(true)
    expect(runs[0].carried).toEqual([{ aid: 'r', kind: 'reply', carried: 'done' }])
    expect(c.servers.runLog.runsOf(room, doc)).toEqual([])
  }, 120_000)
})
