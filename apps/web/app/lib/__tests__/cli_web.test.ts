import { expect, test } from 'bun:test'
import {
  clientOnly,
  defaultEndpoints,
  endpointsFrom,
  InstanceConnection,
  shareOrigin,
} from '../instances'
import { cliWeb, hostedPage, privateRecords } from '../platform/web_storage'
import { IDBFactory } from 'fake-indexeddb'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import { cryptoJs } from './helpers/crypto'

test('the static export chooses hosted or private mode before discovering an instance', () => {
  const old = Object.getOwnPropertyDescriptor(globalThis, 'document')
  const previous = process.env.NEXT_PUBLIC_CLIENT_ONLY
  const page = (marker: string) =>
    Object.defineProperty(globalThis, 'document', {
      configurable: true,
      value: {
        head: {
          querySelector: (selector: string) =>
            selector === `meta[name="${marker}"][content="1"]` ? {} : null,
        },
      },
    })
  try {
    process.env.NEXT_PUBLIC_CLIENT_ONLY = 'true'
    page('')
    expect(clientOnly()).toBe(true)
    expect(defaultEndpoints()).toBeNull()
    page('rchat-hosted')
    expect(hostedPage()).toBe(true)
    expect(clientOnly()).toBe(false)
    expect(defaultEndpoints()).not.toBeNull()
    process.env.NEXT_PUBLIC_CLIENT_ONLY = 'false'
    page('rchat-cli-web')
    expect(cliWeb()).toBe(true)
    expect(clientOnly()).toBe(true)
    expect(defaultEndpoints()).toBeNull()
    const remote = 'https://chat.example'
    const home = new InstanceConnection(endpointsFrom(remote, null), null, false, true)
    const privatePage = { protocol: 'http:', origin: 'http://private.localhost:47123' }
    expect(shareOrigin(privatePage, false, home)).toBe(remote)
    page('')
    expect(clientOnly()).toBe(false)
  } finally {
    if (previous === undefined) delete process.env.NEXT_PUBLIC_CLIENT_ONLY
    else process.env.NEXT_PUBLIC_CLIENT_ONLY = previous
    if (old) Object.defineProperty(globalThis, 'document', old)
    else Reflect.deleteProperty(globalThis, 'document')
  }
})

const source = readFileSync(
  new URL('../../../../../crates/cli-core/src/bin/rchat-cli/web/storage.js', import.meta.url),
  'utf8'
).replace("import('/wasm/rchat_crypto_wasm_js.js')", 'roles')

test('the private loader preserves module and inline scripts and waits for blocking scripts', async () => {
  type Script = {
    async: boolean
    type: string
    src: string
    textContent: string
    id: string
    loaded?: () => void
  }
  const inserted: Script[] = []
  const script = (attrs: Record<string, string>, textContent = '') => {
    const attributes = Object.entries(attrs).map(([name, value]) => ({ name, value }))
    return {
      content: { firstElementChild: { attributes, textContent } },
      replaceWith: (node: Script) => inserted.push(node),
    }
  }
  const document = {
    body: { textContent: '' },
    querySelectorAll(selector: string) {
      expect(selector).toBe('template[data-rchat-script]')
      return [
        script({ type: 'module', src: '/docs/page.js' }),
        script({ src: '/blocking.js' }),
        script({ id: 'theme' }, 'setTheme()'),
        script({ type: 'module' }, 'import "./search.js"'),
        script({ async: '', src: '/chunk.js' }),
      ]
    },
    createElement: () => ({
      async: true,
      type: '',
      setAttribute(name: string, value: string) {
        Object.assign(this, { [name]: name === 'async' || value })
      },
      addEventListener(name: string, callback: () => void) {
        if (name === 'load') Object.assign(this, { loaded: callback })
      },
    }),
  }
  const running = runInNewContext(source, {
    document,
    window: {},
    location: { hostname: '192.0.2.1' },
    navigator: {},
    TextDecoder,
    TextEncoder,
  })
  expect(inserted.map(s => s.src)).toEqual(['/blocking.js'])
  inserted[0].loaded!()
  await running
  expect(document.body.textContent).toBe('')
  expect(inserted.map(s => s.src || s.id || s.textContent)).toEqual([
    '/blocking.js',
    'theme',
    '/chunk.js',
    '/docs/page.js',
    'import "./search.js"',
  ])
  expect(inserted[1].textContent).toBe('setTheme()')
  expect(inserted[2].async).toBe(true)
  expect(inserted.slice(3).map(s => [s.type, s.async])).toEqual([
    ['module', false],
    ['module', false],
  ])
})

test('the private page writes only sealed records and ignores a prior occupant’s settings', async () => {
  const roles = await cryptoJs()
  const key = crypto.getRandomValues(new Uint8Array(32))
  const browser = new Map<string, string>()
  let saved = ''
  let tabs = ''
  let reads = 0
  const idb = new IDBFactory()
  const load = async (hostname = 'private.localhost') => {
    const window = {
      sessionStorage: {
        getItem: (name: string) => browser.get(name),
        setItem: (name: string, value: string) => browser.set(name, value),
        removeItem: (name: string) => browser.delete(name),
      },
      localStorage: { getItem: () => 'planted' },
      indexedDB: idb,
      caches: {},
    } as unknown as Window & { __RCHAT_CLI_RECORDS__: Parameters<typeof privateRecords>[0] }
    const body = { textContent: '' }
    let started = false
    const document = {
      body,
      querySelectorAll: () => {
        started = true
        return []
      },
    }
    await runInNewContext(source, {
      window,
      document,
      location: { hostname },
      navigator: {},
      atob,
      btoa,
      TextDecoder,
      TextEncoder,
      Uint8Array,
      roles,
      fetch: async (url: string, options: RequestInit) => {
        reads++
        expect(options.mode).toBe('same-origin')
        expect(options.cache).toBe('no-store')
        expect(options.redirect).toBe('error')
        return new Response(url.endsWith('page-key') ? key : url.endsWith('tabs') ? tabs : saved, {
          headers: { etag: '"v"', 'x-rchat-profile': 'persistent' },
        })
      },
      XMLHttpRequest: class {
        status = 204
        tab = false
        open(method: string, url: string) {
          expect(method).toBe('PUT')
          this.tab = url === '/.rchat-cli/tabs'
          if (!this.tab) expect(url).toBe('/.rchat-cli/secrets')
        }
        setRequestHeader(name: string, value: string) {
          expect(name).toBe('If-Match')
          expect(value).toBe('"v"')
        }
        send(value: Uint8Array) {
          if (this.tab) tabs = Buffer.from(value).toString('base64')
          else saved = Buffer.from(value).toString('base64')
        }
        getResponseHeader() {
          return '"v"'
        }
      },
    })
    return { window, body, started }
  }
  const { window, started } = await load()
  expect(started).toBe(true)
  expect(window.localStorage.getItem('rchat_token')).toBeNull()
  window.localStorage.setItem('rchat_token', 'example private credential')
  window.sessionStorage.setItem('draft', 'sample draft')
  expect(Buffer.from(saved, 'base64').toString()).not.toContain('example private credential')
  expect(browser.size).toBe(1)
  expect(Buffer.from([...browser.values()][0], 'base64').toString()).not.toContain('sample draft')
  const next = await load('127.0.0.1')
  expect(next.window.localStorage.getItem('rchat_token')).toBe('example private credential')
  expect(next.window.sessionStorage.getItem('draft')).toBe('sample draft')
  const records = window.__RCHAT_CLI_RECORDS__
  expect(records).not.toBeUndefined()
  const name = 'rchat_reminders:private account'
  const table = privateRecords(records).open<{ id: string; at: number; note: string }>(name)
  const reminder = { id: 'one', at: 5, note: 'remember tomorrow' }
  await table.put([reminder])
  expect(await privateRecords(next.window.__RCHAT_CLI_RECORDS__).open(name).list()).toEqual([
    reminder,
  ])
  const db = await new Promise<IDBDatabase>((resolve, reject) => {
    const req = records.database()
    req.onsuccess = () => resolve(req.result)
    req.onerror = () => reject(req.error)
  })
  const slot = records.id(name)
  expect(slot).not.toContain('private account')
  const sealed = await new Promise<Uint8Array>((resolve, reject) => {
    const read = db.transaction('tables').objectStore('tables').get(slot)
    read.onsuccess = () => resolve(read.result)
    read.onerror = () => reject(read.error)
  })
  expect(sealed instanceof Uint8Array).toBe(true)
  expect(new TextDecoder().decode(sealed)).not.toContain(reminder.note)
  sealed[0] ^= 1
  db.transaction('tables', 'readwrite').objectStore('tables').put(sealed, slot)
  expect(await table.list()).toEqual([])
  db.close()
  browser.set('rchat-cli-web-v1', saved)
  expect((await load()).window.sessionStorage.getItem('draft')).toBeNull()
  expect(browser.size).toBe(0)
  key[0] ^= 1
  expect((await load()).started).toBe(false)
  key[0] ^= 1
  saved = 'invalid'
  expect((await load()).started).toBe(false)
  reads = 0
  const remote = await load('192.0.2.1')
  expect(reads).toBe(0)
  expect(remote.window.localStorage.getItem('rchat_token')).toBeNull()
})
