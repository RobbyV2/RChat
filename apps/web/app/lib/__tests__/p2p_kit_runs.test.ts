import { afterEach, describe, expect, test } from 'bun:test'
import { p2pAutomations } from '../automation_source'
import type { ServerCtx } from '../p2p/server/context'
import { send } from '../p2p/server/messages'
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

// The starboard and sticky kits on a P2P server, as the runner carries them out.

const STAR = '⭐'

describe('starboard and sticky on the net', () => {
  afterEach(() => stopAll())

  const setup = async () => {
    await loadAutomation()
    const clock = new ManualClock()
    const hub = new Hub()
    const a = await makeMember(hub, 'Alice', clock)
    const c = await makeMember(hub, 'Cora', clock)
    const room = await a.servers.create('Guild')
    await joinWithCode(clock, a, room, c)
    const ch = general(a, room)
    return { clock, hub, a, c, room, ch }
  }

  const bodies = async (m: Member, room: string, ch: string) =>
    (await m.servers.loadChannel(room, ch, { limit: 10_000 })).messages
      .filter(x => !x.system)
      .map(x => x.body)

  test('a starboard reposts once at its threshold and changes its count', async () => {
    const { clock, hub, a, c, room, ch } = await setup()
    const b = await makeMember(hub, 'Bob', clock)
    await joinWithCode(clock, a, room, b)
    const board = await a.servers.addChannel(room, 'stars', {})
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Starboard',
      trigger: { type: 'reaction_added', emojis: [STAR], channels: { only: [{ channel: ch }] } },
      actions: [{ aid: 'r', type: 'repost' }],
      kit: { kit: 'starboard', emoji: STAR, threshold: 2, channel: board, self_star: false },
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () =>
        (await c.servers.docs.roomDocs(room)).autos.length === 1 &&
        (await b.servers.docs.roomDocs(room)).autos.length === 1,
      'Bob and Cora have the doc',
      1_000
    )
    const source = await c.servers.messages.send(room, { ch, body: 'a great idea' })
    await pump(
      clock,
      async () => (await bodies(a, room, ch)).includes('a great idea'),
      'sent',
      1_000
    )
    const reposts = async () => (await bodies(a, room, board)).filter(x => x.startsWith(STAR))
    await c.servers.messages.react(room, source, STAR, true)
    await a.servers.messages.react(room, source, STAR, true)
    await clock.advance(20_000)
    expect(await reposts()).toEqual([])
    await b.servers.messages.react(room, source, STAR, true)
    await pump(clock, async () => (await reposts()).length === 1, 'Bob makes it 2', 1_000)
    expect((await reposts())[0]).toBe(`${STAR} 2 /p/#/${room}/${encodeURIComponent(ch)}/${source}/`)
    await clock.advance(20_000)
    await b.servers.messages.react(room, source, STAR, false)
    await a.servers.messages.react(room, source, '👍', true)
    await clock.advance(20_000)
    expect(await reposts()).toHaveLength(1)
  }, 180_000)

  test('a sticky posts again after enough messages and drops its last', async () => {
    const { clock, a, c, room, ch } = await setup()
    const saved = await p2pAutomations(a.servers, room).create({
      name: 'Sticky',
      trigger: { type: 'message_sent', channels: { only: [{ channel: ch }] } },
      actions: [{ aid: 's', type: 'sticky' }],
      kit: { kit: 'sticky', channel: ch, text: 'Read the rules', every: 2, min_seconds: 30 },
    })
    if (!('ok' in saved)) throw new Error(JSON.stringify(saved.problems))
    await pump(
      clock,
      async () => (await c.servers.docs.roomDocs(room)).autos.length === 1,
      'Cora has the doc',
      1_000
    )
    const stickies = async () =>
      (await bodies(a, room, ch)).filter(b => b === 'Read the rules').length
    await c.servers.messages.send(room, { ch, body: 'one' })
    await pump(clock, async () => (await stickies()) === 1, 'the first message brings it', 1_000)
    await c.servers.messages.send(room, { ch, body: 'two' })
    await clock.advance(60_000)
    expect(await stickies()).toBe(1)
    await c.servers.messages.send(room, { ch, body: 'three' })
    await pump(
      clock,
      async () => {
        const all = await bodies(a, room, ch)
        return (
          all.filter(b => b === 'Read the rules').length === 1 && all.at(-1) === 'Read the rules'
        )
      },
      'posted again at the bottom, the last one gone',
      1_000
    )
  }, 180_000)

  test("a member's post in a kit's slot is not the runner's post", async () => {
    const { clock, hub, a, c, room, ch } = await setup()
    const b = await makeMember(hub, 'Bob', clock)
    await joinWithCode(clock, a, room, b)
    const board = await a.servers.addChannel(room, 'stars', {})
    const star = await p2pAutomations(a.servers, room).create({
      name: 'Starboard',
      trigger: { type: 'reaction_added', emojis: [STAR], channels: { only: [{ channel: ch }] } },
      actions: [{ aid: 'r', type: 'repost' }],
      kit: { kit: 'starboard', emoji: STAR, threshold: 1, channel: board, self_star: false },
    })
    if (!('ok' in star)) throw new Error(JSON.stringify(star.problems))
    const sticky = await p2pAutomations(a.servers, room).create({
      name: 'Sticky',
      trigger: { type: 'message_sent', channels: { only: [{ channel: ch }] } },
      actions: [{ aid: 's', type: 'sticky' }],
      kit: { kit: 'sticky', channel: ch, text: 'Read the rules', every: 2, min_seconds: 30 },
    })
    if (!('ok' in sticky)) throw new Error(JSON.stringify(sticky.problems))
    await pump(
      clock,
      async () =>
        (await c.servers.docs.roomDocs(room)).autos.length === 2 &&
        (await b.servers.docs.roomDocs(room)).autos.length === 2,
      'Bob and Cora have the docs',
      1_000
    )
    const cora = c.servers as unknown as ServerCtx
    await send(cora, room, {
      ch,
      body: 'not the sticky',
      auto: { via: sticky.ok.id, slot: `${sticky.ok.id}:sticky:first` },
    })
    const source = await c.servers.messages.send(room, { ch, body: 'a great idea' })
    await send(cora, room, {
      ch: board,
      body: 'not the repost',
      auto: { via: star.ok.id, slot: `${star.ok.id}:star:${source}` },
    })
    await pump(
      clock,
      async () => (await bodies(a, room, board)).includes('not the repost'),
      'the copies arrive',
      1_000
    )
    await pump(
      clock,
      async () => (await bodies(a, room, ch)).includes('Read the rules'),
      'the sticky posts',
      1_000
    )
    await b.servers.messages.react(room, source, STAR, true)
    await pump(
      clock,
      async () => (await bodies(a, room, board)).some(x => x.startsWith(STAR)),
      'the starboard posts',
      1_000
    )
  }, 180_000)
})
