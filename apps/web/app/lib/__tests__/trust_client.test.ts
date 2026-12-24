import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { fileURLToPath } from 'node:url'
import { memoryStorage } from './fixtures'
import { own } from './helpers/fixture'
import { ApiError, createApi, type Api } from '../api'
import { ops } from '../api/gen'
import { setSolver } from '../platform/puzzle_solver'
import type { Solver } from '../platform/solver'
import { TrustHolder, storedTrust } from '../trust/holder'
import { checks, setDeviceQueue } from '../trust/checks'
import { SolveQueue } from '../trust/queue'
import { WsClient } from '../ws'
import { EXEMPT_ROUTES, SIGNIN_ROUTES, isExemptRoute, isSigninRoute } from '../trust/routes'
import { Secret } from '../secret'

const ORIGIN = 'https://chat.example.com'
const INFO = {
  trust: { version: 1, algs: ['s256'], header: 'X-Trust-Token', wasm: '/pow/rchat_pow.wasm' },
}
const ON = { pow: true, pow_who: 'both', pow_signin: true }
const NOW = Math.floor(Date.now() / 1000)
const place = { scoped: (key: string) => `${key}@chat.example.com` }

interface Sent {
  method: string
  path: string
  headers: Record<string, string>
  body: unknown
}

const json = (body: unknown, init: ResponseInit = {}) =>
  new Response(JSON.stringify(body), {
    ...init,
    headers: { 'content-type': 'application/json', ...(init.headers ?? {}) },
  })

// An instance that asks for tokens: challenges and tokens, and every other route answers 200
// with a token and 429 without one.
const instance = (more: (s: Sent) => Response | null = () => null) => {
  const sent: Sent[] = []
  let minted = 0
  const real = globalThis.fetch
  own(real, back => (globalThis.fetch = back))
  globalThis.fetch = (async (url: string, init: RequestInit = {}) => {
    const at = new URL(url)
    const s: Sent = {
      method: init.method ?? 'GET',
      path: at.pathname.replace(/^\/api/, ''),
      headers: { ...(init.headers as Record<string, string>) },
      body: typeof init.body === 'string' ? JSON.parse(init.body) : undefined,
    }
    sent.push(s)
    const answer = more(s)
    if (answer) return answer
    if (s.path === '/pow/challenge')
      return json({
        alg: 's256',
        challenge: `c1.1.${s.body && (s.body as { class?: string }).class === 'signin' ? 'signin' : 'general'}.tag`,
        k: 1,
        target: '1',
        work: 1024,
        expires_at: NOW + 300,
        estimate: { laptop_ms: 1, phone_ms: 2, slow_phone_ms: 3 },
      })
    if (s.path === '/pow/token') {
      minted += 1
      const kind = String(s.body && (s.body as { challenge: string }).challenge).includes('signin')
        ? 'signin'
        : 'general'
      return json({
        token: `t1.${kind}${minted}.tag`,
        kind,
        budget: 3000,
        expires_at: NOW + 3600,
        renew_at: NOW + 2880,
        level: 1024,
      })
    }
    if (s.headers['X-Trust-Token'])
      return json({ ok: true }, { headers: { 'x-trust-remaining': '2990' } })
    return json(
      { error: 'This instance needs a newer version of the app' },
      { status: 429, headers: { 'x-trust-required': 'general', 'retry-after': '300' } }
    )
  }) as typeof fetch
  const gated = () => sent.filter(s => !s.path.startsWith('/pow/'))
  const challenges = () => sent.filter(s => s.path === '/pow/challenge')
  return { sent, gated, challenges }
}

const solved: Solver = {
  solve: async () => ({ nonces: '00'.repeat(8), tries: 1024, elapsedMs: 1, threads: 1 }),
  path: () => 'wasm-workers',
  rate: () => 5_000_000,
  threads: () => 4,
  close: () => {},
}

const connection = (
  settings: unknown = ON,
  owner: string | null = '~guest',
  info: unknown = INFO
) => {
  const api = createApi(`${ORIGIN}/api`, 'omit')
  const holder = new TrustHolder({
    origin: () => ORIGIN,
    info: () => info,
    place,
    signedIn: () => api.signedIn(),
    challenge: (ask, headers, signal) => api.trustChallenge(ask, headers, signal),
    redeem: (body, headers, signin, signal) => api.trustToken(body, headers, signin, signal),
  })
  holder.account = () => (owner === '~guest' ? null : owner)
  holder.useSettings(settings)
  api.trust = holder
  return { api: api as Api, holder }
}

beforeEach(() => {
  setSolver(solved)
  setDeviceQueue(new SolveQueue(() => false))
})

afterEach(() => {
  setSolver()
  setDeviceQueue(null)
  memoryStorage.clear()
})

describe('requests carry the connection token', () => {
  test('a guest read solves once, then carries the token and the client id', async () => {
    const at = instance()
    const { api, holder } = connection()
    const answer = await api.send('GET', '/servers/lobby')
    expect(answer.status).toBe(200)
    const [read] = at.gated()
    expect(read.headers['X-Trust-Token']).toBe('t1.general1.tag')
    expect(read.headers['X-Trust-Client']).toMatch(/^[A-Za-z0-9_-]{22}$/)
    expect(at.challenges()).toHaveLength(1)
    expect(at.challenges()[0].headers['X-Trust-Token']).toBeUndefined()
    expect(holder.token('general')?.remaining).toBe(2990)
    await api.send('GET', '/servers/lobby')
    expect(at.challenges()).toHaveLength(1)
  })

  test('requests made together share one solve', async () => {
    const at = instance()
    const { api } = connection()
    await Promise.all([1, 2, 3].map(n => api.send('GET', `/servers/s${n}`)))
    expect(at.challenges()).toHaveLength(1)
    expect(new Set(at.gated().map(s => s.headers['X-Trust-Token']))).toEqual(
      new Set(['t1.general1.tag'])
    )
  })

  test('an account sends its token without the client id, and its files go free', async () => {
    const at = instance(s =>
      s.path.startsWith('/media/') ? new Response('file', { status: 200 }) : null
    )
    const { api } = connection(ON, 'alice')
    api.setToken(Secret.of('session'))
    await api.send('GET', '/me')
    const [me] = at.gated()
    expect(me.headers['X-Trust-Token']).toBe('t1.general1.tag')
    expect(me.headers['X-Trust-Client']).toBeUndefined()
    expect(at.challenges()[0].headers.Authorization).toBe('Bearer session')
    await api.mediaBlob('f1')
    expect(at.gated().at(-1)?.headers['X-Trust-Token']).toBeUndefined()
    expect(api.guestMedia('lobby')).toBe(false)
  })

  test('where guests pay for files, a guest loads every file with its token', async () => {
    const at = instance()
    const { api } = connection()
    expect(api.guestMedia()).toBe(true)
    await api.mediaBlob('f1')
    expect(at.gated()[0].headers['X-Trust-Token']).toBe('t1.general1.tag')
    const free = connection({ ...ON, pow_who: 'accounts' })
    expect(free.api.guestMedia()).toBe(false)
  })

  test('an instance that does not ask is never solved for', async () => {
    for (const [settings, info] of [
      [{ pow: false }, INFO],
      [ON, {}],
      [{ ...ON, pow_who: 'none' }, INFO],
    ] as const) {
      const at = instance(() => json({ ok: true }))
      const { api } = connection(settings, '~guest', info)
      await api.send('GET', '/servers/lobby')
      expect(at.challenges()).toHaveLength(0)
      expect(at.gated()[0].headers['X-Trust-Token']).toBeUndefined()
    }
  })

  test('a sign-in solves a token bound to its username, and the answer gives the session its own', async () => {
    const answer = {
      token: 'session-1',
      user: { username: 'alice' },
      trust: {
        token: 't1.granted.tag',
        budget: 3000,
        expires_at: NOW + 3600,
        renew_at: NOW + 2880,
        level: 1,
      },
    }
    const at = instance(s =>
      s.path === '/auth/login' && s.headers['X-Trust-Token'] ? json(answer) : null
    )
    const { api, holder } = connection(ON, null)
    const res = await api.send('POST', '/auth/login', { username: 'Alice', password: 'pw' })
    expect(res.status).toBe(200)
    const [ask] = at.challenges()
    expect(ask.body).toEqual({ algs: ['s256'], class: 'signin', username: 'Alice' })
    expect(ask.headers.Authorization).toBeUndefined()
    const login = at.gated()[0]
    expect(login.headers['X-Trust-Token']).toBe('t1.signin1.tag')
    expect(login.headers['X-Trust-Client']).toMatch(/^[A-Za-z0-9_-]{22}$/)
    expect(holder.token('signin', 'alice')?.token).toBe('t1.signin1.tag')
    holder.grant(answer, 'alice')
    expect(storedTrust.read(place, 'alice')?.token).toBe('t1.granted.tag')
  })

  test('while a sign-in finishes, the new session sends its granted token and never the guest one', async () => {
    const at = instance(s =>
      s.headers['X-Trust-Token'] === 't1.granted.tag' ? json({ ok: 1 }) : null
    )
    const { api, holder } = connection(ON, '~guest')
    await api.send('GET', '/servers/lobby')
    expect(at.gated()[0].headers['X-Trust-Token']).toBe('t1.general1.tag')
    const trust = {
      token: 't1.granted.tag',
      budget: 3000,
      expires_at: NOW + 3600,
      renew_at: NOW + 2880,
      level: 1,
    }
    holder.grant({ trust }, 'alice')
    const res = await api.send('GET', '/me/notices', undefined, {
      headers: { Authorization: 'Bearer new-session' },
    })
    expect(res.status).toBe(200)
    expect(at.gated().at(-1)?.headers['X-Trust-Token']).toBe('t1.granted.tag')
    expect(at.challenges()).toHaveLength(1)
    expect(holder.token('general', undefined, false)?.token).toBe('t1.general1.tag')
  })

  test('routes the server never asks a token for go without solving', async () => {
    const at = instance(() => json({}))
    const { api } = connection()
    for (const [method, path] of [
      ['GET', '/brand'],
      ['GET', '/settings'],
      ['GET', '/auth/words/alice'],
      ['GET', '/avatars/pairwise.png?v=12'],
      ['GET', '/avatars/a1/64'],
    ] as const)
      await api.send(method, path)
    expect(at.challenges()).toHaveLength(0)
    expect(at.gated().every(s => s.headers['X-Trust-Token'] === undefined)).toBe(true)
  })

  test('two accounts on one instance keep two tokens, and signing one out leaves the other', async () => {
    instance()
    const alice = connection(ON, 'alice')
    alice.api.setToken(Secret.of('a'))
    const bob = connection(ON, 'bob')
    bob.api.setToken(Secret.of('b'))
    await alice.api.send('GET', '/me')
    await bob.api.send('GET', '/me')
    const a = alice.holder.token('general')?.token
    const b = bob.holder.token('general')?.token
    expect(a).not.toBe(b)
    storedTrust.clear(place, 'alice')
    expect(storedTrust.read(place, 'alice')).toBeNull()
    expect(storedTrust.read(place, 'bob')?.token).toBe(b!)
  })

  test('an API answer that is a page says something in front of the instance checks browsers', async () => {
    instance(s =>
      s.path === '/servers/lobby'
        ? new Response('<html>checking</html>', { headers: { 'content-type': 'text/html' } })
        : null
    )
    const { api, holder } = connection({ pow: false })
    await api.send('GET', '/servers/lobby')
    expect(holder.state.get().proxyPage).toBe(true)
  })

  test('when the server will not give a challenge, its reason reaches the caller', async () => {
    instance(s =>
      s.path === '/pow/challenge'
        ? json(
            { error: 'Too many requests. Try again later', reason: { kind: 'rate' } },
            { status: 429, headers: { 'retry-after': '240' } }
          )
        : null
    )
    const { api } = connection()
    const failure = await api.send('GET', '/servers/lobby').then(
      () => null,
      (e: unknown) => e
    )
    expect(failure instanceof ApiError).toBe(true)
    expect((failure as ApiError).status).toBe(429)
    expect((failure as ApiError).retryAfter).toBe(240)
  })

  test('a check shows while it runs', async () => {
    instance()
    const { api, holder } = connection(ON, 'alice')
    holder.account = () => 'alice'
    api.setToken(Secret.of('s'))
    const seen: (string | null)[] = []
    const stop = checks.subscribe(() => void seen.push(checks.get().running?.account ?? null))
    await api.call(ops.me, {}).catch(() => {})
    stop()
    expect(seen).toContain('alice')
    expect(checks.get().running).toBeNull()
  })
})

describe('a hidden tab', () => {
  test('waits with renewals and solves for its socket', async () => {
    instance()
    setDeviceQueue(new SolveQueue(() => true))
    const shown = connection(ON, '~guest')
    const other = connection(ON, 'bob')
    other.api.setToken(Secret.of('b'))
    let renewed = false
    void other.holder.solve('general', { priority: 'renew-shown' }).then(() => (renewed = true))
    const token = await shown.holder.fresh('socket')
    expect(token).toBe('t1.general1.tag')
    await new Promise(r => setTimeout(r, 0))
    expect(renewed).toBe(false)
  })

  test('a socket ask joins a waiting renewal of the same token and runs it', async () => {
    instance()
    setDeviceQueue(new SolveQueue(() => true))
    const { holder } = connection(ON, '~guest')
    const renewal = holder.solve('general', { priority: 'renew-shown' })
    expect(await holder.fresh('socket')).toBe('t1.general1.tag')
    expect((await renewal)?.token).toBe('t1.general1.tag')
  })
})

describe('the realtime connection', () => {
  type Fake = {
    sent: string[]
    readyState: number
    onopen: (() => void) | null
    onmessage: ((e: { data: string }) => void) | null
    onclose: ((e: { code: number }) => void) | null
    send: (d: string) => void
    close: () => void
  }
  const opened = () => {
    const sockets: Fake[] = []
    const asked: string[] = []
    let next = 0
    const client = new WsClient({
      open: () => {
        const ws: Fake = {
          sent: [],
          readyState: 0,
          onopen: null,
          onmessage: null,
          onclose: null,
          send: d => void ws.sent.push(d),
          close: () => void (ws.readyState = 3),
        }
        sockets.push(ws)
        return ws as unknown as WebSocket
      },
      reachable: async () => true,
      trust: async () => {
        next += 1
        asked.push(`t1.socket${next}.tag`)
        return `t1.socket${next}.tag`
      },
      client: () => 'AAECAwQFBgcICQoLDA0ODw',
    })
    own(client, c => c.stop())
    return { client, sockets, asked }
  }
  const open = (ws: Fake) => {
    ws.readyState = 1
    ws.onopen?.()
  }
  const settle = () => new Promise(r => setTimeout(r, 0))

  test('signs in with a trust token', async () => {
    const { client, sockets } = opened()
    client.start(Secret.of('s'))
    await settle()
    open(sockets[0])
    const first = JSON.parse(sockets[0].sent[0])
    expect(first).toMatchObject({ type: 'auth', trust: 't1.socket1.tag' })
    expect(first.client).toBeUndefined()
  })

  test('a guest signs in with the client id its token is bound to', async () => {
    const { client, sockets } = opened()
    client.start(null)
    await settle()
    open(sockets[0])
    expect(JSON.parse(sockets[0].sent[0])).toMatchObject({
      type: 'auth',
      token: null,
      trust: 't1.socket1.tag',
      client: 'AAECAwQFBgcICQoLDA0ODw',
    })
  })

  test('trust_low asks for a new token for the one in use, and renewTrust moves the socket', async () => {
    const { client, sockets } = opened()
    const low: (string | null)[] = []
    client.onTrustLow = current => low.push(current)
    client.start(Secret.of('s'))
    await settle()
    open(sockets[0])
    sockets[0].onmessage?.({ data: '{"type":"trust_low"}' })
    expect(low).toEqual(['t1.socket1.tag'])
    expect(client.renewTrust('t1.new.tag')).toBe(true)
    expect(JSON.parse(sockets[0].sent.at(-1)!)).toEqual({ type: 'trust', trust: 't1.new.tag' })
    sockets[0].onmessage?.({ data: '{"type":"trust_low"}' })
    expect(low).toEqual(['t1.socket1.tag', 't1.new.tag'])
  })

  test('a socket refused for its token drops it and connects with a new one', async () => {
    const { client, sockets, asked } = opened()
    let refused = 0
    client.onTrustRefused = () => (refused += 1)
    const events: string[] = []
    client.onEvent = ev => events.push(ev.type)
    client.start(Secret.of('s'))
    await settle()
    open(sockets[0])
    sockets[0].onmessage?.({
      data: JSON.stringify({
        type: 'error',
        message: 'This instance needs a newer version of the app',
        reason: { kind: 'trust_required', control: 'trust_required' },
      }),
    })
    sockets[0].onclose?.({ code: 4029 })
    expect(refused).toBe(1)
    expect(events).toEqual([])
    expect(asked).toEqual(['t1.socket1.tag'])
  })
})

const table = () =>
  JSON.parse(
    readFileSync(
      join(fileURLToPath(new URL('../../../../..', import.meta.url)), 'assets/trust_classes.json'),
      'utf8'
    )
  ) as { routes: Record<string, string[]>; exempt: Record<string, string[]> }

describe('the routes the client knows', () => {
  test("the exempt ones are the server's exempt rows", () => {
    const rows = Object.values(table().exempt)
      .flat()
      .map(row => {
        const [method, path] = row.split(' ')
        return { method, path: path.replace(/\{[^}]+\}/g, 'x') }
      })
    for (const { method, path } of rows)
      expect([method, path, isExemptRoute(method, path)]).toEqual([method, path, true])
    expect(EXEMPT_ROUTES).toHaveLength(rows.length)
    expect(isExemptRoute('get', '/relay/stream?transport=ws')).toBe(true)
    expect(isExemptRoute('GET', '/avatars/pic?size=sm')).toBe(true)
    for (const [method, path] of [
      ['POST', '/brand'],
      ['POST', '/relay/stream'],
      ['GET', '/relay/stream/extra'],
      ['GET', '/avatars/'],
      ['GET', '/avatars//icon'],
      ['GET', '/openapiXjson'],
      ['GET', '/me'],
      ['GET', '/media/x'],
      ['GET', '/avatars'],
      ['POST', '/avatars/x'],
    ])
      expect(isExemptRoute(method, path)).toBe(false)
  })

  test("the sign-in ones are the server's sign-in classes", () => {
    const { routes } = table()
    const rows = [...routes.signin, ...routes.signin_all].map(row => {
      const [method, path] = row.split(' ')
      return { method, path: path.replace(/\{[^}]+\}/g, 'x') }
    })
    expect(rows.every(r => r.method === 'POST')).toBe(true)
    for (const { path } of rows) expect(isSigninRoute(path)).toBe(true)
    expect(SIGNIN_ROUTES).toHaveLength(rows.length)
    for (const path of ['/auth/logout', '/servers/x/join', '/me', '/auth/login/x'])
      expect(isSigninRoute(path)).toBe(false)
  })
})
