import { afterEach, describe, expect, test } from 'bun:test'
import { consent, NO_RUNS } from '../automation_device'
import { p2pAutomations } from '../automation_source'
import { automationManagerBits, P, ROLES } from '../p2p/acl/rules'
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
        { aid: 'a', type: 'alert', channel: modlog, text: '2 entries\nSomeone asks: {member}' },
        { aid: 'l', type: 'log', channel: modlog },
      ],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    await c.servers.messages.send(room, { ch, body: 'help me' })
    const cards = async () =>
      (await a.servers.loadChannel(room, modlog, { limit: 10_000 })).messages
        .filter(x => !x.system)
        .map(x => plain(x.body))
        .sort()
    await pump(clock, async () => (await cards()).length === 2, 'the cards are posted', 1_000)
    expect(await cards()).toEqual([
      '2 entries\nSomeone asks: Cora\n\nMessage sent · Cora · in #general',
      'Message sent · Cora · in #general',
    ])
    const first = await a.servers.loadChannel(room, modlog, { limit: 10_000 })
    const alertBefore = first.messages.find(m => m.body.includes('Someone asks:'))
    expect(alertBefore).not.toBeUndefined()
    expect((await a.servers.presses.panelOf(room, alertBefore!.id))?.components).toHaveLength(1)
    await c.servers.messages.send(room, { ch, body: 'help again' })
    await pump(
      clock,
      async () => (await cards()).filter(body => body.startsWith('2 entries\n')).length === 2,
      'the next event joins both cards',
      1000
    )
    expect((await cards()).length).toBe(2)
    const shown = await a.servers.loadChannel(room, modlog, { limit: 10_000 })
    expect(shown.messages.map(m => m.id)).toEqual(first.messages.map(m => m.id))
    expect((await a.servers.presses.panelOf(room, alertBefore!.id))?.components).toEqual([])
    expect(await a.servers.press(room, alertBefore!.id, 'mod-delete')).toMatchObject({
      kind: 'missing',
    })
    const runs = await p2pAutomations(a.servers, room).runs(saved.ok.id)
    const gathered = runs.flatMap(run => run.gathered ?? [])
    expect(gathered).toHaveLength(2)
    for (const row of gathered) {
      expect(row.count).toBe(2)
      expect(new Set(row.ids).size).toBe(2)
    }
  }, 180_000)

  test("a card never tells of a channel its author can't see", async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    let aliceRuns = NO_RUNS
    const a = await makeMember(hub, 'Alice', clock, { servers: { automations: () => aliceRuns } })
    const b = await makeMember(hub, 'Bob', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    const managers = await a.servers.roles.createRole(room, {
      name: 'Managers',
      color: null,
      bits: ROLES | automationManagerBits(6) | P.ViewChannel | P.SendMessages,
    })
    await a.servers.roles.assignRole(room, b.node.ik, managers)
    aliceRuns = consent(NO_RUNS, room, b.node.ik)
    const ch = general(a, room)
    const hideout = await a.servers.addChannel(room, 'hideout', { restrictView: true })
    await pump(
      clock,
      async () => !!b.servers.sumOf(room).members[b.node.ik]?.roles.includes(managers),
      'Bob manages automations',
      1_000
    )
    const saved = await p2pAutomations(b.servers, room).create({
      name: 'Help',
      trigger: { type: 'message_sent' },
      conditions: [{ type: 'keywords', list: ['help'] }],
      actions: [{ aid: 'l', type: 'log', channel: ch }],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () => (await a.servers.docs.roomDocs(room)).autos.length === 1,
      'Alice has the doc',
      1_000
    )
    await a.servers.messages.send(room, { ch: hideout, body: 'help in secret' })
    await clock.advance(30_000)
    await a.servers.messages.send(room, { ch, body: 'help out here' })
    const cards = async () =>
      (await b.servers.loadChannel(room, ch, { limit: 10_000 })).messages
        .filter(x => !x.system && x.body.startsWith('Message sent'))
        .map(x => plain(x.body))
    await pump(clock, async () => (await cards()).length === 1, 'the open card', 1_000)
    await clock.advance(60_000)
    expect(await cards()).toEqual(['Message sent \u00b7 Alice \u00b7 in #general'])
  }, 180_000)
})

describe('alert moderation controls', () => {
  afterEach(() => stopAll())

  test('an unban button refuses a member without Ban', async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const b = await makeMember(hub, 'Bob', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, b)
    await joinWithCode(clock, a, room, c)
    const modlog = await a.servers.addChannel(room, 'mod-log', {})
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Bans',
      trigger: { type: 'member_left' },
      actions: [{ aid: 'a', type: 'alert', channel: modlog, text: 'A member was banned' }],
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () =>
        (await a.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await b.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'everyone has the alert doc',
      1_000
    )
    await a.servers.ban(room, b.node.ik)
    await pump(
      clock,
      () => a.servers.views.view(room)?.members.find(m => m.ik === b.node.ik)?.m === 'ban',
      'Alice sees the ban',
      1_000
    )
    const components = [
      [
        {
          type: 'button',
          cid: 'mod-unban',
          label: 'Unban',
          style: 'primary',
          do: 'moderation',
          action: 'unban',
          target: b.node.ik,
        },
      ],
    ]
    const post = await a.servers.messages.send(room, {
      ch: modlog,
      body: 'A member was banned',
      auto: { via: saved.ok.id, slot: `${saved.ok.id}:manual:a` },
      components,
    } as never)
    await pump(
      clock,
      async () =>
        (await c.servers.loadChannel(room, modlog, { limit: 10_000 })).messages.some(
          x => !x.system && x.body === 'A member was banned'
        ),
      'the alert card is posted',
      1_000
    )
    await expect(c.servers.press(room, post, 'mod-unban')).rejects.toThrow()
    expect(c.servers.sumOf(room).members[b.node.ik]?.m).toBe('ban')
  }, 180_000)
})
