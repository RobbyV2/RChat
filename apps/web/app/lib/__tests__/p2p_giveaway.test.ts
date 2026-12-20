import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import { ENTER, END, LEAVE, REROLL } from '../giveaway'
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

describe('a giveaway shared by three members', () => {
  afterEach(() => stopAll())
  const setup = async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const owner = await makeMember(hub, 'Alice', clock)
    const bob = await makeMember(hub, 'Bob', clock)
    const cora = await makeMember(hub, 'Cora', clock)
    const room = await owner.servers.create('Prizes')
    for (const other of [bob, cora]) await joinWithCode(clock, owner, room, other)
    const ch = general(owner, room)
    const docs = p2pAutomations(owner.servers, room)
    const ends_at = Math.floor(clock.now() / 1000) + 3600
    const posted = await docs.create({
      name: 'Prize draw',
      enabled: true,
      trigger: { type: 'component', panel: 'giveaway' },
      actions: [{ type: 'post_giveaway', aid: 'draw' }],
      kit: { kit: 'giveaway', prize: 'Scarf', channel: ch, winners: 1, ends_at },
    })
    if (!('ok' in posted)) throw new Error(JSON.stringify(posted))
    await docs.postPanel(posted.ok.id)
    const messages = async (m: Member) =>
      (await m.servers.loadChannel(room, ch, { limit: 1000 })).messages
    const post = async (m: Member) =>
      (await messages(m)).find(x => !x.system && x.body.startsWith('Giveaway - Scarf'))
    await pump(
      clock,
      async () => !!(await post(cora)) && !!(await post(bob)),
      'everyone sees the post',
      1000
    )
    const original = (await post(owner))!
    expect(original.body).toBe(`Giveaway - Scarf\n\n1 winner - Ends <t:${ends_at}:F>`)
    const target = original.id
    const state = async (m: Member) => (await m.servers.presses.panelOf(room, target))?.giveaway
    const press = (m: Member, cid: string) => m.servers.press(room, target, cid)
    const results = async (m: Member) =>
      (await messages(m)).filter(x => !x.system && x.body.startsWith('Draw '))
    await pump(
      clock,
      async () => !!(await state(bob)) && !!(await state(cora)),
      'everyone has the giveaway rules',
      1000
    )
    return { clock, owner, bob, cora, state, press, results }
  }

  test('signed entries converge, duplicate presses count once, and only a manager can end or reroll', async () => {
    const { clock, owner, bob, cora, state, press, results } = await setup()
    await press(cora, ENTER)
    await press(cora, ENTER)
    await press(bob, ENTER)
    await pump(
      clock,
      async () => (await state(owner))?.count === 2,
      'both entries reach the runner',
      1000
    )
    await press(cora, LEAVE)
    await pump(clock, async () => (await state(owner))?.count === 1, 'leave applies', 1000)
    await press(cora, ENTER)
    await pump(clock, async () => (await state(owner))?.count === 2, 're-entry applies', 1000)
    await expect(press(bob, END)).rejects.toThrow()
    await press(owner, END)
    await pump(
      clock,
      async () => (await results(cora)).length === 1,
      'one result is published',
      1000
    )
    const first = await state(owner)
    expect(first?.round).toBe(1)
    expect(first?.winners).toHaveLength(1)
    for (const m of [bob, cora]) {
      expect((await state(m))?.winners).toEqual(first!.winners)
      expect((await state(m))?.seed).toEqual(first!.seed)
    }
    await expect(press(bob, ENTER)).rejects.toThrow()
    await expect(press(cora, REROLL)).rejects.toThrow()
    await press(owner, REROLL)
    await pump(clock, async () => (await results(cora)).length === 2, 'reroll arrives', 1000)
    const next = await state(cora)
    expect(next?.round).toBe(2)
    expect(next?.winners).toHaveLength(1)
    expect(next?.winners).not.toEqual(first!.winners)
    expect((await state(bob))?.winners).toEqual(next!.winners)
    await clock.advance(30_000)
    expect(await results(owner)).toHaveLength(2)
  }, 240_000)

  test('a deadline settles without a manual press', async () => {
    const { clock, owner, bob, cora, state, press, results } = await setup()
    await press(bob, ENTER)
    await pump(clock, async () => (await state(owner))?.count === 1, 'entry arrives', 1000)
    await clock.advance(3_601_000)
    await pump(
      clock,
      async () => (await results(owner)).length === 1,
      'the deadline publishes the winner',
      1000
    )
    expect((await state(owner))?.winners).toEqual([bob.node.ik])
    expect((await state(cora))?.closed).toBe(true)
  }, 240_000)
})
