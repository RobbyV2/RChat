import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { createContext, runInContext, runInNewContext } from 'node:vm'
import { IDBFactory } from 'fake-indexeddb'
import fixture from './fixtures/push_sealed_preview.json'

const publicDir = new URL('../../../public/', import.meta.url)
const source = readFileSync(new URL('push-sw.js', publicDir), 'utf8')
const origin = 'https://client.test'
const a = 'a'.repeat(32)
const b = 'b'.repeat(32)

type Prefs = { previews: boolean; covered: boolean; sound: boolean }

interface Setup {
  // The seed in this device's key cache.
  seed?: Uint8Array<ArrayBuffer>
  // Where the worker runs: with WebAssembly, without it, or where its crypto module won't load.
  realm?: 'wasm' | 'js' | 'none'
}

const fromB64u = (s: string) => Uint8Array.from(Buffer.from(s, 'base64url'))

function worker(
  id: string,
  prefs: Prefs | null = {
    previews: false,
    covered: false,
    sound: true,
  },
  historyAvailable = true,
  { seed, realm = 'wasm' }: Setup = {}
) {
  const handlers = new Map<string, (ev: object) => void>()
  const notices: { title: string; options: NotificationOptions }[] = []
  const windows: string[] = []
  const messages: unknown[] = []
  const scope = origin + '/push/' + id + '/'
  const imported: string[] = []
  const held = new Map<string, Response>()
  if (prefs) held.set('rchat-push-device-v1', Response.json(prefs))
  if (seed) held.set('rchat-push-key-v1', new Response(seed))
  const caches = {
    open: async (name: string) => ({
      match: async (at: string) => (at === scope ? held.get(name)?.clone() : undefined),
    }),
    keys: async () => [...held.keys()],
    delete: async (name: string) => held.delete(name),
  }
  const realmGlobals: Record<string, unknown> = {
    URL,
    URLSearchParams,
    TextEncoder,
    TextDecoder,
    atob,
    WebAssembly: realm === 'js' ? undefined : WebAssembly,
    importScripts: (...urls: string[]) => {
      for (const url of urls) {
        if (realm === 'none') throw new Error('NetworkError')
        imported.push(url)
        runInContext(readFileSync(new URL(url, publicDir), 'utf8'), context)
      }
    },
    caches,
    self: {
      location: new URL(origin + '/push-sw.js'),
      registration: {
        scope,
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
  }
  const context = createContext(realmGlobals)
  runInContext(source, context)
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
    held,
    caches,
    notices,
    windows,
    messages,
    imported,
    push: (raw: string) => fire('push', { data: { json: () => JSON.parse(raw) } }),
    click: (path: string) =>
      fire('notificationclick', { notification: { close() {}, data: { path } } }),
    refresh: () => fire('pushsubscriptionchange', {}),
  }
}

test('shell activation retires only obsolete shell caches and keeps sealed previews working', async () => {
  const shell = readFileSync(new URL('sw.js', publicDir), 'utf8')
  const prefs = { previews: true, covered: false, sound: true }
  const payload = JSON.stringify(fixture.payload)
  for (const build of [a, undefined]) {
    const sw = worker(fixture.device, prefs, true, { seed: fromB64u(fixture.seed) })
    const active = build ? 'rchat-shell-' + build : 'rchat-v4'
    for (const name of [
      'rchat-v4',
      'rchat-shell-' + a,
      'rchat-shell-' + b,
      'rchat-shell-other',
      'other',
    ])
      sw.held.set(name, new Response(name))
    const handlers = new Map<string, (event: object) => void>()
    let claimed = false
    runInNewContext(shell, {
      caches: sw.caches,
      indexedDB: new IDBFactory(),
      self: {
        __RCHAT_SHELL_BUILD: build,
        addEventListener: (kind: string, handle: (event: object) => void) =>
          handlers.set(kind, handle),
        clients: {
          claim: () => {
            claimed = true
          },
        },
      },
    })
    await sw.push(payload)
    let done: Promise<void> | undefined
    handlers.get('activate')!({
      waitUntil: (p: Promise<void>) => {
        done = p
      },
    })
    await done
    expect(claimed).toBe(true)
    await sw.push(payload)
    expect(sw.notices.map(n => n.options.body)).toEqual([fixture.preview, fixture.preview])
    expect([...sw.held.keys()]).toEqual([
      'rchat-push-device-v1',
      'rchat-push-key-v1',
      active,
      'rchat-shell-other',
      'other',
    ])
  }
})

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
  const wire = JSON.stringify(fixture.payload)
  const seed = fromB64u(fixture.seed)
  for (const [prefs, body, silent] of [
    [{ previews: true, covered: false, sound: true }, fixture.preview, true],
    [{ previews: false, covered: false, sound: false }, 'New direct message', true],
    [{ previews: true, covered: true, sound: true }, 'New activity', true],
    [null, 'New activity', true],
  ] as const) {
    const sw = worker(fixture.device, prefs, true, { seed })
    await sw.push(wire)
    expect(sw.notices[0].options.body).toBe(body)
    expect(sw.notices[0].options.silent).toBe(silent)
  }
})

test('an older site’s message preview displays its generic fallback', async () => {
  const notice = JSON.stringify({ v: 1, body: 'Message text', fallback: 'New direct message' })
  for (const previews of [true, false]) {
    const sw = worker(a, { previews, covered: false, sound: false })
    await sw.push(notice)
    expect(sw.notices[0].options.body).toBe('New direct message')
  }
})

test('a preview sealed to this device opens with the WebAssembly build or its JavaScript build', async () => {
  const shown = { previews: true, covered: false, sound: true }
  const seed = fromB64u(fixture.seed)
  for (const [realm, imports] of [
    ['wasm', ['wasm/rchat_crypto_sw.js']],
    ['js', ['wasm/rchat_crypto_sw.js', 'wasm/rchat_crypto_sw_js.js']],
  ] as const) {
    const sw = worker(fixture.device, shown, true, { seed, realm })
    expect(sw.imported).toEqual([...imports])
    await sw.push(JSON.stringify(fixture.payload))
    expect(sw.notices[0].options.body).toBe(fixture.preview)
    expect(sw.notices[0].options.tag).toBe(fixture.device + '/' + fixture.payload.tag)
  }
})

test('a preview that does not open shows the notice without it', async () => {
  const shown = { previews: true, covered: false, sound: true }
  const seed = fromB64u(fixture.seed)
  const sealed = fixture.payload.sealed
  const flipped = sealed.slice(0, -2) + (sealed.at(-2) === 'A' ? 'B' : 'A') + sealed.at(-1)
  const other = new Uint8Array(32).fill(1)
  for (const [id, setup, payload] of [
    // No key on this device, or another one.
    [fixture.device, {}, fixture.payload],
    [fixture.device, { seed: other }, fixture.payload],
    // Sealed for another device or another notice, or changed on the way.
    [a, { seed }, fixture.payload],
    [fixture.device, { seed }, { ...fixture.payload, tag: 'message-8' }],
    [fixture.device, { seed }, { ...fixture.payload, sealed: flipped }],
    [fixture.device, { seed }, { ...fixture.payload, sealed: 'not base64!' }],
    // The crypto module did not load.
    [fixture.device, { seed, realm: 'none' }, fixture.payload],
  ] as const) {
    const sw = worker(id, shown, true, setup)
    await sw.push(JSON.stringify(payload))
    expect(sw.notices[0].options.body).toBe('New direct message')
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

test('a browser displays the incoming message when notification history is unavailable', async () => {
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
