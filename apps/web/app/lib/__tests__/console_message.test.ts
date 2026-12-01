import { expect, test } from 'bun:test'
import { consoleMessagePlace, consoleMessageTarget, consolePostChannel } from '../console_message'
import { hostedSlowMode } from '../hosted_slowmode'
import { rate } from '../refusal'
import { dmWith, msg, serverDetail, textChannel, user } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

test('raw message advice follows the entered conversation, including loaded thread roots', () => {
  const s = testAccount('reader').store.getState()
  const seal = { on: true, forced: false, own: true, server_forced: false }
  const state = {
    ...s,
    servers: {
      plain: serverDetail('plain', { channels: [textChannel(2)] }),
      private: serverDetail('private', { channels: [textChannel(3)], seal }),
    },
    dms: [dmWith(7, user('friend'), { seal })],
    messages: { c3: [msg(80, { channel_id: 3 })], d7: [msg(90, { channel_id: null, dm_id: 7 })] },
    view: { kind: 'channel' as const, channelId: 2, server: 'plain' },
  }
  expect(consoleMessagePlace(state, 'channel', '2')).toEqual({ channel: 2, stored: false })
  expect(consoleMessagePlace(state, 'channel', '3')).toEqual({ channel: 3, stored: true })
  expect(consoleMessagePlace(state, 'thread', '80')).toEqual({ channel: 3, stored: true })
  expect(consoleMessagePlace(state, 'thread', '90')).toEqual({ channel: null, stored: true })
  expect(consoleMessagePlace(state, 'dm', '7')).toEqual({ channel: null, stored: true })
  for (const value of ['', '3e0', '99999999999999999999', '99', {}])
    expect(consoleMessagePlace(state, 'channel', value)).toBeNull()
  expect(consoleMessagePlace(state, 'thread', '999')).toBeNull()
  expect(consolePostChannel(state, { method: 'POST', path: '/api/messages/80/thread' })).toBe(3)
  for (const path of [
    '/api/v1/messages/90/thread',
    '/api/v1/channels/3/read',
    '/api/v2/channels/3/messages',
  ])
    expect(consolePostChannel(state, { method: 'POST', path })).toBeNull()
})

test('a raw request learns a channel wait without preventing the next raw request', async () => {
  const time = testClock(1_800_000_000_000)
  const account = testAccount('reader')
  account.store.setState({
    servers: {
      main: serverDetail('main', { channels: [{ ...textChannel(3), slowmode_seconds: 90 }] }),
    },
  })
  let sends = 0
  own(globalThis.fetch, previous => {
    globalThis.fetch = previous
  })
  globalThis.fetch = (async () => {
    sends++
    return sends === 1
      ? Response.json(rate('slowmode', 41, 'Patientez'), { status: 429 })
      : Response.json(msg(31, { channel_id: 3 }))
  }) as typeof fetch
  const request = {
    method: 'POST' as const,
    path: '/api/v1/channels/3/messages',
    query: '',
    body: { content: 'Hi' },
    headers: {},
  }
  const until = () => hostedSlowMode(account.store.getState(), 'c3').slowUntil
  expect(until()).toBe(0)
  expect((await account.apiDoc.sendRequest(request)).status).toBe(429)
  expect(until()).toBe(time.now() + 41_000)
  expect((await account.apiDoc.sendRequest(request)).status).toBe(200)
  expect(until()).toBe(time.now() + 90_000)
  expect(sends).toBe(2)
})

test('only raw sends carry message notices', () => {
  const path = '/api/v1/messages/{id}/thread'
  expect(consoleMessageTarget({ method: 'POST', path })).toBe('thread')
  expect(consoleMessageTarget({ method: 'GET', path })).toBeNull()
  expect(consoleMessageTarget({ method: 'POST', path: '/api/v1/read' })).toBeNull()
})
