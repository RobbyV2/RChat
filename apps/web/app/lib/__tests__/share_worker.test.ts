import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import { IDBFactory } from 'fake-indexeddb'

const source = readFileSync(new URL('../../../public/sw.js', import.meta.url), 'utf8')
const origin = 'https://rchat.test'
const endpoint = origin + '/share-target/'
const MiB = 1024 * 1024

function worker(indexedDB: Pick<IDBFactory, 'open'> | null = new IDBFactory()) {
  const handlers = new Map()
  let now = 100
  runInNewContext(source, {
    self: {
      location: new URL(origin),
      addEventListener: (kind: string, handle: unknown) => handlers.set(kind, handle),
    },
    URL,
    Response,
    TextEncoder,
    indexedDB,
    File,
    TransformStream,
    crypto,
    Date: { now: () => now },
    setTimeout: () => 1,
    clearTimeout: () => {},
  })
  async function post(request: Request) {
    let response!: Promise<Response>
    let lifetime!: Promise<void>
    handlers.get('fetch')({
      request,
      respondWith: (r: Promise<Response>) => {
        response = r
      },
      waitUntil: (wait: Promise<void>) => {
        lifetime = wait
      },
    })
    const res = await response
    const location = res.headers.get('Location')
    return {
      res,
      lifetime,
      ticket: location && new URL(location).searchParams.get('receive-share'),
    }
  }
  async function claim(ticket: string | null, url = origin) {
    const reply = Promise.withResolvers<{ text: string; files: File[] } | null>()
    handlers.get('message')({
      data: { kind: 'receive-share', ticket },
      source: { url },
      waitUntil: () => {},
      ports: [
        {
          postMessage: (value: { text: string; files: File[] } | null) => {
            reply.resolve(value)
          },
        },
      ],
    })
    return reply.promise
  }
  return {
    post,
    claim,
    expire: () => {
      now += 120000
    },
  }
}

function form(text: string, ...sizes: number[]) {
  const data = new FormData()
  data.set('text', text)
  for (const size of sizes) data.append('files', new Blob([new Uint8Array(size)]), 'sample.txt')
  return new Request(endpoint, { method: 'POST', body: data })
}

test('actual bytes bound the parser even without an accurate length header', async () => {
  for (const declared of [undefined, '8']) {
    const block = new Uint8Array(64 * 1024)
    let pulls = 0,
      cancelled = false
    const body = new ReadableStream({
      pull(controller) {
        if (++pulls > 160) controller.close()
        else controller.enqueue(block)
      },
      cancel() {
        cancelled = true
      },
    })
    const headers = new Headers({ 'Content-Type': 'multipart/form-data; boundary=sample' })
    if (declared) headers.set('Content-Length', declared)
    const { res, lifetime } = await worker().post(
      new Request(endpoint, { method: 'POST', headers, body, duplex: 'half' } as RequestInit)
    )
    expect(res.status).toBe(413)
    expect(await res.text()).toContain('8 MiB')
    await lifetime
    expect(cancelled).toBe(true)
    expect(pulls).toBeLessThan(160)
  }
})

test('admission rejects a large declared length and bounds simultaneous parsers', async () => {
  const { post, claim } = worker()
  const oversized = form('small')
  oversized.headers.set('Content-Length', String(9 * MiB))
  expect((await post(oversized)).res.status).toBe(413)
  const gate = Promise.withResolvers<void>()
  function slowPost(text: string) {
    const original = form(text)
    const body = original.body!.pipeThrough(
      new TransformStream({
        async transform(chunk, controller) {
          await gate.promise
          controller.enqueue(chunk)
        },
      })
    )
    return post(
      new Request(endpoint, {
        method: 'POST',
        headers: original.headers,
        body,
        duplex: 'half',
      } as RequestInit)
    )
  }
  const first = slowPost('first'),
    second = slowPost('second')
  expect((await post(form('third'))).res.status).toBe(429)
  gate.resolve()
  expect((await claim((await first).ticket))?.text).toBe('first')
  expect((await claim((await second).ticket))?.text).toBe('second')
  expect((await post(form('third'))).res.status).toBe(303)
})

test('file count, combined file bytes and UTF-8 text have independent limits', async () => {
  const { post, claim } = worker()
  for (const request of [
    form('', ...Array(9).fill(1)),
    form('', 8 * MiB, 1),
    form('é'.repeat(32769)),
  ]) {
    expect((await post(request)).res.status).toBe(413)
  }
  const combined = new FormData()
  combined.set('text', 'A'.repeat(65536))
  combined.set('url', 'B')
  expect((await post(new Request(endpoint, { method: 'POST', body: combined }))).res.status).toBe(
    413
  )
  expect((await post(form(''))).res.status).toBe(400)
  const { ticket } = await post(form('é'.repeat(32768), 8 * MiB, ...Array(7).fill(0)))
  expect((await claim(ticket))?.files.map(f => f.size)).toEqual([8 * MiB, ...Array(7).fill(0)])
})

test('separate launches consume once, with expiry, ticket count and aggregate capacity', async () => {
  const { post, claim, expire } = worker()
  const a = await post(form('first', 8 * MiB))
  const b = await post(form('second', 8 * MiB))
  expect(a.ticket).not.toBe(b.ticket)
  expect((await post(form('', MiB))).res.status).toBe(429)
  expect(await claim(b.ticket, 'https://elsewhere.test')).toBeNull()
  expect((await claim(b.ticket))?.text).toBe('second')
  expect(await claim(b.ticket)).toBeNull()
  await b.lifetime
  const c = await post(form('third', MiB))
  expect(c.res.status).toBe(303)
  for (let i = 0; i < 6; i++) expect((await post(form('small'))).res.status).toBe(303)
  expect((await post(form('next'))).res.status).toBe(429)
  expire()
  expect(await claim(a.ticket)).toBeNull()
  await Promise.all([a.lifetime, c.lifetime])
  expect((await post(form('next'))).res.status).toBe(303)
})

test('a committed share survives a restart and only one worker can claim it', async () => {
  const database = new IDBFactory()
  const { ticket, res, lifetime } = await worker(database).post(form('launch', 3))
  expect(res.status).toBe(303)
  await lifetime
  const a = worker(database),
    b = worker(database)
  expect(await a.claim(ticket, 'https://another.test')).toBeNull()
  expect(await a.claim('invalid')).toBeNull()
  const results = await Promise.all([a.claim(ticket), b.claim(ticket)])
  expect(results.filter(Boolean)).toHaveLength(1)
  const value = results.find(Boolean)!
  expect(value.text).toBe('launch')
  expect(value.files[0].name).toBe('sample.txt')
  expect(value.files[0].size).toBe(3)
  expect(await worker(database).claim(ticket)).toBeNull()
})

test('parallel workers enforce one capacity and discard expired shares', async () => {
  const database = new IDBFactory()
  const a = worker(database),
    b = worker(database)
  for (let i = 0; i < 7; i++) expect((await a.post(form('hello'))).res.status).toBe(303)
  const results = await Promise.all([a.post(form('first')), b.post(form('second'))])
  expect(results.map(r => r.res.status).sort()).toEqual([303, 429])
  const c = worker(database)
  c.expire()
  expect(await c.claim(results.find(r => r.ticket)!.ticket)).toBeNull()
  expect((await c.post(form('new'))).res.status).toBe(303)
})

test('unavailable or full storage never redirects a share', async () => {
  for (const [storage, status] of [
    [null, 503],
    [
      {
        open() {
          throw new DOMException('unavailable', 'SecurityError')
        },
      },
      503,
    ],
    [
      {
        open() {
          throw new DOMException('full', 'QuotaExceededError')
        },
      },
      507,
    ],
  ] as const) {
    const { res, ticket, lifetime } = await worker(storage).post(form('retry me'))
    await lifetime
    expect(res.status).toBe(status)
    expect(await res.text()).toContain('storage')
    expect(ticket).toBeNull()
  }
})

function peerShell(kept: string | null, online: boolean) {
  const handles = new Map<string, (event: unknown) => void>()
  const requests: [string, RequestInit][] = []
  const stored = new Map<string, Response>()
  if (kept !== null)
    stored.set(origin + '/', new Response(kept, { headers: { 'Content-Type': 'text/html' } }))
  runInNewContext(source, {
    self: {
      location: new URL(origin),
      Headers,
      addEventListener: (key: string, fn: (event: unknown) => void) => handles.set(key, fn),
    },
    URL,
    Response,
    caches: {
      match: async (path: string) => stored.get(path)?.clone(),
      open: async () => ({
        put: async (path: string, res: Response) => {
          stored.set(path, res)
        },
      }),
    },
    fetch: async (path: string, init: RequestInit) => {
      requests.push([path, init])
      if (!online) throw new TypeError('offline')
      return new Response('<html>RChat new</html>', { headers: { 'Content-Type': 'text/html' } })
    },
  })
  const open = async () => {
    let response!: Promise<Response>
    const lifetime: Promise<void>[] = []
    handles.get('fetch')?.({
      request: {
        url: origin + '/@sam@rchat.test/p/private-room/private-channel/private-event/',
        method: 'GET',
        mode: 'navigate',
      },
      respondWith: (pending: Promise<Response>) => {
        response = pending
      },
      waitUntil: (pending: Promise<void>) => lifetime.push(pending),
    })
    const result = await response
    await Promise.all(lifetime)
    return result
  }
  return { open, requests, stored }
}

test('opening an installed peer path fetches the shell and suppresses its referrer', async () => {
  const shell = peerShell(null, true)
  const res = await shell.open()
  expect(await res.text()).toContain('RChat')
  expect(res.headers.get('referrer-policy')).toBe('no-referrer')
  expect(shell.requests).toEqual([[origin + '/', { referrerPolicy: 'no-referrer' }]])
})

test('a peer path gets the current shell while the site answers, and keeps it', async () => {
  const shell = peerShell('<html>RChat old</html>', true)
  const res = await shell.open()
  expect(await res.text()).toBe('<html>RChat new</html>')
  expect(res.headers.get('referrer-policy')).toBe('no-referrer')
  expect(
    await shell.stored
      .get(origin + '/')
      ?.clone()
      .text()
  ).toBe('<html>RChat new</html>')
})

test('a peer path opens from the kept shell when the site is unreachable', async () => {
  const shell = peerShell('<html>RChat old</html>', false)
  const res = await shell.open()
  expect(await res.text()).toBe('<html>RChat old</html>')
  expect(res.headers.get('referrer-policy')).toBe('no-referrer')
  expect(shell.requests).toEqual([[origin + '/', { referrerPolicy: 'no-referrer' }]])
})
