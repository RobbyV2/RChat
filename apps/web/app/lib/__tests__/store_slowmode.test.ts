import { flush, testClock } from './helpers/test_clock'
import { hostedSlowMode, restoreSlowPosts, sendChannelPost } from '../hosted_slowmode'
import { client } from '../client/client'
import { clipOf } from '../forward'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { resetSessionCaches, useStore } from '../store'
import { me, memoryStorage, msg, serverDetail, textChannel, user } from './fixtures'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

const st = () => useStore.getState()
const realFetch = globalThis.fetch
const realWindow = (globalThis as { window?: unknown }).window
let threadHistory: ReturnType<typeof msg>[] = []
let posts = 0
let reply: { status: number; body: unknown } = { status: 200, body: null }
const tick = async () => {
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
  await flush()
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
}

const setup = (slowmode: number, admin = false) =>
  useStore.setState({
    me: me('bob', {
      servers: [
        {
          name: 's',
          display_name: 's',
          creator: null,
          is_admin: admin,
          banner_color: null,
          icon_image: null,
          icon_kind: 'identicon' as const,
          name_color: null,
          profiles_mode: 'all' as const,
          timed_out_remaining: null,
          timed_out_until: null,
        },
      ],
    }),
    token: Secret.of('t'),
    guest: false,
    error: null,
    view: { kind: 'channel', server: 's', channelId: 77 },
    servers: {
      s: serverDetail('s', {
        channels: [
          {
            id: 77,
            name: 'general',
            kind: 'text',
            slowmode_seconds: slowmode,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
      }),
    },
    messages: { c77: [msg(9, { channel_id: 77 })] },
    outbox: {},
    slowPosts: {},
    panel: null,
  })

beforeEach(() => {
  resetSessionCaches()
  posts = 0
  threadHistory = []
  memoryStorage.clear()
  Object.assign(globalThis, { localStorage: memoryStorage })
  ;(globalThis as { window?: unknown }).window = {
    location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
    history: { state: null, pushState: () => {}, replaceState: () => {} },
  }
  reply = { status: 200, body: msg(50, { channel_id: 77, author: user('bob'), content: 'hi' }) }
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input).replace(/^https?:\/\/[^/]+/, '')
    if (
      init?.method === 'POST' &&
      (url === '/api/channels/77/messages' || url === '/api/messages/9/thread')
    ) {
      posts++
      return new Response(writeJson(reply.body), { status: reply.status })
    }
    if (url.split('?')[0] === '/api/messages/9/thread')
      return new Response(writeJson(threadHistory), { status: 200 })
    return new Response(writeJson([]), { status: 200 })
  }) as typeof fetch
})

afterEach(() => {
  resetSessionCaches()
  globalThis.fetch = realFetch
  ;(globalThis as { window?: unknown }).window = realWindow
})

describe('slow mode countdown', () => {
  const deadline = (key = 'c77') => hostedSlowMode(st(), key).slowUntil
  const now = 1_800_000_000_000

  test('channel, thread, forward and poll share an in-flight send and wait', async () => {
    const time = testClock(now)
    setup(30)
    const root = st().messages.c77[0]
    const clip = clipOf(root, 's')
    useStore.setState({ panel: { kind: 'thread', root }, forwardClip: clip })
    st().sendMessage('hi')
    st().sendThreadMessage('reply')
    st().sendForward('t9')
    expect(
      await st().createPoll({ kind: 'thread', id: 9 }, { question: 'Lunch?', kind: 'yes_no' })
    ).toBe('Slow mode: 0:30')
    await tick()
    expect(posts).toBe(1)
    expect(st().outbox).toEqual({})
    expect(st().forwardClip).toBe(clip)
    expect(deadline('t9')).toBe(now + 30_000)
    expect(restoreSlowPosts(client.shown(), 'bob')[77].sent).toBe(now)
    expect(restoreSlowPosts(client.shown(), 'alice')).toEqual({})
    time.advance(30_000)
    st().sendThreadMessage('ready')
    await tick()
    expect(posts).toBe(2)
    expect(deadline()).toBe(time.now() + 30_000)
  })

  test('wait follows channel interval and bypass permission', async () => {
    testClock(now)
    setup(30, true)
    st().sendMessage('hi')
    await tick()
    expect(hostedSlowMode(st(), 'c77')).toEqual({ slowSeconds: 30, slowExempt: true, slowUntil: 0 })
    useStore.setState(s => ({
      servers: { s: { ...s.servers.s, channels: [{ ...textChannel(77), slowmode_seconds: 0 }] } },
    }))
    expect(deadline()).toBe(0)
  })

  test('loaded and live messages apply the latest own post across a channel and its threads', async () => {
    testClock(now)
    setup(30)
    const row = (id: number, seconds: number, who = 'bob', kind = 'user') =>
      msg(id, { channel_id: 77, author: user(who), created_at: now / 1000 - seconds, kind })
    const root = st().messages.c77[0]
    threadHistory = [
      row(10, 20),
      row(11, 8, 'bob', 'poll'),
      row(12, 2, 'bob', 'join'),
      row(13, 1, 'alice'),
    ]
    await st().openThread(root)
    expect(deadline('t9')).toBe(now + 22_000)
    st().applyWsEvent({
      type: 'message',
      server: 's',
      channel_id: 77,
      dm_id: null,
      dm_users: null,
      message: { ...row(14, 3), thread_root_id: root.id },
    })
    expect(deadline()).toBe(now + 27_000)
    useStore.setState(s => ({
      servers: { s: { ...s.servers.s, channels: [{ ...textChannel(77), slowmode_seconds: 10 }] } },
    }))
    expect(deadline('t9')).toBe(now + 7_000)
    expect(deadline('d77')).toBe(0)
    threadHistory = [row(10, 20)]
    await st().openThread(root)
    expect(deadline()).toBe(now + 7_000)
  })

  test('guests restore their own successful posts and account changes do not inherit them', async () => {
    testClock(now)
    setup(30)
    const account = client.shown()
    useStore.setState({ guest: true, me: null })
    await sendChannelPost(account, 'c77', async () => true)
    const guest = restoreSlowPosts(account, null)
    expect(guest[77].sent).toBe(now)
    expect(restoreSlowPosts(account, 'bob')).toEqual({})
    expect(deadline()).toBe(now + 30_000)
    expect(hostedSlowMode(st(), 'c77').slowExempt).toBe(false)
  })

  test('a thread refusal survives reload and releases the pending send', async () => {
    const time = testClock(now)
    setup(30)
    useStore.setState({ panel: { kind: 'thread', root: st().messages.c77[0] } })
    reply = { status: 429, body: { error: 'Slow mode: wait 12s' } }
    st().sendThreadMessage('hi')
    await tick()
    expect(deadline()).toBe(now + 12_000)
    const account = client.shown()
    setup(30)
    useStore.setState({ slowPosts: restoreSlowPosts(account, 'bob') })
    st().sendMessage('early')
    await tick()
    expect(posts).toBe(1)
    time.advance(12_000)
    reply = { status: 400, body: { error: 'Invalid message' } }
    st().sendMessage('hi')
    await tick()
    expect(posts).toBe(2)
    expect(deadline()).toBe(0)
    expect(st().slowPosts[77]?.pending).toBeUndefined()
  })
})
