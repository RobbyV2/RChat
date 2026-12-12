import { expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { createArrivals, type FxList } from '../fx/arrivals'
import type { FxPlay } from '../fx/program'
import type { P2pMessage } from '../p2p/dm'
import { HostedServer, P2pDm, type Place } from '../place/place'
import { msg, user } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

function rig() {
  const clock = new ManualTime()
  const arrivals = createArrivals(clock)
  const account = testAccount('alice')
  const place = HostedServer.open(account, 'book')
  const box = { width: 20, height: 20, left: 10, top: 30 }
  const seen: FxPlay[] = []
  const view = { allowed: true, bottom: true, row: true, chip: true }
  const list = (place: Place, key: string): FxList => ({
    place, key,
    atBottom: () => view.bottom,
    rect: (_id, emoji) => view.row && (!emoji || view.chip) ? box : null,
    handle: {
      area: 'list',
      enabled: () => view.allowed,
      play(request) {
        if (!view.allowed || ('target' in request && request.target && !request.target())) return false
        seen.push(request)
        return true
      },
      maybeRain: () => false,
      stop() {},
      release() {},
    },
  })
  const off = arrivals.register(list(place, 'c1'))
  const receive = {
    source: 'hosted', place, via: 'message', key: 'c1',
    message: msg(7, { author: user('bob'), content: 'congrats' }),
  } as const
  return { account, arrivals, clock, view, list, off, seen, receive }
}

test('live arrivals require visible user-authored prose in the shown list at the bottom', () => {
  const { account, arrivals, clock, view, seen, receive } = rig()
  const { message } = receive
  for (const via of ['sync', 'history', 'edit', 'ack'] as const)
    expect(arrivals.message({ ...receive, via })).toBe(false)
  for (const patch of [
    { edited_at: 1 }, { kind: 'system' }, { content: '||congrats||' }, { content: '`congrats`' },
    { author: user('@auto:1') }, { author: user('@webhook:1') }, { channel_id: 2 },
    { forward: {} }, { follow: {} }, { content: 'x'.repeat(501) + ' congrats' },
  ]) {
    expect(arrivals.message({ ...receive, message: { ...message, ...patch } as typeof message })).toBe(false)
  }
  view.bottom = false
  expect(arrivals.message(receive)).toBe(false)
  view.bottom = true
  account.store.setState({ blocked: { bob: true } })
  expect(arrivals.message(receive)).toBe(false)
  account.store.setState({ blocked: {} })
  expect(arrivals.message(receive)).toBe(true)
  clock.advance(16)
  expect(seen).toHaveLength(1)
  clock.advance(20_000)
  expect(arrivals.message(receive)).toBe(false)
  expect(arrivals.canReplay(receive)).toBe(true)
  expect(arrivals.replay(receive)).toBe(true)
  expect(seen).toHaveLength(2)
  view.allowed = false
  expect(arrivals.canReplay(receive)).toBe(false)
  expect(arrivals.replay(receive)).toBe(false)
})

test('own messages wait for acknowledgment, unmounting prevents delayed play', () => {
  const { arrivals, receive, off, clock, seen } = rig()
  const mine = { ...receive, message: { ...receive.message, author: user('alice') } }
  expect(arrivals.message(mine)).toBe(false)
  expect(arrivals.message({ ...mine, via: 'ack' })).toBe(true)
  off()
  clock.advance(32)
  expect(seen).toHaveLength(0)
  expect(arrivals.replay(mine)).toBe(false)
})

test('a chip may appear on layout, but its row must already be here and still be visible', () => {
  const { arrivals, receive, clock, view, seen } = rig()
  const reaction = {
    source: 'hosted', via: 'event', key: 'c1', place: receive.place, id: 7, actor: 'bob',
    emoji: '🎉', automation: false, previous: 1, count: 2, added: true,
  } as const
  expect(arrivals.reaction({ ...reaction, added: false })).toBe(false)
  expect(arrivals.reaction({ ...reaction, automation: true })).toBe(false)
  expect(arrivals.reaction({ ...reaction, actor: 'alice' })).toBe(false)
  expect(arrivals.reaction({ ...reaction, count: 10, emoji: 'not an emoji' })).toBe(false)
  view.row = false
  expect(arrivals.reaction(reaction)).toBe(false)
  view.row = true
  view.chip = false
  expect(arrivals.reaction(reaction)).toBe(true)
  view.chip = true
  clock.advance(16)
  expect(seen[0]).toMatchObject({ kind: 'reactions', emoji: '🎉' })
  clock.advance(4000)
  expect(arrivals.reaction({ ...reaction, emoji: '👀', previous: 9, count: 10 })).toBe(true)
  view.row = false
  clock.advance(16)
  expect(seen).toHaveLength(1)
})

test('peer messages and reactions require a fresh push to this identity and room', () => {
  const { arrivals, clock, list, account, seen } = rig()
  const app = createPeerFixture(account, 'alice')
  app.useP2p.setState({ me: 'a' })
  const place = P2pDm.open(app, 'room')
  arrivals.register(list(place, 'room'))
  const message = {
    sender: 'b', sentTs: clock.now(), id: 'event', body: 'ily', edited: null,
  } as P2pMessage
  const delivery = { source: 'peer', via: 'push', key: 'room', place, message } as const
  expect(arrivals.message({ ...delivery, via: 'sync' })).toBe(false)
  expect(arrivals.message({ ...delivery, message: { ...message, sentTs: clock.now() - 60001 } })).toBe(false)
  expect(arrivals.message({ ...delivery, message: { ...message, auto: 'helper' } })).toBe(false)
  expect(arrivals.message(delivery)).toBe(true)
  clock.advance(16)
  expect(seen[0]).toMatchObject({ kind: 'messages', effect: 'hearts' })
  const reaction = {
    source: 'peer', via: 'push', key: 'room', place, id: message.id, actor: 'b', emoji: '🥳',
    automation: false, added: true, sentAt: clock.now(), previous: null, count: null,
  } as const
  expect(arrivals.reaction({ ...reaction, via: 'history' })).toBe(false)
  expect(arrivals.reaction({ ...reaction, sentAt: 1 })).toBe(false)
  expect(arrivals.reaction(reaction)).toBe(true)
  app.useP2p.setState({ me: 'replacement' })
  clock.advance(16)
  expect(seen).toHaveLength(1)
  expect(arrivals.canReplay(delivery)).toBe(false)
})
