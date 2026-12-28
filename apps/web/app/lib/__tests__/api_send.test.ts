import { afterEach, describe, expect, test } from 'bun:test'
import { ApiClient, ApiError, RETRY_AFTER_MS, UNREADABLE, type Pace } from '../api'
import { Secret } from '../secret'
import { ops } from '../api/gen'
import { ACCEPT, decode, encode, MEDIA_TYPE } from '../api/protobuf'
import { me } from './fixtures'

interface Sent {
  url: string
  init: RequestInit
}

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

const DOWN = 'down'

// Answers requests in order; `DOWN` is a network failure.
const serve = (...answers: (Response | typeof DOWN)[]) => {
  const sent: Sent[] = []
  globalThis.fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    sent.push({ url: String(input), init })
    const answer = answers[Math.min(sent.length, answers.length) - 1]
    if (answer === DOWN) throw new TypeError('network')
    return answer.clone()
  }) as typeof fetch
  return sent
}

const paced = () => {
  const waits: number[] = []
  const pace: Pace = {
    wait: async ms => {
      waits.push(ms)
    },
  }
  return { waits, pace }
}

const fails = async (p: Promise<unknown>) => {
  const e = await p.then(
    () => null,
    (e: unknown) => e
  )
  if (!(e instanceof ApiError)) throw new Error('expected an ApiError')
  return e
}

const client = (pace?: Pace) => {
  const c = new ApiClient('https://chat.example/api', 'include', pace)
  c.prefix = 'v1'
  return c
}

const header = (s: Sent, name: string) => (s.init.headers as Partial<Record<string, string>>)[name]
const ok = () =>
  new Response('{}', { status: 200, headers: { 'Content-Type': 'application/json' } })
const limited = (after: string) =>
  new Response('{"error":"Slow down"}', { status: 429, headers: { 'Retry-After': after } })

test('only a supported site receives the native shell label when it issues a session', async () => {
  const globals = globalThis as Record<string, unknown>
  const before = globals.window
  try {
    const api = client()
    const sent = serve(ok())
    globals.window = { __RCHAT_DESKTOP__: { os: 'android', version: '1' } }
    await api.send('POST', ops.login.path, {})
    api.labelsSessions = true
    await api.send('POST', ops.login.path, {})
    await api.send('POST', ops.register.path, {})
    await api.send('POST', ops.recover.path, {})
    globals.window = { __RCHAT_DESKTOP__: { os: 'macos', version: '1' } }
    await api.send('POST', '/auth/oidc/exchange', {})
    await api.send('POST', '/auth/oidc/exchange/confirmation', {})
    await api.send('GET', ops.account_sessions.path)
    globals.window = {}
    await api.send('POST', ops.login.path, {})
    expect(sent.map(request => header(request, 'X-RChat-Client'))).toEqual([
      undefined,
      'android',
      'android',
      'android',
      'desktop-macos',
      undefined,
      undefined,
      undefined,
    ])
  } finally {
    if (before === undefined) delete globals.window
    else globals.window = before
  }
})

describe('retries', () => {
  test('a GET is sent again after a network failure', async () => {
    const { waits, pace } = paced()
    const sent = serve(DOWN, DOWN, ok())
    const res = await client(pace).send('GET', '/me')
    expect(res.status).toBe(200)
    expect(sent.length).toBe(3)
    expect(waits).toEqual([...RETRY_AFTER_MS])
  })

  test('a GET gives up after the last wait', async () => {
    const { waits, pace } = paced()
    const sent = serve(DOWN)
    const failure = await fails(client(pace).send('GET', '/me'))
    expect(failure.status).toBe(0)
    expect(sent.length).toBe(RETRY_AFTER_MS.length + 1)
    expect(waits.length).toBe(RETRY_AFTER_MS.length)
  })

  test('a request that changes something is sent once', async () => {
    const { waits, pace } = paced()
    for (const method of ['POST', 'PUT', 'PATCH', 'DELETE']) {
      const sent = serve(DOWN, ok())
      await fails(client(pace).send(method, '/x', { a: 1 }))
      expect(sent.length).toBe(1)
    }
    expect(waits).toEqual([])
  })

  test('a request that refuses redirects is sent once', async () => {
    const { pace } = paced()
    const sent = serve(DOWN, ok())
    await fails(client(pace).send('GET', '/x', undefined, { redirect: 'error' }))
    expect(sent.length).toBe(1)
  })

  test('a keepalive request and one that opts out are sent once', async () => {
    const { pace } = paced()
    let sent = serve(DOWN, ok())
    await fails(client(pace).send('GET', '/x', undefined, { keepalive: true }))
    expect(sent.length).toBe(1)
    sent = serve(DOWN, ok())
    await fails(client(pace).send('GET', '/x', undefined, { retry: false }))
    expect(sent.length).toBe(1)
  })

  test('a stopped request is not sent again', async () => {
    const { waits, pace } = paced()
    const stop = new AbortController()
    stop.abort()
    const sent = serve(DOWN, ok())
    await fails(client(pace).send('GET', '/x', undefined, { signal: stop.signal }))
    expect(sent.length).toBe(1)
    expect(waits).toEqual([])
  })
})

describe('asked waits', () => {
  test('a GET waits a short Retry-After out once and asks again', async () => {
    const { waits, pace } = paced()
    const sent = serve(limited('2'), ok())
    const res = await client(pace).send('GET', '/me')
    expect(res.status).toBe(200)
    expect(sent.length).toBe(2)
    expect(waits).toEqual([2000])
  })

  test('a second refusal is returned', async () => {
    const { waits, pace } = paced()
    const sent = serve(limited('1'), limited('1'), ok())
    const res = await client(pace).send('GET', '/me')
    expect(res.status).toBe(429)
    expect(sent.length).toBe(2)
    expect(waits).toEqual([1000])
  })

  test('a long wait, or none named, is returned at once', async () => {
    const { waits, pace } = paced()
    serve(limited('60'))
    expect((await client(pace).send('GET', '/me')).status).toBe(429)
    serve(new Response('{}', { status: 503 }))
    expect((await client(pace).send('GET', '/me')).status).toBe(503)
    expect(waits).toEqual([])
  })

  test('a refused write is returned at once', async () => {
    const { waits, pace } = paced()
    const sent = serve(limited('1'), ok())
    expect((await client(pace).send('POST', '/x', {})).status).toBe(429)
    expect(sent.length).toBe(1)
    expect(waits).toEqual([])
  })

  test('the error of a refusal carries the seconds to wait', async () => {
    serve(limited('60'))
    const login = { body: { username: 'a', password: 'b' } }
    const failure = await fails(client().call(ops.login, login))
    expect(failure.retryAfter).toBe(60)
    expect(failure.message).toBe('Slow down')
    serve(new Response('{"error":"No"}', { status: 400, headers: { 'Retry-After': '9' } }))
    expect((await fails(client().call(ops.login, login))).retryAfter).toBeNull()
  })
})

describe('credentials', () => {
  test('the session token goes with a request, and guest grants only without one', async () => {
    const c = client()
    c.setGrants({ club: Secret.of('g1'), den: Secret.of('g2') })
    let sent = serve(ok())
    await c.send('GET', '/me')
    expect(header(sent[0], 'X-Guest-Grant')).toBe('g1,g2')
    expect(sent[0].url).toBe('https://chat.example/api/v1/me')
    c.setToken(Secret.of('tok'))
    sent = serve(ok())
    await c.send('GET', '/me')
    expect(header(sent[0], 'Authorization')).toBe('Bearer tok')
    expect(header(sent[0], 'X-Guest-Grant')).toBeUndefined()
    expect(sent[0].init.credentials).toBe('include')
  })

  test('discovery carries no credentials and is asked once', async () => {
    const c = client()
    c.setToken(Secret.of('tok'))
    c.setGrants({ club: Secret.of('g1') })
    const sent = serve(DOWN, ok())
    await fails(c.discovery())
    expect(sent.length).toBe(1)
    expect(sent[0].url).toBe('https://chat.example/api/instance')
    expect(header(sent[0], 'Authorization')).toBeUndefined()
    expect(header(sent[0], 'X-Guest-Grant')).toBeUndefined()
    expect(sent[0].init.redirect).toBe('manual')
  })

  test('the sign-in exchange carries no token and no cookie', async () => {
    const c = client()
    c.setToken(Secret.of('tok'))
    const sent = serve(Response.json({ kind: 'linked', provider: 'okta' }))
    expect(await c.ssoExchange({ code: 'c' } as Parameters<ApiClient['ssoExchange']>[0])).toEqual({
      kind: 'linked',
      provider: 'okta',
    })
    expect(sent[0].url).toBe('https://chat.example/api/auth/oidc/exchange')
    expect(sent[0].init.method).toBe('POST')
    expect(header(sent[0], 'Authorization')).toBeUndefined()
    expect(sent[0].init.credentials).toBe('omit')
    expect(sent[0].init.redirect).toBe('error')
    expect(sent[0].init.cache).toBe('no-store')
  })

  test('a proxy exchange sends only its code, verifier and selected username', async () => {
    const c = client()
    c.setToken(Secret.of('existing-session'))
    const sent = serve(
      Response.json({ kind: 'pick_username', suggestion: 'alice', reason: 'taken' })
    )
    const input = { code: 'return-code', verifier: 'browser-verifier', username: 'alice' }
    const response = await c.ssoExchange({ ...input, forward: true })
    expect(response.kind).toBe('pick_username')
    expect(sent).toHaveLength(1)
    expect(sent[0].url).toBe('https://chat.example/api/v1/auth/forward/exchange')
    expect(JSON.parse(String(sent[0].init.body))).toEqual(input)
    expect(header(sent[0], 'Authorization')).toBeUndefined()
    expect(sent[0].init.credentials).toBe('omit')
    expect(sent[0].init.redirect).toBe('error')
    expect(sent[0].init.cache).toBe('no-store')
  })

  test('a provider challenge sends only the second proof and preserves a saved-account confirmation', async () => {
    const c = client()
    c.setToken(Secret.of('existing-session'))
    const confirmation = { provider: 'okta', code: 'one-use', expires_at: 456 }
    const factor = { username: 'alice', pending: 'rcs_pending', code: '123456' }
    const sent = serve(
      Response.json({ token: 'new-session', user: me('alice'), end_session: true, confirmation })
    )
    const result = await c.ssoExchange({ factor, confirm_as: 'alice' })
    expect(result.kind).toBe('session')
    expect(result.confirmation).toEqual(confirmation)
    expect(result.end_session).toBe(true)
    expect(result.token).toBe('new-session')
    expect(sent).toHaveLength(1)
    expect(sent[0].url).toBe('https://chat.example/api/auth/second_factor')
    expect(JSON.parse(String(sent[0].init.body))).toEqual(factor)
    expect(header(sent[0], 'Authorization')).toBeUndefined()
    expect(sent[0].init.credentials).toBe('omit')
    expect(sent[0].init.redirect).toBe('error')
    expect(sent[0].init.cache).toBe('no-store')
  })

  test('a sign-in exchange answer that does not fit its schema is refused', async () => {
    const c = client()
    for (const answer of [
      { kind: 'session', token: 7 },
      { kind: 'pick_username', suggestion: ['x'], reason: 'taken' },
      { ok: true },
    ]) {
      serve(Response.json(answer))
      const refused = await c
        .ssoExchange({ code: 'c' } as Parameters<ApiClient['ssoExchange']>[0])
        .then(
          () => null,
          (e: unknown) => e
        )
      expect([answer, String(refused).includes(UNREADABLE)]).toEqual([answer, true])
    }
  })

  test('a file goes out with the token and no cookie, never following a redirect', async () => {
    const c = client()
    c.setToken(Secret.of('tok'))
    const sent = serve(new Response('abc'))
    const blob = await c.authedBlob('https://chat.example/api/v1/media/m%201?w=64', 'club')
    expect(await blob.text()).toBe('abc')
    expect(sent[0].url).toBe('https://chat.example/api/v1/media/m%201?w=64')
    expect(header(sent[0], 'Authorization')).toBe('Bearer tok')
    expect(sent[0].init.credentials).toBe('omit')
    expect(sent[0].init.redirect).toBe('error')
    expect(sent[0].init.referrerPolicy).toBe('no-referrer')
  })

  test('bounded file copies check the advertised length and count the actual streamed bytes', async () => {
    const c = client()
    for (const size of ['5', '2', null]) {
      // A short or missing Content-Length still has to fit the destination.
      let cancelled = false
      let chunks = 0
      globalThis.fetch = (async () =>
        new Response(
          new ReadableStream<Uint8Array>(
            {
              pull(controller) {
                controller.enqueue(Uint8Array.of(1, 2))
                if (++chunks === 16) controller.close()
              },
              cancel() {
                cancelled = true
              },
            },
            { highWaterMark: 0 }
          ),
          { headers: size === null ? {} : { 'content-length': size } }
        )) as typeof fetch
      expect((await fails(c.mediaBlob('m', undefined, undefined, 4))).status).toBe(413)
      expect(cancelled).toBe(true)
      expect(chunks).toBeLessThan(16)
    }
    serve(
      new Response(new TextEncoder().encode('okay'), {
        headers: { 'content-type': 'application/zip' },
      })
    )
    const kept = await c.mediaBlob('m', undefined, undefined, 4)
    expect(kept.type).toBe('application/zip')
    expect(await kept.text()).toBe('okay')
  })

  test('a guest file carries only the grant for its server', async () => {
    const c = client()
    c.setGrants({ club: Secret.of('g1'), den: Secret.of('g2') })
    let sent = serve(new Response('abc'))
    await c.mediaStart('m1', 'den', 2)
    expect(sent[0].url).toBe('https://chat.example/api/v1/media/m1')
    expect(header(sent[0], 'X-Guest-Grant')).toBe('g2')
    expect(sent[0].init.credentials).toBe('include')
    sent = serve(new Response('abc'))
    await c.mediaBlob('m1')
    expect(header(sent[0], 'X-Guest-Grant')).toBeUndefined()
  })

  test('an address outside the API is refused without a request', async () => {
    const c = client()
    c.setToken(Secret.of('tok'))
    const sent = serve(ok())
    for (const url of ['https://other.example/api/v1/media/m1', 'https://chat.example/media/m1'])
      expect((await fails(c.authedBlob(url))).message).toBe('Could not load the file')
    expect(sent.length).toBe(0)
  })

  test('a file that cannot be fetched fails with the file message', async () => {
    const { pace } = paced()
    serve(DOWN)
    expect((await fails(client(pace).mediaBlob('m1'))).message).toBe('Could not load the file')
    serve(new Response('', { status: 404 }))
    expect((await fails(client(pace).mediaStart('m1', undefined, 4))).status).toBe(404)
  })
})

describe('sockets and probes', () => {
  test('widget discovery negotiates anonymously and a pin keeps its binary reply', async () => {
    const api = new ApiClient('https://chat.example/api', 'omit')
    api.setToken(Secret.of('fixture'))
    const info = { trust: { enabled: true } }
    const raw = new Uint8Array([1, 2, 3])
    const requests = serve(
      new Response(encode(info), { headers: { 'Content-Type': MEDIA_TYPE } }),
      new Response(raw, { headers: { 'Content-Type': 'application/octet-stream' } })
    )
    expect(await api.instanceDocument()).toEqual(info)
    expect(requests[0].init.headers).toEqual({ Accept: ACCEPT })
    expect(requests[0].init.credentials).toBe('omit')
    const body = { message: 9, consent: true }
    const response = await api.sendOperation(
      ops.pin_device_media,
      '/media/file/device-pins',
      body,
      {
        redirect: 'error',
        cookies: 'omit',
      }
    )
    expect(new Uint8Array(await response.arrayBuffer())).toEqual(raw)
    expect(header(requests[1], 'Content-Type')).toBe(MEDIA_TYPE)
    expect(header(requests[1], 'Accept')).toBeUndefined()
    expect(decode(requests[1].init.body as Uint8Array)).toEqual(body)
  })

  test('a socket opens at the address given, with nothing added', () => {
    const real = globalThis.WebSocket
    const opened: string[] = []
    globalThis.WebSocket = class {
      constructor(url: string) {
        opened.push(url)
      }
    } as unknown as typeof WebSocket
    try {
      const c = client()
      c.setToken(Secret.of('tok'))
      c.socket('wss://chat.example/api/v1/ws')
      expect(opened).toEqual(['wss://chat.example/api/v1/ws'])
    } finally {
      globalThis.WebSocket = real
    }
  })

  test('the health probe carries no credentials', async () => {
    const c = client()
    c.setToken(Secret.of('tok'))
    const sent = serve(ok())
    expect(await c.reachable('https://chat.example/api/v1/health')).toBe(true)
    expect(sent[0].init.credentials).toBe('omit')
    expect(sent[0].init.headers).toEqual({ Accept: ACCEPT })
    serve(new Response('', { status: 502 }))
    expect(await c.reachable('https://chat.example/api/v1/health')).toBe(false)
  })
})
