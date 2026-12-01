import { flush } from './helpers/test_clock'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { previewServer, useStore } from '../store'
import {
  activeForward,
  clipOf,
  forwardKey,
  forwardValue,
  parseForward,
  FORWARD_FILES_UNSUPPORTED,
} from '../forward'
import type { Message } from '../types'
import { me, media, memoryStorage, msg, serverAnswer, until, user } from './fixtures'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

const st = () => useStore.getState()
const realFetch = globalThis.fetch
const realWindow = (globalThis as { window?: unknown }).window
let posts: { url: string; body: Record<string, unknown> }[] = []
let status = 200
let located: Record<string, unknown> | null = null
let joins: string[] = []
let hidden: unknown = null
let joinStatus = 401
let joinError = 'Password required'
const tick = async () => {
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
  await flush()
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
}

const source = msg(40, {
  channel_id: 77,
  author: user('carol'),
  content: 'look at this',
  created_at: 7,
})

beforeEach(() => {
  memoryStorage.clear()
  Object.assign(globalThis, { localStorage: memoryStorage })
  ;(globalThis as { window?: unknown }).window = {
    location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
    history: { state: null, pushState: () => {}, replaceState: () => {} },
  }
  posts = []
  status = 200
  located = null
  joins = []
  hidden = null
  joinStatus = 401
  joinError = 'Password required'
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input).replace(/^https?:\/\/[^/]+/, '')
    if (url.includes('/location')) {
      return located
        ? new Response(writeJson(located), { status: 200 })
        : new Response(writeJson({ error: 'Not found' }), { status: 404 })
    }
    if (hidden && url === '/api/servers/lounge')
      return new Response(writeJson(hidden), { status: 200 })
    if (init?.method === 'POST' && url.endsWith('/join')) {
      joins.push(url)
      return new Response(writeJson({ error: joinError }), { status: joinStatus })
    }
    if (init?.method === 'POST' && url.endsWith('/messages')) {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>
      posts.push({ url, body })
      if (status !== 200)
        return new Response(writeJson({ error: 'Cannot forward that message' }), { status })
      const sent: Message = msg(50, {
        author: user('bob'),
        content: 'look at this',
        forward: {
          author: user('carol'),
          created_at: 7,
          source_id: 40,
          origin: 'Direct message',
          dropped: null,
          origin_channel: null,
          origin_channel_id: null,
          origin_server: null,
          origin_server_channel: null,
        },
      })
      return new Response(writeJson(sent), { status: 200 })
    }
    return new Response(writeJson([]), { status: 200 })
  }) as typeof fetch
  useStore.setState({
    me: me('bob', {
      servers: [
        {
          name: 's',
          display_name: 's',
          creator: null,
          is_admin: false,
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
    toast: null,
    activeDialog: null,
    forwardClip: null,
    forwardShowSource: null,
    view: { kind: 'channel', server: 's', channelId: 77 },
    servers: {
      s: serverAnswer('s', {
        channels: [
          {
            id: 77,
            name: 'general',
            kind: 'text',
            slowmode_seconds: 0,
            category_id: null,
            my_perms: null,
            topic: null,
          },
        ],
      }),
    },
    messages: { c77: [msg(9)] },
    outbox: {},
    panel: null,
  })
})

afterEach(() => {
  globalThis.fetch = realFetch
  ;(globalThis as { window?: unknown }).window = realWindow
})

describe('sending a forward', () => {
  test('the attachment choice survives reload, stays independent of the source, and fails closed on older sites', async () => {
    const before = st().instance
    try {
      useStore.setState({ instance: null })
      st().copyForward({ ...source, media: media() })
      st().setForwardShowSource('c77', true)
      st().setForwardAttachments(false)
      expect(st().forwardShowSource).toEqual({ key: 'c77', on: true })
      const savedClip = forwardValue(st().forwardClip)
      expect(JSON.parse(savedClip!).v).toBe(3)
      expect(parseForward(savedClip)?.include_attachments).toBe(false)
      useStore.setState({ forwardClip: null })
      st().reloadForward()
      expect(activeForward(st().forwardClip)?.include_attachments).toBe(false)
      st().sendForward('c77', true)
      await tick()
      expect(posts).toEqual([])
      expect(st().toast?.text).toBe(FORWARD_FILES_UNSUPPORTED)
      useStore.setState({
        instance: {
          ...before,
          features: { ...before?.features, forward_attachment_choice: true },
        } as NonNullable<typeof before>,
      })
      st().sendForward('c77', false)
      await tick()
      expect(posts.map(p => p.body)).toEqual([
        { content: '', forward_of: 40, include_attachments: false, show_source: false },
      ])
      st().copyForward({ ...source, media: media() })
      expect(activeForward(st().forwardClip)?.include_attachments).toBeUndefined()
      expect(JSON.parse(forwardValue(st().forwardClip)!).v).toBe(1)
    } finally {
      useStore.setState({ instance: before })
    }
  })

  test('a copied forward rechecks the source and destination before sending', async () => {
    const server = st().servers.s
    const original = server.channels[0]
    const other = { ...original, id: 78, name: 'next' }
    const switches = (sourceOn: boolean, destinationOn: boolean) =>
      useStore.setState({
        servers: {
          s: {
            ...server,
            channels: [
              { ...original, features: [{ key: 'forwarding', on: sourceOn }] },
              { ...other, features: [{ key: 'forwarding', on: destinationOn }] },
            ],
          },
        },
      })
    switches(true, true)
    st().copyForward(source)
    expect(activeForward(st().forwardClip)?.id).toBe(source.id)
    for (const [from, to] of [
      [false, true],
      [true, false],
    ]) {
      switches(from, to)
      st().sendForward('c78')
      await tick()
      expect(posts).toEqual([])
      expect(activeForward(st().forwardClip)?.id).toBe(source.id)
    }
    switches(false, true)
    st().clearForward()
    st().copyForward(source)
    expect(st().forwardClip).toBeNull()
  })

  test('posts only forward_of, then clears the clipboard and toasts', async () => {
    st().copyForward(source)
    st().sendForward('c77')
    st().sendForward('c77')
    await tick()
    expect(posts).toEqual([
      { url: '/api/channels/77/messages', body: { content: '', forward_of: 40 } },
    ])
    expect(st().forwardClip).toBeNull()
    expect(memoryStorage.getItem(forwardKey('bob'))).toBeNull()
    expect(st().toast?.text).toBe('Forwarded to #general')
    expect(st().messages.c77?.some(m => m.id === 50 && m.forward?.source_id === 40)).toBe(true)
  })

  test('sends whether the copy names where the original is, when the bar chose', async () => {
    st().copyForward(source)
    st().sendForward('c77', false)
    await tick()
    st().copyForward(source)
    st().sendForward('d3', true)
    await tick()
    expect(posts).toEqual([
      {
        url: '/api/channels/77/messages',
        body: { content: '', forward_of: 40, show_source: false },
      },
      { url: '/api/dms/3/messages', body: { content: '', forward_of: 40, show_source: true } },
    ])
  })

  test("the choice of where it's from holds for one clip in one draft", () => {
    st().setForwardShowSource('c77', true)
    expect(st().forwardShowSource).toBeNull()
    st().copyForward(source)
    st().setForwardShowSource('c77', false)
    expect(st().forwardShowSource).toEqual({ key: 'c77', on: false })
    st().setForwardShowSource('d3', true)
    expect(st().forwardShowSource).toEqual({ key: 'd3', on: true })
    st().copyForward(msg(41, { channel_id: 77 }))
    expect(st().forwardShowSource).toBeNull()
    st().setForwardShowSource('c77', true)
    st().clearForward()
    expect(st().forwardShowSource).toBeNull()
    expect(memoryStorage.getItem(forwardKey('bob'))).toBeNull()
  })

  test('a failed forward keeps the clipboard', async () => {
    status = 400
    st().copyForward(source)
    st().sendForward('c77')
    await tick()
    expect(activeForward(st().forwardClip)?.id).toBe(40)
    expect(st().outbox.c77?.[0]?.status).toBe('failed')
  })

  test('a forward sent while another was copied keeps the newer one', async () => {
    st().copyForward(source)
    st().sendForward('d3')
    useStore.setState({ forwardClip: clipOf(msg(41, { channel_id: 77 })) })
    await tick()
    expect(posts[0]?.url).toBe('/api/dms/3/messages')
    expect(activeForward(st().forwardClip)?.id).toBe(41)
  })
})

describe('the shared message and link clipboard', () => {
  const path = '/s/s/77/40/'
  test('a copied message link can forward, and a forward can become an address', async () => {
    st().copyPlaceClip(path, source)
    const link = st().forwardClip
    expect(link?.kind === 'link' && link.message?.id).toBe(source.id)
    expect(activeForward(link)).toBeNull()
    st().sendForward('c77')
    expect(posts).toEqual([])
    useStore.setState({ forwardClip: null })
    st().reloadForward()
    st().forwardCopiedLink()
    const copy = activeForward(st().forwardClip)!
    expect(copy.id).toBe(source.id)
    expect(await st().forwardLinkPath(copy)).toBe(path)
    st().copyPlaceClip(path)
    expect(await st().forwardLinkPath(copy)).toBeNull()
    st().clearForward()
    expect(memoryStorage.getItem(forwardKey('bob'))).toBeNull()
  })

  test('a saved link keeps its attachment exclusion when it becomes a forward', () => {
    const clip = {
      ...clipOf({ ...source, media: media() }),
      path,
      include_attachments: false as const,
    }
    st().copyPlaceClip(path, clip)
    const stored = memoryStorage.getItem(forwardKey('bob'))
    expect(JSON.parse(stored!).v).toBe(3)
    useStore.setState({ forwardClip: null })
    st().reloadForward()
    st().forwardCopiedLink()
    expect(activeForward(st().forwardClip)?.include_attachments).toBe(false)
  })

  test('an older stored forward resolves its original thread address through the viewer', async () => {
    const clip = clipOf(source, 's')
    memoryStorage.setItem(forwardKey('bob'), JSON.stringify({ v: 1, clip }))
    st().reloadForward()
    const old = activeForward(st().forwardClip)!
    expect(old.path).toBeUndefined()
    located = { channel_id: 77, dm_id: null, server: 's', shown: null, thread_root_id: 10 }
    expect(await st().forwardLinkPath(old)).toBe('/s/s/77/t/10/40/')
    located = null
    expect(await st().forwardLinkPath(old)).toBeNull()
  })

  test('losing permission preserves the address and prevents forwarding', () => {
    st().copyPlaceClip(path, source)
    const server = st().servers.s
    useStore.setState({
      servers: {
        s: {
          ...server,
          channels: server.channels.map(ch => ({
            ...ch,
            features: [{ key: 'forwarding', on: false }],
          })),
        },
      },
    })
    st().forwardCopiedLink()
    expect(st().forwardClip?.kind).toBe('link')
    st().copyPlaceClip(path, source)
    expect(st().forwardClip).toEqual({ kind: 'link', path })
    st().sendForward('c77')
    expect(posts).toEqual([])
  })

  test('copying a readable link adds its source only while that link is current', async () => {
    const older = Promise.withResolvers<Message>()
    const newer = Promise.withResolvers<Message>()
    st().copyPlaceClip(path, () => older.promise)
    const dm = msg(9, { dm_id: 8, channel_id: null })
    st().copyPlaceClip('/dm/8/9/', () => newer.promise)
    older.resolve(source)
    await tick()
    expect(st().forwardClip).toEqual({ kind: 'link', path: '/dm/8/9/' })
    newer.resolve(dm)
    await tick()
    st().forwardCopiedLink()
    expect(activeForward(st().forwardClip)?.id).toBe(dm.id)
  })

  test('a delayed source lookup cannot replace a newer copy or a dismissal', async () => {
    for (const [i, action] of ['copy', 'dismiss', 'forward'].entries()) {
      const started = Promise.withResolvers<void>()
      const answer = Promise.withResolvers<Response>()
      globalThis.fetch = (async () => {
        started.resolve()
        return answer.promise
      }) as typeof fetch
      const origin = 5000 + i
      const quoted = msg(source.id, {
        channel_id: 77,
        forward: {
          author: user('carol'),
          created_at: 7,
          source_id: origin,
          origin: null,
          dropped: null,
          origin_channel: null,
          origin_channel_id: null,
          origin_server: null,
          origin_server_channel: null,
        },
      })
      if (action === 'forward') st().copyForward(quoted)
      else st().copyPlaceClip(path, quoted)
      await started.promise
      if (action === 'dismiss') st().clearForward()
      else st().copyPlaceClip('/dm/8/')
      answer.resolve(new Response(writeJson({ error: 'Not found' }), { status: 404 }))
      await tick()
      expect(st().forwardClip).toEqual(
        action === 'dismiss' ? null : { kind: 'link', path: '/dm/8/' }
      )
    }
  })
})

describe('opening the original', () => {
  const copy = msg(50, {
    forward: {
      author: user('carol'),
      created_at: 7,
      source_id: 40,
      origin: null,
      dropped: null,
      origin_channel: null,
      origin_channel_id: null,
      origin_server: null,
      origin_server_channel: null,
    },
  })

  test('an unreadable original gives a neutral toast, never an error or prompt', async () => {
    await st().openForward(copy)
    expect(st().toast?.text).toBe("You can't open this message")
    expect(st().error).toBeNull()
    expect(st().activeDialog).toBeNull()
  })
})

describe('previewServer', () => {
  test('is the open server only while not a member', () => {
    expect(previewServer(st())).toBeNull()
    useStore.setState({ view: { kind: 'channel', server: 'other', channelId: 2 } })
    expect(previewServer(st())).toBe('other')
    useStore.setState({ view: { kind: 'dm', dmId: 1 } })
    expect(previewServer(st())).toBeNull()
    useStore.setState({ view: { kind: 'channel', server: 'other', channelId: 2 }, guest: true })
    expect(previewServer(st())).toBeNull()
  })
})

describe('leaving a preview', () => {
  const lounge = () =>
    serverAnswer('lounge', {
      channels: [
        {
          id: 88,
          name: 'lobby',
          kind: 'text',
          slowmode_seconds: 0,
          category_id: null,
          my_perms: null,
          topic: null,
        },
      ],
    })
  const previewing = () =>
    useStore.setState({
      view: { kind: 'channel', server: 'lounge', channelId: 88 },
      servers: { ...st().servers, lounge: lounge() },
      messages: { ...st().messages, c88: [msg(60, { channel_id: 88 })] },
    })

  test('a deleted last channel forgets the previewed server', () => {
    previewing()
    expect(previewServer(st())).toBe('lounge')
    st().applyWsEvent({ type: 'channel_deleted', server: 'lounge', channel_id: 88 })
    expect(st().view).toBeNull()
    expect(st().servers.lounge).toBeUndefined()
    expect(st().messages.c88).toBeUndefined()
    expect(Object.keys(st().servers)).toEqual(['s'])
  })

  test('losing sight of every channel forgets the previewed server', async () => {
    previewing()
    hidden = serverAnswer('lounge', { channels: [] })
    st().applyWsEvent({ type: 'channel_perms_changed', server: 'lounge', channel_id: 88 })
    await until(() => st().view === null)
    expect(st().view).toBeNull()
    expect(st().servers.lounge).toBeUndefined()
    expect(st().messages.c88).toBeUndefined()
  })
})

describe('joining from the preview tile', () => {
  test('a server that wants a password opens the join dialog with its name', async () => {
    await st().joinPreview('lounge')
    expect(joins).toEqual(['/api/servers/lounge/join'])
    expect(st().activeDialog).toEqual({ kind: 'add_server', join: 'lounge', locked: true })
    expect(st().error).toBeNull()
  })

  test('other failures show the error', async () => {
    joinStatus = 403
    joinError = 'You are banned from this server'
    await st().joinPreview('lounge')
    expect(st().activeDialog).toBeNull()
    expect(st().error).toBe('You are banned from this server')
  })
})
