import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'

const source = readFileSync(new URL('../../../public/sw.js', import.meta.url), 'utf8')
const origin = 'https://rchat.test'

// The service worker with a fetch that answers `answer`, and the cache it keeps.
function worker(answer: () => Response, files: string[] = []) {
  const handlers = new Map()
  const kept = new Map<string, Response>()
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
  runInNewContext(source, {
    self: {
      __RCHAT_SHELL_FILES: files,
      location: new URL(origin),
      addEventListener: (kind: string, handle: unknown) => handlers.set(kind, handle),
      Headers,
    },
    caches: { open: async () => cache, keys: async () => [], delete: async () => true },
    fetch: async () => answer(),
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
      waitUntil: () => {},
    })
    return response ? await response : null
  }
  function navigate(path: string) {
    const request = new Request(origin + path)
    Object.defineProperty(request, 'mode', { value: 'navigate' })
    return requestAsset(request)
  }
  return { navigate, requestAsset, kept }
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
  expect(sw.kept.size).toBe(1)
})

test('a peer address shows the check rather than the kept shell', async () => {
  const sw = worker(() => page(true))
  sw.kept.set(origin + '/', page(false))
  const shown = await sw.navigate('/p/room')
  expect(shown?.headers.get('x-trust-gate')).toBe('1')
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
