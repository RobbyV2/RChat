import { describe, expect, test } from 'bun:test'
import { own } from './helpers/fixture'
import { FakeRelay } from './bridge_relay'
import { general, Hub, joinWithCode, makeMember, ManualClock, pump } from './p2p_server_net'
import { startBridge } from '../p2p/bridge/bridge'
import type { VisitMessage, VisitRoom } from '../p2p/bridge/visits'
import { P } from '../p2p/state'

// What the bridge shows people outside a published room, against real member nodes: only while
// the room lists the bridge and lets visitors read, only the channels a member without roles
// views, and never what the room keeps to its members.

let seq = 0

const world = async () => {
  const hub = new Hub()
  const clock = new ManualClock()
  const relay = new FakeRelay()
  const member = (name: string) =>
    makeMember(hub, name, clock, { node: { transport: relay.member(hub.transport()) } })
  const bridge = own(
    await startBridge({ open: relay.open, clock, db: `visits-${seq++}-${Math.random()}` }),
    b => b.stop()
  )
  await pump(clock, () => relay.hello !== null && relay.rooms !== null, 'the bridge said hello', 50)
  const owner = await member('Owner')
  const room = await owner.servers.create('Book club')
  await pump(clock, () => owner.servers.myMembership(room) === 'join', 'the room exists', 50)
  const me = bridge.parts.node.ik
  await owner.servers.emitter.setVisitors(room, { publish: me })
  let reply: Record<string, unknown> | null = null
  void relay.join(await owner.servers.issueCode(room, 3_600_000)).then(r => {
    reply = r
  })
  await pump(clock, () => reply !== null, 'the bridge answered', 1_000, 60_000)
  await bridge.rooms.settled()
  await pump(clock, () => relay.rooms?.length === 1, 'the room is reported')
  const asked = async <T>(what: 'view' | 'page', more: { ch?: string; before?: string } = {}) => {
    let got: { data: unknown } | null = null
    void relay.ask(what, room, more).then(data => {
      got = { data }
    })
    await pump(clock, () => got !== null, 'the bridge answered the question', 50)
    return (got as unknown as { data: T | null }).data
  }
  const view = () => asked<VisitRoom>('view')
  const page = (ch: string, before?: string) =>
    asked<{ messages: VisitMessage[]; next: string | null }>('page', { ch, before })
  return { clock, relay, member, bridge, owner, room, me, view, page }
}

describe('what the bridge shows visitors', () => {
  test('nothing until the room lets visitors read, then the channels everyone views', async () => {
    const { clock, relay, owner, room, view, page } = await world()
    const ch = general(owner, room)
    expect(await view()).toBeNull()
    expect(await page(ch)).toBeNull()

    await owner.servers.emitter.setVisitors(room, { read: true })
    await pump(clock, () => relay.rooms?.[0]?.read === true, 'reading is reported')
    const staff = await owner.servers.addChannel(room, 'staff', { restrictView: true })
    const voice = await owner.servers.addChannel(room, 'lounge', { kind: 'voice' })
    const hidden = await owner.servers.addChannel(room, 'hidden')
    await owner.servers.setOverwrite(room, hidden as string, 'r:everyone', 0, P.ViewChannel)
    await owner.servers.emitter.editChannel(room, ch, { topic: 'Chapter talk', sensitive: true })
    await pump(
      clock,
      async () => (await view())?.channels[0]?.topic === 'Chapter talk',
      'the bridge has the channels'
    )
    const shown = (await view()) as VisitRoom
    expect(shown.name).toBe('Book club')
    expect(shown.members).toBe(1)
    expect(shown.channels).toEqual([
      {
        id: ch,
        name: 'general',
        kind: 'text',
        topic: 'Chapter talk',
        sensitive: true,
        history: true,
        send: false,
      },
    ])
    for (const id of [staff, voice, hidden]) expect(await page(id as string)).toBeNull()

    await owner.servers.emitter.setVisitors(room, { members: false })
    await pump(clock, async () => (await view())?.members === null, 'the count is kept back')

    await owner.servers.emitter.setVisitors(room, { read: false })
    await pump(clock, async () => (await view()) === null, 'reading ended')
    expect(await page(ch)).toBeNull()
    expect(relay.pushed.some(p => p.kind === 'updated' && p.room === room)).toBe(true)
  }, 120_000)

  test('pages hold what members wrote, as written, and arrivals are pushed', async () => {
    const { clock, relay, member, owner, room, page } = await world()
    const ch = general(owner, room)
    await owner.servers.emitter.setVisitors(room, { read: true })
    await pump(clock, () => relay.rooms?.[0]?.read === true, 'reading is reported')
    const ann = await member('Ann')
    await joinWithCode(clock, owner, room, ann)
    const first = await owner.servers.messages.send(room, { ch, body: 'fuck, chapter one tonight' })
    await pump(
      clock,
      async () => ((await page(ch))?.messages.length ?? 0) >= 1,
      'the bridge holds the message'
    )
    const got = (await page(ch)) as { messages: VisitMessage[]; next: string | null }
    expect(got.next).toBeNull()
    expect(got.messages.map(m => [m.author.name, m.content, m.author.hook])).toEqual([
      ['Owner', 'fuck, chapter one tonight', false],
    ])
    expect(got.messages[0].author.id).toBe(owner.node.ik)
    expect(relay.pushed.some(p => p.room === room && p.ch === ch && p.kind === 'message')).toBe(
      true
    )

    const before = relay.pushed.length
    await ann.servers.messages.send(room, { ch, body: 'I will be there', reply: first as string })
    await pump(
      clock,
      () => relay.pushed.slice(before).some(p => p.kind === 'message'),
      'the reply is pushed'
    )
    const pushed = relay.pushed.slice(before).find(p => p.kind === 'message')
    expect(pushed?.message).toMatchObject({
      author: { name: 'Ann', id: ann.node.ik },
      content: 'I will be there',
      reply_to: { id: first, author: 'Owner', content: 'fuck, chapter one tonight' },
    })

    const edits = relay.pushed.length
    await owner.servers.messages.redact(room, first as string)
    await pump(
      clock,
      () => relay.pushed.slice(edits).some(p => p.kind === 'updated' || p.kind === 'changed'),
      'a removal tells visitors to read again'
    )
    await pump(
      clock,
      async () => !(await page(ch))?.messages.some(m => m.content.includes('chapter one')),
      'the removed text is gone from the page'
    )
  }, 120_000)

  test('a channel without history has no pages while the room turns the site off', async () => {
    const { clock, relay, owner, room, page, view } = await world()
    const ch = general(owner, room)
    await owner.servers.emitter.setVisitors(room, { read: true })
    await owner.servers.emitter.setHistory(room, 'joined')
    await owner.servers.messages.send(room, { ch, body: 'members only so far' })
    await pump(
      clock,
      async () => (await view())?.channels[0]?.history === false,
      'visitors see only what arrives'
    )
    expect(await page(ch)).toEqual({ messages: [], next: null })

    relay.setConfig({ on: false, servers_max: 5 })
    await pump(clock, async () => (await view()) === null, 'the bridge answers nothing while off')
  }, 120_000)
})
