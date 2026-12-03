import { flush } from './helpers/test_clock'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { markUnreadFrom, unreadHolds } from '../mark_unread'
import { createReadQueue } from '../reads'
import { useStore } from '../store'
import { me, msg, serverDetail, user } from './fixtures'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

describe('the position before a chosen message', () => {
  const rows = [{ n: 3 }, { n: 5, notice: true }, { n: 8 }, { n: 9 }]
  test('is the newest readable row before it', () => {
    expect(markUnreadFrom(rows, 9, r => r.n)).toBe(8)
    expect(
      markUnreadFrom(
        rows,
        8,
        r => r.n,
        r => !r.notice
      )
    ).toBe(3)
  })
  test('is just below it when nothing loaded is older', () => {
    expect(markUnreadFrom(rows, 3, r => r.n)).toBe(2)
    expect(markUnreadFrom([], 40, (r: { n: number }) => r.n)).toBe(39)
  })
})

describe('a held conversation', () => {
  test('refuses marks up to its newest message, then lets a later one through and ends', () => {
    const h = unreadHolds()
    h.hold('c1', 10)
    expect(h.allows('c1', 10)).toBe(false)
    expect(h.allows('c2', 10)).toBe(true)
    expect(h.allows('c1', 11)).toBe(true)
    expect(h.held('c1')).toBe(false)
  })
  test('ends when the reader leaves', () => {
    const h = unreadHolds()
    h.hold('c1', 10)
    h.release('c1')
    expect(h.allows('c1', 5)).toBe(true)
  })
})

test('a read queue drops what waits past a rewound position', async () => {
  const sent: [string, number][] = []
  const q = createReadQueue({
    send: async (scope, id) => void sent.push([scope, id]),
    delay: 0,
    maxWait: 0,
  })
  q.seen('c1', 10)
  q.mark('c1', 12)
  q.rewind('c1', 4)
  expect(q.pending('c1')).toBe(4)
  q.mark('c1', 6)
  await q.flush()
  expect(sent).toEqual([['c1', 6]])
})

describe('Mark Unread in a hosted channel', () => {
  const st = () => useStore.getState()
  const realFetch = globalThis.fetch
  const realWindow = (globalThis as { window?: unknown }).window
  let requests: { url: string; body: string | null }[] = []
  beforeEach(() => {
    ;(globalThis as { window?: unknown }).window = {
      location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
      history: { state: null, pushState: () => {}, replaceState: () => {} },
    }
    requests = []
    globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
      requests.push({ url: String(input), body: (init?.body as string | undefined) ?? null })
      return new Response(writeJson({ scope: 'c2', last_read: 5 }), { status: 200 })
    }) as typeof fetch
    useStore.setState({
      me: me('alice'),
      token: Secret.of('t'),
      guest: false,
      view: { kind: 'channel', server: 's', channelId: 2 },
      servers: { s: serverDetail('s') },
      messages: {
        c2: [3, 4, 5, 6, 7].map(id => msg(id, { channel_id: 2, author: user('bob') })),
      },
      reads: { c2: { lastRead: 7, latest: 7, server: 's' } },
      unreadAnchor: {},
      pings: {},
    })
  })
  afterEach(() => {
    globalThis.fetch = realFetch
    ;(globalThis as { window?: unknown }).window = realWindow
  })

  test('moves the mark back, keeps the line while reading, and tells the instance', async () => {
    st().markUnread('c2', msg(6, { channel_id: 2 }))
    expect(st().reads.c2.lastRead).toBe(5)
    expect(st().unreadAnchor.c2).toBe(5)
    await flush()
    const asked = requests.filter(r => r.url.endsWith('/read/unread'))
    expect(asked.map(r => JSON.parse(r.body ?? '{}'))).toEqual([{ from: 6 }])
    st().markRead('c2', 7)
    expect(st().reads.c2.lastRead).toBe(5)
    st().markRead('c2', 8)
    expect(st().reads.c2.lastRead).toBe(8)
  })

  test('leaving the conversation ends the hold', () => {
    st().markUnread('c2', msg(4, { channel_id: 2 }))
    st().releaseUnread('c2')
    st().markRead('c2', 7)
    expect(st().reads.c2.lastRead).toBe(7)
  })

  test("another device's move reaches this one and never moves it forward", () => {
    st().applyWsEvent({
      type: 'read_marked_unread',
      username: 'alice',
      scope: 'c2',
      last_read: 3,
    })
    expect(st().reads.c2.lastRead).toBe(3)
    st().applyWsEvent({
      type: 'read_marked_unread',
      username: 'alice',
      scope: 'c2',
      last_read: 6,
    })
    expect(st().reads.c2.lastRead).toBe(3)
    st().applyWsEvent({ type: 'read_marked_unread', username: 'bob', scope: 'c2', last_read: 1 })
    expect(st().reads.c2.lastRead).toBe(3)
  })
})
