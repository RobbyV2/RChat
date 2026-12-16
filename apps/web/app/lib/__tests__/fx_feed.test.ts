import { afterEach, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import type { FxDelivery, FxReaction } from '../fx/arrivals'
import { fxFeed } from '../fx/feed'
import { hostedDelivered, hostedReacted } from '../fx/hosted_feed'
import type { P2pMessage } from '../p2p/dm'
import { createPeerFx } from '../p2p/app/fx'
import { chatKey } from '../p2p/app/store'
import { msg, serverDetail, user } from './fixtures'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

let off = () => {}
afterEach(() => off())

function heard() {
  const messages: FxDelivery[] = []
  const reactions: FxReaction[] = []
  off = fxFeed.listen({
    message: event => void messages.push(event),
    reaction: event => void reactions.push(event),
  })
  return { messages, reactions }
}

test('nothing is built while no one listens', () => {
  let built = 0
  fxFeed.message(() => {
    built++
    return null
  })
  fxFeed.reaction(() => {
    built++
    return null
  })
  expect(built).toBe(0)
})

test('a hosted message names its list: the thread, the conversation or the channel of its server', () => {
  const account = testAccount('alice')
  const channel = 12
  const detail = serverDetail('harbor', { channels: [{ id: channel } as never] })
  account.store.setState({ servers: { harbor: detail } })
  const { messages, reactions } = heard()
  hostedDelivered(account, msg(1, { author: user('bob'), dm_id: 4, channel_id: null }), 'message')
  hostedDelivered(account, msg(2, { author: user('bob'), channel_id: channel }), 'ack', true)
  hostedDelivered(
    account,
    msg(3, { author: user('bob'), channel_id: channel, thread_root_id: 2 }),
    'message'
  )
  hostedDelivered(account, msg(4, { author: user('bob'), channel_id: 999_999 }), 'message')
  expect(messages.map(m => [m.key, m.place.kind, m.via, 'first' in m && m.first])).toEqual([
    ['d4', 'hostedDm', 'message', false],
    [`c${channel}`, 'hostedServer', 'ack', true],
    ['t2', 'hostedServer', 'message', false],
  ])
  hostedReacted(account, msg(2, { author: user('bob'), channel_id: channel }), {
    via: 'toggle',
    actor: 'alice',
    emoji: '🎉',
    added: true,
    previous: 0,
    count: 1,
  })
  expect(reactions).toMatchObject([{ key: `c${channel}`, id: 2, via: 'toggle', count: 1 }])
})

function peer() {
  const account = testAccount('sam')
  const app = createPeerFixture(account, 'sam')
  app.useP2p.setState({ me: 'me' })
  const clock = new ManualTime()
  const fx = createPeerFx(clock)
  const row = (id: string, more: Partial<P2pMessage> = {}) =>
    ({ id, sender: 'them', reactions: [], pending: false, failed: false, ...more }) as P2pMessage
  const show = (rows: P2pMessage[], more = false) => {
    app.useP2p.setState({
      chat: {
        room: 'room',
        peer: 'them',
        messages: rows,
        more,
        loading: false,
        readSeq: 0,
        missed: [],
      },
    })
    fx.settle(app, app.useP2p.getState())
  }
  return { app, clock, fx, row, show, key: chatKey({ room: 'room' }) }
}

test('a pushed message is reported once its row shows, and a synced one never', () => {
  const { fx, row, show, key } = peer()
  const { messages } = heard()
  fx.arrived({ id: 'a', type: 'msg' } as never, 'sync')
  fx.arrived({ id: 'b', type: 'msg' } as never, 'push')
  show([row('a')])
  expect(messages).toEqual([])
  show([row('a'), row('b')])
  show([row('a'), row('b')])
  expect(messages.map(m => [m.key, m.place.kind, m.via, String(m.message.id)])).toEqual([
    [key, 'p2pDm', 'push', 'b'],
  ])
})

test("a row of the open thread is reported on the thread's own place", () => {
  const { app, fx } = peer()
  const { messages } = heard()
  fx.arrived({ id: 'reply', type: 'msg' } as never, 'push')
  const reply = { id: 'reply', sender: 'them', reactions: [], pending: false } as never
  app.useP2p.setState({
    thread: {
      room: 'room',
      ch: null,
      root: 'a',
      head: null,
      messages: [reply],
      more: false,
      loading: false,
    },
  })
  fx.settle(app, app.useP2p.getState())
  expect(messages.map(m => [m.key, m.place.kind, 'list' in m.place && m.place.list])).toEqual([
    ['room#a', 'p2pDm', 'thread'],
  ])
})

test('an own send waits for delivery, and is the first only in a wholly loaded empty list', () => {
  const { fx, row, show, clock } = peer()
  const { messages } = heard()
  fx.message('mine', 'ack')
  show([row('mine', { sender: 'me', pending: true })])
  expect(messages).toEqual([])
  show([row('mine', { sender: 'me' })])
  expect(messages.map(m => [m.via, 'first' in m && m.first])).toEqual([['ack', true]])
  fx.message('next', 'ack')
  show([row('mine', { sender: 'me' }), row('next', { sender: 'me' })])
  fx.message('paged', 'ack')
  show([row('paged', { sender: 'me' })], true)
  expect(messages.map(m => 'first' in m && m.first)).toEqual([true, false, false])
  fx.message('late', 'ack')
  clock.advance(10_001)
  show([row('late', { sender: 'me' })])
  expect(messages).toHaveLength(3)
})

test('a reaction is reported when its chip shows, with the count before it', () => {
  const { fx, row, show } = peer()
  const { reactions } = heard()
  const chip = (count: number) => ({ key: '🎉', count, me: false, first: 1, by: [] })
  fx.arrived(
    {
      id: 'r',
      type: 'react',
      sender: 'them',
      target: 'a',
      wire: { c: { key: '🎉', on: true }, ev: { ts: 5 } },
    } as never,
    'push'
  )
  fx.arrived(
    {
      id: 'off',
      type: 'react',
      sender: 'them',
      target: 'a',
      wire: { c: { key: '🚀', on: false }, ev: { ts: 5 } },
    } as never,
    'push'
  )
  show([row('a')])
  expect(reactions).toEqual([])
  show([row('a', { reactions: [chip(3)] })])
  fx.reaction('a', 'toggle', 'me', '🎉', 9, 3)
  show([row('a', { reactions: [chip(4)] })])
  expect(
    reactions.map(r => [r.via, r.actor, r.previous, r.count, 'sentAt' in r && r.sentAt])
  ).toEqual([
    ['push', 'them', 2, 3, 5],
    ['toggle', 'me', 3, 4, 9],
  ])
})
