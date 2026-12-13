import { beforeAll, expect, test } from 'bun:test'
import { keyId } from '../p2p/keys'
import { b64u, randomBytes } from '../p2p/canonical'
import { keptFollows } from '../p2p/follow_records'
import { loadPerms } from './helpers/perms'
import { Hub, ManualClock } from './p2p_net'
import { joinWithCode, limits, makeMember, pump, restart, stopMember } from './p2p_server_net'

beforeAll(() => loadPerms())

test('the same subscriptions fill the agreed channel and room limits in any arrival order', () => {
  const ch = 'updates'
  const rows = Array.from({ length: 1_005 }, (_, i) => ({
    id: String(i).padStart(5, '0'),
    ts: i,
    c: { id: String(i), ch },
  }))
  const fixed = () => 2
  for (const input of [rows, [...rows].reverse()]) {
    expect([...keptFollows(input, 'destination', fixed).keys()]).toEqual(['0', '1'])
    expect(keptFollows(input, 'destination', () => 0).size).toBe(50)
    expect(keptFollows(input, 'source', fixed).size).toBe(1000)
    expect(
      keptFollows(
        input.map(r => ({ ...r, c: { ...r.c, ch: r.id } })),
        'destination',
        fixed
      ).size
    ).toBe(500)
  }
})

test('two rooms keep the same subscription id through signing, a restart and removal', async () => {
  const clock = new ManualClock(),
    hub = new Hub()
  const a = await makeMember(hub, 'Publisher', clock)
  let b = await makeMember(hub, 'Editor', clock)
  try {
    const src = await a.servers.create('Civic news')
    await joinWithCode(clock, a, src, b)
    const sch = a.servers.views.view(src)!.channels[0].id
    await a.servers.emitter.setAnnouncement(src, sch, { on: true })
    const dst = await b.servers.create('Community')
    const ch = b.servers.views.view(dst)!.channels[0].id
    await pump(
      clock,
      () => b.servers.views.view(src)!.channels[0].announcement === true,
      'source announcement reached the receiving manager'
    )
    const id = await b.servers.subscriptions.followChannel(src, sch, dst, ch)
    expect(id.length).toBe(22)
    const followed = () => b.servers.subscriptions.lists(dst, ch).follows.find(f => f.id === id)
    const follower = () => a.servers.subscriptions.lists(src, sch).followers.find(f => f.id === id)
    await pump(clock, () => follower()?.dn === 'Community', 'subscriber arrived at source')
    expect(followed()?.src).toBe(src)
    expect(followed()?.sch).toBe(sch)
    expect(followed()?.keeper).toBe(keyId(b.node.author()!.ik.pk))
    expect(
      (await b.servers.subscriptions
        .followChannel(src, sch, dst, ch)
        .catch((e: unknown) => e)) instanceof Error
    ).toBe(true)
    stopMember(b)
    b = await restart(hub, b, clock)
    await pump(clock, () => followed()?.src === src, 'subscription restored')
    const unknown = b64u(randomBytes(16))
    expect(
      (await b.servers.subscriptions
        .removeFollower(src, sch, unknown)
        .catch((e: unknown) => e)) instanceof Error
    ).toBe(true)
    await a.servers.subscriptions.removeFollower(src, sch, id)
    await pump(clock, () => follower() === undefined, 'source removed subscription')
    expect(followed()?.src).toBe(src)
    await b.servers.subscriptions.changeFollow(dst, id, { remove: true })
    expect(followed()).toBeUndefined()
  } finally {
    stopMember(a)
    stopMember(b)
  }
}, 20_000)

test('an announcement reaches a reader who only belongs to the receiving room and follows its signed edit and withdrawal', async () => {
  const clock = new ManualClock(),
    hub = new Hub()
  const a = await makeMember(hub, 'Publisher', clock)
  const b = await makeMember(hub, 'Receiver', clock)
  const reader = await makeMember(hub, 'Reader', clock)
  try {
    const src = await a.servers.create('Town news')
    await joinWithCode(clock, a, src, b)
    const sch = a.servers.views.view(src)!.channels[0].id
    const dst = await b.servers.create('Downtown')
    await joinWithCode(clock, b, dst, reader)
    const ch = b.servers.views.view(dst)!.channels[0].id
    await a.servers.emitter.setAnnouncement(src, sch, { on: true })
    await pump(
      clock,
      () => b.servers.views.view(src)!.channels[0].announcement === true,
      'receiver knows the announcement channel',
      100
    )
    const id = await b.servers.subscriptions.followChannel(src, sch, dst, ch)
    const rows = async () =>
      (await reader.servers.loadChannel(dst, ch)).messages.filter(m => m.follow?.id === id)
    const original = await a.servers.messages.send(src, {
      ch: sch,
      body: 'The library reopens at nine',
    })
    await a.servers.messages.publish(src, original, true)
    await pump(
      clock,
      async () => (await rows())[0]?.body === 'The library reopens at nine',
      'signed original delivered',
      100
    )
    const seen = (await rows())[0]
    expect(seen.follow?.original).toBe(original)
    expect(seen.follow?.author).toBe(keyId(a.node.author()!.ik.pk))
    expect(seen.follow?.deliveredBy).toBe(keyId(b.node.author()!.ik.pk))
    expect(reader.servers.views.view(src)).toBe(null)
    await a.servers.messages.edit(src, original, 'The library reopens at ten')
    await pump(
      clock,
      async () => (await rows())[0]?.body === 'The library reopens at ten',
      'author edit delivered',
      100
    )
    expect((await rows()).map(r => r.id)).toEqual([seen.id])
    await a.servers.messages.publish(src, original, false)
    await pump(clock, async () => (await rows()).length === 0, 'withdrawal delivered', 100)
  } finally {
    stopMember(a)
    stopMember(b)
    stopMember(reader)
  }
}, 60_000)

test('manual publish limits charge one seat per successful new publication on a device', async () => {
  const clock = new ManualClock(),
    hub = new Hub()
  const a = await makeMember(hub, 'Writer', clock)
  try {
    const room = await a.servers.create('News'),
      ch = a.servers.views.view(room)!.channels[0].id
    await a.servers.emitter.setAnnouncement(room, ch, { on: true })
    const first = await a.servers.messages.send(room, { ch, body: 'First edition' })
    const next = await a.servers.messages.send(room, { ch, body: 'Late edition' })
    limits(a).follow.publishPerMin = 1
    await a.servers.messages.publish(room, first, true)
    await a.servers.messages.publish(room, first, true)
    let refused = ''
    try {
      await a.servers.messages.publish(room, next, true)
    } catch (e) {
      refused = String(e)
    }
    expect(refused).toContain('Try publishing again')
    await a.servers.messages.publish(room, first, false)
    await clock.advance(60_001)
    await a.servers.messages.publish(room, next, true)
    expect(
      (await a.servers.loadChannel(room, ch)).messages.find(m => m.id === next)?.publishedAt
    ).not.toBeUndefined()
  } finally {
    stopMember(a)
  }
}, 30_000)
