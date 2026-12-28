import { expect, test } from 'bun:test'
import {
  channelPage,
  MAX_CHANNELS,
  visibleEntry,
  type Filter,
  type Source,
} from '../channel_feed/history'
import { EMPTY_NOTIFY, setMute } from '../notify'
import { mutedAuthors } from '../profile_posts/mutes'
import { Secret } from '../secret'
import { ChannelPermBit, type Message } from '../types'
import { drain, me, media, msg, serverAnswer, summary, textChannel, user } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const source = (channel: number): Source => ({ server: 'garden', channel })
const channel = (id: number) => ({
  ...textChannel(id),
  my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
})
const signal = new AbortController().signal
const mirror = { follow_id: 3, server: 'Other', channel: 'news', source_id: 5, published_at: 7 }
function reader(count = 2) {
  const account = testAccount('reader', 'https://reader.test')
  const token = Secret.of('feed-reader')
  account.api.prefix = 'v1'
  account.api.setToken(token)
  const channels = Array.from({ length: count }, (_, i) => channel(i + 1))
  account.store.setState({
    token,
    me: me('reader', { servers: [summary('garden')] }),
    servers: { garden: serverAnswer('garden', { channels }) },
  })
  return account
}

type RequestPage = { channel: number; before: number | null; limit: number; init: RequestInit }
type Result = Message[] | Response
function respond(send: (request: RequestPage) => Result | Promise<Result>) {
  const requests: RequestPage[] = []
  own(globalThis.fetch, original => {
    globalThis.fetch = original
  })
  globalThis.fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    const url = new URL(String(input))
    const match = /^\/api\/v1\/channels\/(\d+)\/messages$/.exec(url.pathname)
    const query = url.searchParams
    const request = {
      channel: Number(match?.[1]),
      before: query.has('before') ? Number(query.get('before')) : null,
      limit: Number(query.get('limit')),
      init,
    }
    requests.push(request)
    if (!match || url.origin !== 'https://reader.test' || init.method !== 'GET')
      return new Response('', { status: 400 })
    const result = await send(request)
    return result instanceof Response ? result : Response.json(result)
  }) as typeof fetch
  return requests
}

test('only selected channels are read with this account, deduplicated and at most three at once', async () => {
  const account = reader(14)
  const selected = Array.from({ length: MAX_CHANNELS }, (_, i) => source(i + 1))
  let active = 0,
    max = 0
  const requests = respond(async ({ channel }) => {
    max = Math.max(++active, max)
    await Promise.resolve()
    active--
    return [msg(channel, { channel_id: channel })]
  })
  const state = account.store.getState()
  const result = await channelPage(account, [...selected, source(3)], 'all', null, signal)
  expect(result.unavailable).toEqual([])
  expect(result.before).toBeNull()
  expect(result.entries.map(e => e.message.id)).toEqual(selected.map(s => s.channel).reverse())
  expect(requests.map(r => r.channel)).toEqual(selected.map(s => s.channel))
  expect(max).toBe(3)
  for (const { init } of requests) {
    expect(new Headers(init.headers).get('authorization')).toBe('Bearer feed-reader')
    expect(new Headers(init.headers).has('x-guest-grant')).toBe(false)
  }
  expect(account.store.getState().reads).toBe(state.reads)
  expect(account.store.getState().messages).toBe(state.messages)
  await expect(
    channelPage(account, [...selected, source(13)], 'all', null, signal)
  ).rejects.toThrow()
  expect(requests).toHaveLength(MAX_CHANNELS)
})

test('a sparse filtered page never skips an older channel or repeats rows across windows', async () => {
  const account = reader()
  const rows = Array.from({ length: 300 }, (_, i) => {
    const id = i + 1
    return msg(id, {
      channel_id: id > 180 ? 1 : 1 + (id % 2),
      created_at: 1000 - id,
      ...(id < 180 && id % 19 === 0
        ? { follow: mirror }
        : id < 180 && id % 11 === 0
          ? { published_at: 9 }
          : {}),
    })
  })
  respond(({ channel, before, limit }) =>
    rows.filter(m => m.channel_id === channel && (!before || m.id < before)).slice(-limit)
  )
  for (const filter of ['all', 'announcements', 'messages', 'mirrors'] as const) {
    let cursor: number | null = null
    const delivered: number[] = []
    for (let page = 0; page < 20; page++) {
      const result = await channelPage(account, [source(2), source(1)], filter, cursor, signal)
      expect(result.unavailable).toEqual([])
      if (page === 0 && (filter === 'mirrors' || filter === 'announcements')) {
        expect(result.entries).toEqual([])
        expect(result.before).not.toBeNull()
      }
      expect(result.entries.length).toBeLessThanOrEqual(50)
      delivered.push(...result.entries.map(e => e.message.id))
      if (result.before !== null) expect(result.before).toBeLessThan(cursor ?? Infinity)
      cursor = result.before
      if (cursor === null) break
    }
    expect(cursor).toBeNull()
    const expected = rows.filter(
      m =>
        filter === 'all' ||
        (filter === 'mirrors'
          ? !!m.follow
          : filter === 'announcements'
            ? !!m.follow || !!m.published_at
            : !m.follow && !m.published_at)
    )
    expect(delivered).toEqual(expected.map(m => m.id).reverse())
  }
})

test('published and announcement-channel rows are announcements, while mirrors retain their type', async () => {
  const account = reader()
  account.store.setState({
    servers: {
      garden: serverAnswer('garden', {
        channels: [channel(1), { ...channel(2), announcement: true }],
      }),
    },
  })
  respond(({ channel }) =>
    channel === 2
      ? [msg(4, { channel_id: 2 })]
      : [msg(1), msg(2, { published_at: 18 }), msg(3, { follow: mirror })]
  )
  const entries = async (kind: Filter) =>
    (await channelPage(account, [source(1), source(2)], kind, null, signal)).entries.map(e => [
      e.message.id,
      e.kind,
    ])
  expect(await entries('announcements')).toEqual([
    [4, 'announcements'],
    [3, 'mirrors'],
    [2, 'announcements'],
  ])
  expect(await entries('mirrors')).toEqual([[3, 'mirrors']])
  expect(await entries('messages')).toEqual([[1, 'messages']])
})

test('conversation-only, system, expired, inaccessible and hidden-author rows stay out', async () => {
  const clock = testClock(100_000)
  const account = reader()
  account.store.setState({ blocked: { blocked: true } })
  Object.assign(mutedAuthors(account), { get: () => new Set(['muted']) })
  const invalid: Partial<Message>[] = [
    { dm_id: 3 },
    { channel_id: 2 },
    { thread_root_id: 3 },
    { kind: 'join' },
    { kind: 'pin' },
    { kind: 'storage' },
    { kind: 'leave' },
    { kind: 'call' },
    { kind: 'stage_start' },
    { unreadable: true },
    { content: '' },
    { content: '', media: media({ expires_at: 100 }) },
    { author: user('blocked') },
    { author: user('muted') },
    { expires_at: 100 },
    {
      e2ee: {
        device: 'd',
        env: '',
        epoch: 4,
        expires_at: null,
        frank: '',
        group: 'g',
        media: null,
        sender_leaf: 1,
        timer: 0,
      },
    },
  ]
  const rows = invalid.map((fields, i) => msg(i + 1, fields))
  const valid = msg(30, { expires_at: 101, media: media({ expires_at: 99 }) })
  respond(() => [...rows, valid])
  const { entries } = await channelPage(account, [source(1)], 'all', null, signal)
  expect(entries.map(e => e.message.id)).toEqual([30])
  expect(entries[0].message.media).toBeNull()
  expect(visibleEntry(account, source(1), valid, 'all')).toBe(true)
  clock.advance(1000)
  expect(visibleEntry(account, source(1), valid, 'all')).toBe(false)
})

test('muted channels need no request and a source failure cannot mix up the others', async () => {
  const account = reader(4)
  const calls = respond(({ channel }) =>
    channel === 2 ? new Response('', { status: 403 }) : [msg(9, { channel_id: channel })]
  )
  account.store.setState({
    notifyPrefs: setMute(EMPTY_NOTIFY, { kind: 'channel', server: 'garden', id: 1 }, 'forever'),
  })
  const result = await channelPage(account, [source(1), source(2), source(3)], 'all', null, signal)
  expect(calls.map(q => q.channel)).toEqual([2, 3])
  expect(result.unavailable).toEqual([source(2)])
  expect(result.entries.map(e => e.source)).toEqual([source(3)])
  account.store.setState({
    notifyPrefs: setMute(EMPTY_NOTIFY, { kind: 'server', name: 'garden' }, 'forever'),
  })
  expect(visibleEntry(account, source(3), result.entries[0].message, 'all')).toBe(false)
  expect((await channelPage(account, [source(1), source(3)], 'all', null, signal)).entries).toEqual(
    []
  )
  expect(calls).toHaveLength(2)
})

test('access is rechecked for completed channels while the last source is pending', async () => {
  const account = reader(3)
  const slow = Promise.withResolvers<Message[]>()
  respond(({ channel }) => (channel === 3 ? slow.promise : [msg(channel, { channel_id: channel })]))
  const pending = channelPage(account, [source(1), source(2), source(3)], 'all', null, signal)
  await drain()
  account.store.setState({
    servers: {
      garden: serverAnswer('garden', {
        channels: [{ ...channel(1), sensitive: true }, channel(2), channel(3)],
      }),
    },
    blocked: { alice: true },
  })
  slow.resolve([msg(3, { channel_id: 3, author: user('bob') })])
  const result = await pending
  expect(result.entries.map(e => e.message.id)).toEqual([3])
  expect(result.unavailable).toEqual([source(1)])
})

test('guest, ended, replaced and aborted sessions do not release results or start queued work', async () => {
  const guest = reader()
  guest.store.setState({ guest: true })
  const sent = respond(() => [])
  await expect(channelPage(guest, [source(1)], 'all', null, signal)).rejects.toThrow()
  expect(sent).toHaveLength(0)
  const stale = reader()
  stale.api.setToken(Secret.of('another-session'))
  await expect(channelPage(stale, [source(1)], 'all', null, signal)).rejects.toThrow()
  expect(sent).toHaveLength(0)
  for (const stop of ['abort', 'logout', 'token', 'api-token', 'user']) {
    const account = reader(4)
    const control = new AbortController()
    const slow = Promise.withResolvers<Message[]>()
    const calls = respond(() => slow.promise)
    const pending = channelPage(account, [1, 2, 3, 4].map(source), 'all', null, control.signal)
    await drain()
    expect(calls).toHaveLength(3)
    if (stop === 'abort') control.abort()
    if (stop === 'logout') account.lifetime.endSession()
    if (stop === 'token') account.store.setState({ token: Secret.of('other') })
    if (stop === 'api-token') account.api.setToken(Secret.of('other'))
    if (stop === 'user') account.store.setState({ me: me('other') })
    slow.resolve([msg(1)])
    await expect(pending).rejects.toThrow()
    expect(calls).toHaveLength(3)
    if (stop === 'abort' || stop === 'logout')
      expect(calls.every(c => c.init.signal?.aborted)).toBe(true)
  }
})

test('a malformed page cannot repeat a cursor or discard the valid entries of a sibling', async () => {
  const account = reader()
  const calls = respond(({ channel }) =>
    channel === 1 ? [msg(20)] : [msg(17, { channel_id: 2 }), msg(17, { channel_id: 2 })]
  )
  const result = await channelPage(account, [source(1), source(2)], 'all', 20, signal)
  expect(result.entries.map(e => e.message.id)).toEqual([17])
  expect(result.before).toBeNull()
  expect(result.unavailable).toEqual([source(1)])
  for (const cursor of [0, -1, 1.2, Number.MAX_SAFE_INTEGER + 1])
    await expect(channelPage(account, [source(1)], 'all', cursor, signal)).rejects.toThrow()
  expect(calls).toHaveLength(2)
})

test('loss of membership drops pending pages and prevents requests for remaining sources', async () => {
  const account = reader(4)
  const wait = Promise.withResolvers<void>()
  const calls = respond(async ({ channel }) => {
    await wait.promise
    return [msg(channel, { channel_id: channel })]
  })
  const selected = [1, 2, 3, 4].map(source)
  const pending = channelPage(account, selected, 'all', null, signal)
  await drain()
  account.store.setState({ me: me('reader') })
  wait.resolve()
  expect(await pending).toEqual({ entries: [], before: null, unavailable: selected })
  expect(calls.map(c => c.channel)).toEqual([1, 2, 3])
})
