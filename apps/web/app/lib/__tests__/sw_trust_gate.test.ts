import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../../../public/sw.js', import.meta.url), 'utf8')
const origin = 'https://rchat.test'

// The service worker with a fetch that answers `answer`, and the cache it keeps.
function worker(
  answer: (key: Request | string, options?: RequestInit) => Response,
  files: string[] = []
) {
  const handlers = new Map()
  const kept = new Map<string, Response>()
  const lifetime: Promise<void>[] = []
  let ready = false
  const cache = {
    match: async (key: Request | string) => {
      const response = kept.get(typeof key === 'string' ? key : key.url)
      // The install handler seeds entries by URL, without an Origin request header.
      if (
        typeof key !== 'string' &&
        key.headers.has('Origin') &&
        response?.headers.get('Vary')?.toLowerCase().includes('origin')
      )
        return undefined
      return response
    },
    put: async (key: Request | string, res: Response) => {
      kept.set(typeof key === 'string' ? key : key.url, res)
    },
  }
  const caches = {
    open: async () => cache,
    match: async (key: Request | string, options: { cacheName: string }) => {
      if (options.cacheName !== 'rchat-v4') throw new Error('Missing shell cache name')
      return cache.match(key)
    },
  }
  runInNewContext(source, {
    self: {
      __RCHAT_SHELL_FILES: files,
      skipWaiting: () => {
        ready = true
      },
      location: new URL(origin),
      addEventListener: (kind: string, handle: unknown) => handlers.set(kind, handle),
      Headers,
    },
    caches,
    fetch: async (key: Request | string, options?: RequestInit) => answer(key, options),
    URL,
    Response,
    Headers,
    TextEncoder,
    TransformStream,
    crypto,
    Date,
    setTimeout: () => 1,
    clearTimeout: () => {},
  })
  async function requestAsset(request: Request) {
    let response!: Promise<Response>
    handlers.get('fetch')({
      request,
      respondWith: (r: Promise<Response>) => {
        response = r
      },
      waitUntil: (p: Promise<void>) => lifetime.push(p),
    })
    return response ? await response : null
  }
  function navigate(path: string) {
    const request = new Request(origin + path)
    Object.defineProperty(request, 'mode', { value: 'navigate' })
    return requestAsset(request)
  }
  function install() {
    let pending!: Promise<void>
    handlers.get('install')({ waitUntil: (p: Promise<void>) => (pending = p) })
    return pending
  }
  return { navigate, requestAsset, kept, cache, caches, lifetime, install, ready: () => ready }
}

const page = (gated: boolean) =>
  new Response('<!doctype html><p>page</p>', {
    headers: { 'content-type': 'text/html', ...(gated ? { 'x-trust-gate': '1' } : {}) },
  })

test('the browser check is shown but never kept as the page', async () => {
  const sw = worker(() => page(true))
  const shown = await sw.navigate('/s/lobby')
  expect(shown?.headers.get('x-trust-gate')).toBe('1')
  expect(sw.kept.size).toBe(0)
})

test('an ordinary page is kept for when the site is out of reach', async () => {
  const sw = worker(() => page(false))
  await sw.navigate('/s/lobby')
  await Promise.all(sw.lifetime)
  expect(sw.kept.size).toBe(1)
})

test('install limits simultaneous transfers through cache completion and stores each body once', async () => {
  const files = Array.from({ length: 140 }, (_, i) => '/icons/' + i)
  const fetched = new Map<string, Response>()
  let active = 0
  let peak = 0
  const sw = worker(
    key => {
      expect(fetched.has(String(key))).toBe(false)
      const response = new Response(String(key))
      fetched.set(String(key), response)
      peak = Math.max(peak, ++active)
      return response
    },
    [...files, files[0], '/', '/handoff/return/']
  )
  const put = sw.cache.put
  sw.cache.put = async (key, response) => {
    await put(key, response)
    active--
  }
  await sw.install()
  expect(sw.ready()).toBe(true)
  expect(active).toBe(0)
  expect(peak).toBeGreaterThan(1)
  expect(peak).toBeLessThanOrEqual(6)
  expect([...fetched.keys()]).toEqual(['/', '/login/', ...files])
  for (const [path, response] of fetched) expect(sw.kept.get(path)).toBe(response)
})

test('install reuses HTTP-cached build chunks and always refreshes mutable assets', async () => {
  const policies = new Map<string, RequestCache | undefined>()
  const sw = worker(
    (path, init) => {
      policies.set(String(path), init?.cache)
      return new Response('content')
    },
    ['/_next/static/chunks/abc.js', '/wasm/rules.js', '/icons/avatar.png']
  )
  await sw.install()
  expect(policies.get('/_next/static/chunks/abc.js')).toBe('default')
  for (const path of ['/', '/login/', '/wasm/rules.js', '/icons/avatar.png'])
    expect(policies.get(path)).toBe('no-store')
})

test('a failed install leaves the previous worker active and stops pulling new files', async () => {
  const files = Array.from({ length: 60 }, (_, i) => '/icons/' + i)
  let fetched = 0
  const sw = worker(key => {
    fetched++
    return page(key === '/')
  }, files)
  await expect(sw.install()).rejects.toThrow('Could not cache shell file')
  expect(sw.ready()).toBe(false)
  expect(sw.kept.has('/')).toBe(false)
  expect(fetched).toBeLessThanOrEqual(6)
})

test('installation requires successful writes for every shell file', async () => {
  const sw = worker(() => page(false))
  sw.cache.put = async () => {
    throw new Error('Storage full')
  }
  await expect(sw.install()).rejects.toThrow('Storage full')
  expect(sw.ready()).toBe(false)
})

test('a successful navigation streams immediately even if its cache write fails', async () => {
  const write = Promise.withResolvers<void>()
  const fresh = page(false)
  const sw = worker(() => fresh)
  sw.kept.set(origin + '/', page(false))
  sw.cache.put = async () => write.promise
  try {
    expect(await sw.navigate('/s/lobby')).toBe(fresh)
    expect(sw.lifetime).toHaveLength(1)
  } finally {
    write.reject(new Error('Storage full'))
  }
  await Promise.all(sw.lifetime)
})

test('blocked cache storage leaves pages, peer shells and assets available online', async () => {
  const requests: [string, RequestInit | undefined][] = []
  const sw = worker((key, options) => {
    requests.push([typeof key === 'string' ? key : key.url, options])
    return requests.length === 3 ? new Response('icon') : page(false)
  })
  const blocked = async () => {
    throw new Error('No storage')
  }
  sw.caches.open = blocked
  sw.caches.match = blocked
  expect((await sw.navigate('/s/lobby'))?.ok).toBe(true)
  const peer = await sw.navigate('/p/room')
  expect(peer?.headers.get('Referrer-Policy')).toBe('no-referrer')
  expect(await (await sw.requestAsset(new Request(origin + '/icons/icon.png')))?.text()).toBe(
    'icon'
  )
  expect(requests).toEqual([
    [origin + '/s/lobby', undefined],
    [origin + '/', { referrerPolicy: 'no-referrer' }],
    [origin + '/icons/icon.png', undefined],
  ])
  expect(sw.lifetime).toHaveLength(3)
  await Promise.all(sw.lifetime)
})

test('partial responses and browser checks bypass asset cache writes', async () => {
  for (const res of [
    new Response('part', { status: 206 }),
    new Response('check', { headers: { 'x-trust-gate': '1' } }),
  ]) {
    const sw = worker(() => res)
    expect(await sw.requestAsset(new Request(origin + '/icons/icon.png'))).toBe(res)
    expect(sw.lifetime).toHaveLength(0)
    expect(sw.kept.size).toBe(0)
  }
})

test('a peer address shows the check rather than the kept shell', async () => {
  const sw = worker(() => page(true))
  sw.kept.set(origin + '/', page(false))
  const shown = await sw.navigate('/p/room')
  expect(shown?.headers.get('x-trust-gate')).toBe('1')
})

test('a server error leaves the cached shell available only to peer navigation', async () => {
  const sw = worker(() => new Response('failure', { status: 503 }))
  sw.kept.set(origin + '/', page(false))
  expect((await sw.navigate('/s/lobby/'))?.status).toBe(503)
  expect((await sw.navigate('/p/room/'))?.status).toBe(200)
  expect(sw.lifetime).toHaveLength(0)
})

test('an uncached deep link falls back to the cached app shell offline', async () => {
  const sw = worker(() => {
    throw new TypeError('offline')
  })
  sw.kept.set(origin + '/', page(false))
  const response = await sw.navigate('/dm/42/99/')
  expect(response?.status).toBe(200)
  expect(await response?.text()).toContain('page')
})

test('offline navigation checks each possible address only once', async () => {
  const sw = worker(() => {
    throw new TypeError('offline')
  })
  const lookedUp: string[] = []
  sw.cache.match = async key => {
    lookedUp.push(String(key))
    return undefined
  }
  for (const path of ['/s/lobby', '/s/lobby/', '/']) {
    lookedUp.length = 0
    expect((await sw.navigate(path))?.type).toBe('error')
    expect(lookedUp).toEqual([
      ...new Set([origin + path, origin + path.replace(/\/?$/, '/'), origin + '/']),
    ])
  }
})

test('same-origin WASM imports can use the precached shell even with Vary: Origin', async () => {
  const glue = '/wasm/rchat_wasm.js'
  const other = '/other.js'
  const sw = worker(() => {
    throw new TypeError('offline')
  }, [glue, other])
  const module = new Response('export default 1', {
    headers: { 'content-type': 'application/javascript', Vary: 'Accept-Encoding, Origin' },
  })
  const load = (path: string, from: string) =>
    sw.requestAsset(new Request(origin + path, { headers: { Origin: from } }))
  for (const path of [glue, glue + '?v=2', other]) sw.kept.set(origin + path, module)
  expect(await load(glue, origin)).toBe(module)
  await expect(load(glue, 'https://other.test')).rejects.toThrow('offline')
  await expect(load(glue + '?v=2', origin)).rejects.toThrow('offline')
  await expect(load(other, origin)).rejects.toThrow('offline')
})
