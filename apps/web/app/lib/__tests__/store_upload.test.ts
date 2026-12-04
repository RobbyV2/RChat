import { flush } from './helpers/test_clock'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { client } from '../client/client'
import { useStore, resetSessionCaches } from '../store'
import type { MediaRef } from '../api/gen'
import { me, memoryStorage, msg, serverDetail, user } from './fixtures'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

const st = () => useStore.getState()
const realFetch = globalThis.fetch
const realWindow = (globalThis as { window?: unknown }).window
const realUpload = client.shown().api.uploadMedia
const tick = async () => {
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
  await flush()
  for (let i = 0; i < 10; i += 1) await Promise.resolve()
}

// One upload the test holds open: what the client was given, and how it ends.
interface Held {
  name: string
  signal: AbortSignal | undefined
  sent: (bytes: number, total: number) => void
  finish: () => void
  fail: (why: string) => void
}

let uploads: Held[] = []
let posted: string[] = []
let nextId = 50

const attach = (name: string) =>
  useStore.setState({
    pending: {
      c77: {
        file: new File(['x'.repeat(100)], name),
        spoiler: false,
        mode: 'server',
        scope: 'c77',
      },
    },
  })
const rows = () => (st().outbox.c77 ?? []).map(o => [o.msg.content, o.status, o.upload ?? null])

beforeEach(() => {
  memoryStorage.clear()
  Object.assign(globalThis, { localStorage: memoryStorage })
  ;(globalThis as { window?: unknown }).window = {
    location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
    history: { state: null, pushState: () => {}, replaceState: () => {} },
  }
  resetSessionCaches()
  uploads = []
  posted = []
  nextId = 50
  client.shown().api.uploadMedia = (file, _place, how = {}) =>
    new Promise<MediaRef>((resolve, reject) => {
      const held: Held = {
        name: file.name,
        signal: how.signal,
        sent: (bytes, total) => how.sent?.(bytes, total),
        finish: () =>
          resolve({
            id: 'm' + uploads.indexOf(held),
            filename: file.name,
            size: file.size,
          } as MediaRef),
        fail: why => reject(new Error(why)),
      }
      how.signal?.addEventListener('abort', () => reject(new Error("Can't reach the server")))
      uploads.push(held)
    })
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input).replace(/^https?:\/\/[^/]+/, '')
    if (init?.method === 'POST' && url === '/api/channels/77/messages') {
      const { content } = JSON.parse(String(init.body)) as { content: string }
      posted.push(content)
      nextId += 1
      return new Response(
        writeJson(msg(nextId, { channel_id: 77, author: user('bob'), content })),
        {
          status: 200,
        }
      )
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
    view: { kind: 'channel', server: 's', channelId: 77 },
    servers: {
      s: serverDetail('s', {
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
    messages: { c77: [] },
    outbox: {},
    pending: {},
    slowPosts: {},
    panel: null,
  })
})

afterEach(() => {
  globalThis.fetch = realFetch
  client.shown().api.uploadMedia = realUpload
  ;(globalThis as { window?: unknown }).window = realWindow
})

describe('a send with a file on its way up', () => {
  test('its row shows each new percent, and the send goes out once the file is up', async () => {
    attach('a.png')
    st().sendMessage('photo')
    await tick()
    expect(rows()).toEqual([['photo', 'sending', null]])
    uploads[0].sent(30, 100)
    expect(rows()).toEqual([['photo', 'sending', { sent: 30, total: 100 }]])
    const shown = st().outbox.c77
    uploads[0].sent(30.4, 100)
    expect(st().outbox.c77).toBe(shown)
    uploads[0].sent(100, 100)
    expect(rows()).toEqual([['photo', 'sending', { sent: 100, total: 100 }]])
    uploads[0].finish()
    await tick()
    expect(posted).toEqual(['photo'])
    expect(st().outbox.c77).toBeUndefined()
    expect(st().messages.c77?.map(m => m.content)).toEqual(['photo'])
  })

  test('cancelled midway it stops the upload, posts nothing, and the next send goes on', async () => {
    attach('a.png')
    st().sendMessage('photo')
    st().sendMessage('after')
    await tick()
    uploads[0].sent(40, 100)
    const [photo] = st().outbox.c77 ?? []
    st().cancelOutgoing('c77', photo.tempId)
    expect(uploads[0].signal?.aborted).toBe(true)
    await tick()
    expect(posted).toEqual(['after'])
    expect(st().outbox.c77).toBeUndefined()
    expect(st().messages.c77?.map(m => m.content)).toEqual(['after'])
    expect([st().toast, st().error]).toEqual([null, null])
  })

  test('cancelled before its turn it never uploads', async () => {
    attach('a.png')
    st().sendMessage('first')
    attach('b.png')
    st().sendMessage('second')
    await tick()
    expect(rows().map(r => r[1])).toEqual(['sending', 'queued'])
    const [, second] = st().outbox.c77 ?? []
    st().cancelOutgoing('c77', second.tempId)
    uploads[0].finish()
    await tick()
    expect(uploads.map(u => u.name)).toEqual(['a.png'])
    expect(posted).toEqual(['first'])
    expect(st().outbox.c77).toBeUndefined()
  })

  test('once the file is up the send goes out whole: a cancel then changes nothing', async () => {
    attach('a.png')
    st().sendMessage('photo')
    await tick()
    uploads[0].sent(100, 100)
    const [photo] = st().outbox.c77 ?? []
    uploads[0].finish()
    // The file is up and the message is on its way: the row has no upload left to stop.
    await Promise.resolve()
    await Promise.resolve()
    st().cancelOutgoing('c77', photo.tempId)
    await tick()
    expect(uploads[0].signal?.aborted).toBe(false)
    expect(posted).toEqual(['photo'])
    expect(st().messages.c77?.map(m => m.content)).toEqual(['photo'])
  })

  test('an upload that fails keeps the row to send again or delete', async () => {
    attach('a.png')
    st().sendMessage('photo')
    await tick()
    uploads[0].sent(10, 100)
    uploads[0].fail('The upload stopped sending data')
    await tick()
    expect(rows()).toEqual([['photo', 'failed', null]])
    expect(posted).toEqual([])
    const [photo] = st().outbox.c77 ?? []
    st().retryOutgoing('c77', photo.tempId)
    await tick()
    expect(uploads.length).toBe(2)
    uploads[1].finish()
    await tick()
    expect(posted).toEqual(['photo'])
    expect(st().outbox.c77).toBeUndefined()
  })
})
