import { test, expect } from 'bun:test'
import { ACCEPT, decode, encode, MEDIA_TYPE } from '../api/protobuf'
import { clientLogin, CLIENT_SSO, decideClientConsent, loopbackReturn } from '../client_sso'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'
import { challengeOf } from '../sso'

test('the consent page upgrades after describe and keeps absent loopback details absent', async () => {
  const calls: RequestInit[] = []
  const details = { origin: 'https://client.example', challenge: 'challenge' }
  own(globalThis.fetch, before => {
    globalThis.fetch = before
  })
  globalThis.fetch = (async (url, init) => {
    expect(url).toBe('/api/auth/oidc/client-consent')
    calls.push(init!)
    if (calls.length > 1) return new Response(null, { status: 415 })
    return new Response(encode(details), { headers: { 'Content-Type': MEDIA_TYPE } })
  }) as typeof fetch
  expect(await decideClientConsent('one', 'describe')).toEqual(details)
  await expect(decideClientConsent('one', 'allow')).rejects.toThrow()
  expect(calls).toHaveLength(2)
  for (const call of calls) {
    expect(call.mode).toBe('same-origin')
    expect(call.credentials).toBe('omit')
    expect(call.redirect).toBe('error')
    expect(new Headers(call.headers).get('Accept')).toBe(ACCEPT)
  }
  expect(new Headers(calls[1].headers).get('Content-Type')).toBe(MEDIA_TYPE)
  expect(decode(calls[1].body as Uint8Array)).toEqual({ receipt: 'one', action: 'allow' })
})

test('only the originating popup and instance complete this account’s challenge', async () => {
  const origin = 'https://beta.example',
    app = 'https://client.example'
  const account = testAccount('alice', origin)
  const before = Object.getOwnPropertyDescriptor(globalThis, 'window'),
    place = Object.getOwnPropertyDescriptor(globalThis, 'location')
  const target = Promise.withResolvers<URL>()
  let closed = false
  const replies: { payload: unknown; origin: string }[] = []
  const popup = {
    get closed() {
      return closed
    },
    close() {
      closed = true
    },
    location: { replace: (value: string) => target.resolve(new URL(value)) },
    postMessage: (payload: unknown, origin: string) => replies.push({ payload, origin }),
  }
  const w = Object.assign(new EventTarget(), { open: () => popup, location: new URL(app) })
  const emit = (source: unknown, origin: string, data: unknown) =>
    w.dispatchEvent(Object.assign(new Event('message'), { source, origin, data }))
  Object.defineProperty(globalThis, 'window', { configurable: true, value: w })
  Object.defineProperty(globalThis, 'location', { configurable: true, value: w.location })
  try {
    const result = clientLogin(account, 'local', new AbortController().signal)
    const start = await target.promise
    expect(start.origin).toBe(origin)
    expect(start.searchParams.get('origin')).toBe(app)
    expect(start.searchParams.get('return')).toBe('client')
    const challenge = start.searchParams.get('challenge')
    const ready = { type: CLIENT_SSO, challenge, ready: true },
      code = '1'.repeat(64)
    emit({}, origin, ready)
    emit(popup, app, ready)
    emit(popup, origin, { ...ready, challenge: 'old' })
    expect(replies).toHaveLength(0)
    emit(popup, origin, ready)
    expect(replies).toEqual([{ payload: { type: CLIENT_SSO, challenge, ack: true }, origin }])
    emit({}, origin, { type: CLIENT_SSO, challenge, code })
    emit(popup, app, { type: CLIENT_SSO, challenge, code })
    expect(closed).toBe(false)
    emit(popup, origin, { type: CLIENT_SSO, challenge, code })
    expect(await challengeOf((await result).verifier)).toBe(challenge!)
    expect(closed).toBe(true)
  } finally {
    if (before) Object.defineProperty(globalThis, 'window', before)
    else Reflect.deleteProperty(globalThis, 'window')
    if (place) Object.defineProperty(globalThis, 'location', place)
    else Reflect.deleteProperty(globalThis, 'location')
  }
})

test('CLI approval sends only the state and decision to a fixed loopback callback', () => {
  const details = {
    origin: 'http://127.0.0.1:1024',
    loopback_state: 'n'.repeat(43),
    challenge: 'p'.repeat(43),
    code: 'b'.repeat(64),
  }
  expect(loopbackReturn(details, true)).toBe(
    details.origin + '/sso?code=' + details.code + '&state=' + details.loopback_state
  )
  expect(loopbackReturn(details, false)).toBe(
    details.origin + '/sso?error=denied&state=' + details.loopback_state
  )
  for (const origin of [
    'http://127.0.0.1:1023',
    'http://127.0.0.1:65536',
    'http://127.0.0.1:2345/elsewhere',
    'http://127.0.0.1:2345@example.org',
    'https://example.org:1234',
  ])
    expect(() => loopbackReturn({ ...details, origin }, true)).toThrow()
  expect(() => loopbackReturn({ ...details, loopback_state: undefined }, true)).toThrow()
  expect(() => loopbackReturn({ ...details, code: undefined }, true)).toThrow()
})
