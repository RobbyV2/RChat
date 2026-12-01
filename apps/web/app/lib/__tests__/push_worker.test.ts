import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../../../public/push-sw.js', import.meta.url), 'utf8')
const origin = 'https://client.test'
const a = 'a'.repeat(32)
const b = 'b'.repeat(32)

function worker(
  id: string,
  prefs: { previews: boolean; covered: boolean; sound: boolean } | null = {
    previews: false,
    covered: false,
    sound: true,
  },
  historyAvailable = true
) {
  const handlers = new Map<string, (ev: object) => void>()
  const notices: { title: string; options: NotificationOptions }[] = []
  const windows: string[] = []
  const messages: unknown[] = []
  runInNewContext(source, {
    URL,
    URLSearchParams,
    caches: {
      open: async () => ({
        match: async (scope: string) =>
          scope === origin + '/push/' + id + '/' && prefs ? Response.json(prefs) : undefined,
      }),
    },
    self: {
      location: new URL(origin + '/push-sw.js'),
      registration: {
        scope: origin + '/push/' + id + '/',
        getNotifications: async () => {
          if (!historyAvailable) throw new Error('Notification history is unavailable.')
          return notices.map(n => ({
            ...n.options,
            close: () => notices.splice(notices.indexOf(n), 1),
          }))
        },
        showNotification: async (title: string, options: NotificationOptions) => {
          notices.push({ title, options })
        },
      },
      addEventListener: (kind: string, handle: (ev: object) => void) => handlers.set(kind, handle),
      clients: {
        openWindow: async (url: string) => {
          windows.push(url)
        },
        matchAll: async () => [{ postMessage: (msg: unknown) => messages.push(msg) }],
      },
    },
  })
  async function fire(kind: string, event: object) {
    let done
    handlers.get(kind)!({
      ...event,
      waitUntil: (p: Promise<void>) => {
        done = p
      },
    })
    await done
  }
  return {
    notices,
    windows,
    messages,
    push: (raw: string) => fire('push', { data: { json: () => JSON.parse(raw) } }),
    click: (path: string) =>
      fire('notificationclick', { notification: { close() {}, data: { path } } }),
    refresh: () => fire('pushsubscriptionchange', {}),
  }
}

test('two accounts keep separate notification tags, click destinations and subscription refreshes', async () => {
  for (const id of [a, b]) {
    const sw = worker(id)
    const path = '/s/' + encodeURIComponent('room 🚀') + '/21/t/31/95/'
    await sw.push(
      JSON.stringify({
        v: 1,
        title: 'Remote name',
        body: 'New messages',
        silent: true,
        tag: 'dm',
        path,
      })
    )
    expect(sw.notices).toEqual([
      {
        title: 'RChat',
        options: {
          body: 'New messages',
          silent: true,
          tag: id + '/dm',
          icon: '/icons/icon_192.png',
          data: { path },
        },
      },
    ])
    await sw.click(path)
    const launched = new URL(sw.windows[0])
    expect(launched.origin).toBe(origin)
    expect(launched.pathname + launched.search).toBe('/')
    expect(Object.fromEntries(new URLSearchParams(launched.hash.slice(1)))).toEqual({
      'push-device': id,
      to: path,
    })
    await sw.refresh()
    expect(sw.messages).toEqual([{ kind: 'push-subscription-changed', device: id }])
  }
})

test('a local change to previews, sound or streamer mode covers a notification already in flight', async () => {
  const wire = JSON.stringify({
    v: 1,
    body: 'Person: secret',
    fallback: 'New direct message',
    path: '/dm/2/5/',
  })
  for (const [prefs, body, silent] of [
    [{ previews: true, covered: false, sound: true }, 'Person: secret', false],
    [{ previews: false, covered: false, sound: false }, 'New direct message', true],
    [{ previews: true, covered: true, sound: true }, 'New activity', false],
    [null, 'New activity', false],
  ] as const) {
    const sw = worker(a, prefs)
    await sw.push(wire)
    expect(sw.notices[0].options.body).toBe(body)
    expect(sw.notices[0].options.silent).toBe(silent)
  }
})

test('read acknowledgments carried with a visible notification clear only earlier alerts in that conversation', async () => {
  const sw = worker(a)
  for (const [id, path] of [
    [1, '/dm/2/1/'],
    [2, '/dm/8/2/'],
    [3, '/dm/2/t/8/3/'],
    [4, '/dm/2/4/'],
  ] as const) {
    await sw.push(JSON.stringify({ v: 1, tag: 'message-' + id, path }))
  }
  await sw.push(JSON.stringify({ v: 1, tag: 'message-9', path: '/dm/2/9/', read_through: 3 }))
  expect(sw.notices.map(n => n.options.tag)).toEqual([2, 3, 4, 9].map(id => a + '/message-' + id))
})

test('a browser with unavailable notification history still displays the incoming message', async () => {
  const sw = worker(a, null, false)
  await sw.push(JSON.stringify({ v: 1, tag: 'message-8', path: '/dm/5/8/', read_through: 7 }))
  expect(sw.notices).toHaveLength(1)
  expect(sw.notices[0].options.tag).toBe(a + '/message-8')
})

test('unreadable payloads, external URLs and account-prefixed or admin routes open this account’s home', async () => {
  const sw = worker(a)
  await sw.push('not JSON')
  expect(sw.notices[0].options.data.path).toBe('/')
  expect(sw.notices[0].options.body).toBe('New activity')
  for (const path of [
    'https://somewhere.test/dm/4/',
    '//somewhere.test',
    '/@alice@server/dm/1/',
    '/admin/',
    '/dm/2/?url=other',
    '/dm/1/\\evil',
  ]) {
    await sw.click(path)
    const destination = new URL(sw.windows.at(-1)!)
    expect(destination.origin).toBe(origin)
    expect(new URLSearchParams(destination.hash.slice(1)).get('to')).toBe('/')
  }
  const invalid = worker('root')
  await invalid.push('{}')
  await invalid.click('/dm/1/')
  await invalid.refresh()
  expect(invalid.notices.length + invalid.windows.length + invalid.messages.length).toBe(0)
})
