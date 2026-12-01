import { flush, testClock, type ManualTime } from './helpers/test_clock'
import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { home, api } from './home_instance'
import { secretsKey } from '../passwords'
import { forwardKey } from '../forward'
import { devicePush, newPushDevice } from '../push_device_settings'
import { loadApiHistory, useApiDoc } from '../api_console'
import { historyKey } from '../openapi'
import { useStore, resetSessionCaches } from '../store'
import { logoutAnswer, me, serverDetail } from './fixtures'
import { Secret } from '../secret'
import { writeJson } from '../api/masks'

let clock: ManualTime
beforeEach(() => {
  clock = testClock()
})

const st = () => useStore.getState()
const realFetch = globalThis.fetch
const g = globalThis as { window?: unknown; document?: unknown }
const realWindow = g.window
const realDocument = g.document

type Call = { method: string; url: string; auth: string | null }
let calls: Call[] = []
let reply: (url: string) => Response

beforeEach(() => {
  resetSessionCaches()
  calls = []
  reply = () => new Response('[]')
  g.window = {
    location: { pathname: '/', href: 'http://x/', origin: 'http://x', protocol: 'http:' },
    history: { state: null, pushState: () => {}, replaceState: () => {} },
  }
  g.document = { cookie: '' }
  globalThis.fetch = (async (input: string | URL | Request, init?: RequestInit) => {
    const url = String(input)
    const headers = (init?.headers ?? {}) as Record<string, string>
    calls.push({ method: init?.method ?? 'GET', url, auth: headers.Authorization ?? null })
    return reply(url)
  }) as typeof fetch
})

afterEach(() => {
  globalThis.fetch = realFetch
  g.window = realWindow
  g.document = realDocument
  api.setToken(null)
  useStore.setState({ token: null, me: null, view: null, servers: {}, error: null, notices: [] })
})

describe('session', () => {
  test('logout sends the last read marks, then revokes the token it used', async () => {
    reply = url =>
      Response.json(
        url.endsWith('/auth/logout') ? logoutAnswer : { scope: 'd424242', last_read: 1_000_000_000 }
      )
    useStore.setState({ token: null })
    st().logout()
    await flush()
    calls = []
    api.setToken(Secret.of('tok'))
    useStore.setState({ token: Secret.of('tok'), me: me('bob'), authExpired: false, reads: {} })
    st().markRead('d424242', 1_000_000_000)
    st().logout()
    expect(st().token).toBeNull()
    api.setToken(Secret.of('next'))
    await clock.pass(7_000)
    const posts = calls.filter(c => c.method === 'POST')
    expect(posts.map(c => [c.url.replace(/^.*\/api/, ''), c.auth])).toEqual([
      ['/read', 'Bearer tok'],
      ['/auth/logout', 'Bearer tok'],
    ])
  })

  test('logout forgets the server passwords kept on this device', () => {
    const real = (globalThis as { localStorage?: unknown }).localStorage
    const storage = new Map<string, string>()
    Object.assign(globalThis, {
      localStorage: {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, v: string) => void storage.set(k, v),
        removeItem: (k: string) => void storage.delete(k),
      },
    })
    const key = home.scoped(secretsKey('bob'))
    const other = home.scoped(secretsKey('carol'))
    storage.set(key, '{"v":1,"servers":{"vault":{"1":"secret"}}}')
    storage.set(other, '{"v":1,"servers":{}}')
    useStore.setState({ token: null, me: me('bob'), authExpired: true })
    st().logout()
    expect(storage.has(key)).toBe(false)
    expect(storage.has(other)).toBe(true)
    Object.assign(globalThis, { localStorage: real })
  })

  test('logout forgets guest grants and the forward clipboard on this device', () => {
    const real = (globalThis as { localStorage?: unknown }).localStorage
    const storage = new Map<string, string>()
    Object.assign(globalThis, {
      localStorage: {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, v: string) => void storage.set(k, v),
        removeItem: (k: string) => void storage.delete(k),
      },
    })
    const grants = home.scoped('rchat_guest_grants')
    const signedOutPush = { ...newPushDevice(), enabled: true, previews: true }
    const otherPush = { ...newPushDevice(), enabled: true }
    devicePush.write(signedOutPush, home.origin, 'bob')
    devicePush.write(otherPush, home.origin, 'carol')
    const clip = home.scoped(forwardKey('bob'))
    const other = home.scoped(forwardKey('carol'))
    storage.set(grants, '{"vault":"g"}')
    storage.set(clip, '{"v":1}')
    storage.set(other, '{"v":1}')
    useStore.setState({ token: null, me: me('bob'), authExpired: true })
    st().logout()
    const released = devicePush.read(home.origin, 'bob')
    expect(released?.id).not.toBe(signedOutPush.id)
    expect(released).toMatchObject({ enabled: false, dismissed: true, previews: false })
    expect(devicePush.read(home.origin, 'carol')).toEqual(otherPush)
    expect(storage.has(grants)).toBe(false)
    expect(storage.has(clip)).toBe(false)
    expect(storage.has(other)).toBe(true)
    Object.assign(globalThis, { localStorage: real })
  })

  test('logout forgets the API console history; old saved paths with secrets are rewritten', () => {
    const real = (globalThis as { localStorage?: unknown }).localStorage
    const storage = new Map<string, string>()
    Object.assign(globalThis, {
      localStorage: {
        getItem: (k: string) => storage.get(k) ?? null,
        setItem: (k: string, v: string) => void storage.set(k, v),
        removeItem: (k: string) => void storage.delete(k),
      },
    })
    const key = home.scoped(historyKey('bob'))
    const other = home.scoped(historyKey('carol'))
    storage.set(
      key,
      JSON.stringify({
        v: 1,
        items: [
          {
            op: 'run_hook',
            method: 'POST',
            path: '/api/webhooks/7/s3cr3t',
            status: 204,
            at: 1,
            values: { params: { id: '7', token: '[redacted]' }, body: '' },
          },
        ],
      })
    )
    storage.set(other, '{"v":2,"items":[]}')
    loadApiHistory('bob')
    expect((storage.get(key) ?? '').includes('s3cr3t')).toBe(false)
    expect(JSON.stringify(useApiDoc.getState().history).includes('s3cr3t')).toBe(false)
    expect(useApiDoc.getState().history.items).toHaveLength(1)
    useStore.setState({ token: null, me: me('bob'), authExpired: true })
    st().logout()
    expect(storage.has(key)).toBe(false)
    expect(storage.has(other)).toBe(true)
    loadApiHistory(null)
    Object.assign(globalThis, { localStorage: real })
  })

  test('refreshing the account only takes the password kind', async () => {
    reply = () =>
      new Response(writeJson(me('bob', { password_kind: 'words', appear_offline: false })))
    api.setToken(Secret.of('tok'))
    useStore.setState({ token: Secret.of('tok'), me: me('bob', { appear_offline: true }) })
    await st().refreshAccount()
    expect(st().me?.password_kind).toBe('words')
    expect(st().me?.appear_offline).toBe(true)
  })

  test('a failed login without an error text says something', async () => {
    reply = () => new Response('{}', { status: 500, statusText: '' })
    await st().login({ username: 'bob', password: 'x' } as never)
    expect(st().error).toBe('HTTP 500')
  })

  test('an expired session does not try to revoke a dead token', () => {
    api.setToken(Secret.of('tok'))
    useStore.setState({ token: Secret.of('tok'), me: me('bob'), authExpired: true })
    st().logout()
    expect(calls.some(c => c.url.endsWith('/auth/logout'))).toBe(false)
  })

  test('a server that answers banned is dropped once with a notice and no error toast', async () => {
    reply = url =>
      url.includes('/servers/club')
        ? new Response(writeJson({ error: 'You are banned from this server' }), {
            status: 403,
          })
        : new Response('[]')
    api.setToken(Secret.of('tok'))
    const club = { name: 'club', display_name: 'Club', has_password: false }
    useStore.setState({
      token: Secret.of('tok'),
      me: me('bob', { servers: [club] } as never),
      servers: { lounge: serverDetail('lounge') },
      view: { kind: 'channel', server: 'lounge', channelId: 1 },
    })
    await st().openServer('club')
    await st().openServer('club')
    expect(st().error).toBeNull()
    expect(st().notices.map(n => [n.lead, n.name])).toEqual([['You were banned from', 'Club']])
    expect(st().me?.servers.some(s => s.name === 'club')).toBe(false)
    expect(st().view).toEqual({ kind: 'channel', server: 'lounge', channelId: 1 })
    reply = () => new Response('[]')
  })
})
