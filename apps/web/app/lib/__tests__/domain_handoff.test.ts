import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { runInNewContext } from 'node:vm'
import { ACCEPT, decode, encode, MEDIA_TYPE } from '../api/protobuf'
import { toBase64Url } from '../bytes'
import { sha256 } from '../crypto/hash'
import { signer } from '../crypto/sig'
import { SUITE } from '../crypto/suite'
import { client } from '../client/client'
import {
  askHandoff,
  consumeHandoff,
  finishHandoff,
  handoffStart,
  prepareHandoff,
  verifyHandoffSite,
} from '../domain_handoff'
import { rulesBase, setRulesBase } from '../perms_load'
import { challengeOf, INTENT_TTL_MS } from '../sso'
import type { StorageLike } from '../settings'
import { me } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'

const target = 'https://students.example.org:8443'
const source = 'https://chat.example.org'
const now = 1800000000000
const at = now / 1000
const utf8 = new TextEncoder()
const code = toBase64Url(new Uint8Array(32).fill(8))

// Local signed discovery fixtures only. No login or network calls.
function fixture(current = target, sources = [source]) {
  const key = signer(SUITE.h1, new Uint8Array(32).fill(5))
  try {
    const pub = toBase64Url(key.publicKey())
    const kid = toBase64Url(sha256(utf8.encode(JSON.stringify({ kty: 'RC-H1', pub }))))
    const id = 'example-instance'
    const domains = [target, source]
    const message = JSON.stringify([
      'rchat-handoff-v1',
      id,
      source,
      current,
      [...domains].sort(),
      [...sources].sort(),
      at,
    ])
    const sig = toBase64Url(key.sign(utf8.encode(message)))
    const info = {
      software: 'rchat',
      name: 'Chat',
      host: new URL(current).host,
      id,
      api_version: '1.1',
      api_url: current + '/api',
      public_url: current,
      jwks_uri: current + '/.well-known/jwks.json',
      ws_url: current.replace('https:', 'wss:') + '/api/ws',
      features: {},
      site: {
        primary: source,
        domain: current,
        domains,
        handoff: sources.map(origin => ({ origin, mode: 'ask' })),
        handoff_proof: { kid, at, sig },
      },
    }
    return { info, keys: { keys: [{ kid, pub, kty: 'RC-H1', alg: 'RC-H1', use: 'sig' }] } }
  } finally {
    key.free()
  }
}

function tab(): StorageLike {
  const values = new Map<string, string>()
  return {
    getItem: key => values.get(key) ?? null,
    setItem: (key, value) => void values.set(key, value),
    removeItem: key => void values.delete(key),
  }
}

// Emulate two independent origins in a tab. Only the fragment crosses from
// one to the other. Exercise the actual account book and request decoders.
async function exchangeFlow(competingLogin: boolean, binarySite?: string) {
  testClock(now)
  own(rulesBase(), setRulesBase)
  setRulesBase('/wasm')
  const sourceSite = fixture(source, [])
  const targetSite = fixture()
  const view = await verifyHandoffSite(targetSite.info, targetSite.keys, target, now)
  const storage = tab()
  const start = new URL(await prepareHandoff(view!, source, storage, now))
  const initial = handoffStart(start.hash, source)!
  const sourceStore = tab()
  const targetStore = tab()
  const from = 'a'.repeat(64)
  const issued = 'b'.repeat(64)
  const other = 'c'.repeat(64)
  const sessionId = '4'.repeat(32)
  const user = me('alice')
  sourceStore.setItem('rchat_token:alice', from)
  sourceStore.setItem(
    'rchat_book',
    JSON.stringify({
      v: 1,
      instances: [
        { id: view!.info.id, origin: source, name: 'Chat', accounts: [{ username: 'alice' }] },
      ],
    })
  )
  const page = (url: URL, local: StorageLike) => {
    const location = Object.assign(url, { replace: (to: string) => destinations.push(to) })
    const window = {
      location,
      localStorage: local,
      sessionStorage: local === targetStore ? storage : tab(),
      isSecureContext: true,
      matchMedia: () => ({ matches: false }),
    }
    Object.assign(window, { self: window, top: window })
    for (const [key, value] of Object.entries({ location, window, localStorage: local })) {
      own(Object.getOwnPropertyDescriptor(globalThis, key), old => {
        if (old) Object.defineProperty(globalThis, key, old)
        else Reflect.deleteProperty(globalThis, key)
      })
      Object.defineProperty(globalThis, key, { configurable: true, value })
    }
  }
  const destinations: string[] = []
  own(client.book.getState(), book => client.book.setState(book, true))
  own(globalThis.fetch, before => {
    globalThis.fetch = before
  })
  let exchanges = 0
  const discarded: string[] = []
  globalThis.fetch = (async (input: string, options: RequestInit) => {
    const url = new URL(input)
    expect(url.origin).toBe(location.origin)
    expect(options.mode).toBe('same-origin')
    expect(options.redirect).toBe('error')
    expect(options.credentials).toBe('omit')
    expect(options.cache).toBe('no-store')
    const headers = new Headers(options.headers)
    const auth = headers.get('Authorization')
    const binary = url.origin === binarySite
    const answer = (value: unknown) =>
      binary
        ? new Response(encode(value), { headers: { 'Content-Type': MEDIA_TYPE } })
        : Response.json(value)
    expect(headers.get('Accept')).toBe(
      url.pathname === '/.well-known/jwks.json' ? 'application/json' : ACCEPT
    )
    if (options.body)
      expect(headers.get('Content-Type')).toBe(binary ? MEDIA_TYPE : 'application/json')
    if (url.pathname.startsWith('/api/v1/me/sessions')) {
      expect(url.origin).toBe(target)
      expect(auth).toBe('Bearer ' + issued)
      if (options.method === 'GET')
        return answer({
          sessions: [
            { id: '5'.repeat(32), current: false, method: 'password' },
            { id: sessionId, current: true, method: 'handoff' },
          ],
        })
      expect(options.method).toBe('DELETE')
      discarded.push(url.pathname)
      return answer({ ok: true })
    }
    const signed = ['/api/v1/me', '/api/v1/auth/handoff'].includes(url.pathname)
    expect(auth).toBe(signed ? 'Bearer ' + from : null)
    const site = url.origin === source ? sourceSite : targetSite
    if (url.pathname === '/api/v1/instance') return answer(site.info)
    if (url.pathname === '/.well-known/jwks.json') return Response.json(site.keys)
    if (url.pathname === '/api/v1/auth/handoff/pair') {
      expect(url.searchParams.get('to')).toBe(target)
      return answer({ mode: 'ask', host: new URL(target).host, name: 'Students' })
    }
    if (url.pathname === '/api/v1/me') return answer(user)
    const body = binary ? decode(options.body as Uint8Array) : JSON.parse(String(options.body))
    if (url.pathname === '/api/v1/auth/handoff') {
      expect(url.origin).toBe(source)
      expect(body).toEqual({ to: target, challenge: initial.challenge, prompt: 'consent' })
      return answer({ code })
    }
    expect(url.pathname).toBe('/api/v1/auth/handoff/exchange')
    expect(url.origin).toBe(target)
    expect(body.code).toBe(code)
    expect(await challengeOf(body.verifier)).toBe(initial.challenge)
    exchanges++
    if (competingLogin) targetStore.setItem('rchat_token:alice', other)
    return answer({ user, token: issued })
  }) as typeof fetch
  const { signal } = new AbortController()
  page(start, sourceStore)
  const ask = await askHandoff(start.hash, signal)
  expect(ask.choices).toEqual([{ username: 'alice', display: null }])
  expect(destinations).toHaveLength(0)
  await ask.decide('alice')
  const back = new URL(destinations[0])
  expect(back.origin + back.pathname).toBe(target + '/handoff/return/')
  expect(back.search).toBe('')
  page(back, targetStore)
  if (competingLogin) {
    await expect(finishHandoff(back.hash, signal)).rejects.toThrow()
    expect(discarded).toEqual(['/api/v1/me/sessions/' + sessionId])
    expect(destinations).toHaveLength(1)
  } else {
    await finishHandoff(back.hash, signal)
    expect(discarded).toHaveLength(0)
    expect(destinations.at(-1)).toBe('/')
  }
  expect(sourceStore.getItem('rchat_token:alice')).toBe(from)
  expect(targetStore.getItem('rchat_token:alice')).toBe(competingLogin ? other : issued)
  await expect(finishHandoff(back.hash, signal)).rejects.toThrow()
  expect(exchanges).toBe(1)
}

test('approved sign-in keeps credentials on their own origin and redeems only once', () =>
  exchangeFlow(false))

test('handoff negotiates independently on each site and keeps JWKS in JSON', async () => {
  await exchangeFlow(false, source)
  await exchangeFlow(true, target)
})

test('a competing login wins and only the unclaimed handoff session is discarded', () =>
  exchangeFlow(true))

test('verified source and target name one site, only incoming ask pairs can start', async () => {
  const { info, keys } = fixture()
  const incoming = await verifyHandoffSite(info, keys, target, now)
  expect(incoming?.sources).toEqual([source])
  const other = fixture(source, [])
  const outgoing = await verifyHandoffSite(
    { ...other.info, site: { ...other.info.site, handoff: undefined } },
    keys,
    source,
    now
  )
  expect(outgoing?.site).toBe(incoming?.site)
  expect(outgoing?.sources).toEqual([])
  await expect(prepareHandoff(outgoing!, target, tab(), now)).rejects.toThrow()
})

test('unsigned, stale, misdirected and ambiguous proofs never authorize an offer', async () => {
  const { info, keys } = fixture()
  const { site } = info
  for (const changes of [
    { handoff_proof: undefined },
    { domain: source },
    { primary: target },
    { domains: [target] },
    { handoff: [{ origin: source, mode: 'auto' }] },
    { handoff: [{ origin: 'https://unknown.example.org', mode: 'ask' }] },
    { handoff: [...site.handoff, ...site.handoff] },
    { handoff_proof: { ...site.handoff_proof, sig: code } },
  ]) {
    expect(
      await verifyHandoffSite({ ...info, site: { ...site, ...changes } }, keys, target, now)
    ).toBeNull()
  }
  expect(await verifyHandoffSite(info, keys, source, now)).toBeNull()
  expect(await verifyHandoffSite({ ...info, id: 'swapped' }, keys, target, now)).toBeNull()
  expect(
    await verifyHandoffSite(info, { keys: [...keys.keys, ...keys.keys] }, target, now)
  ).toBeNull()
  expect(await verifyHandoffSite(info, keys, target, now + 121000)).toBeNull()
  expect(await verifyHandoffSite(info, keys, target, now - 31000)).toBeNull()
})

test('fresh PKCE verifier stays in its tab, and a valid return is consumed once', async () => {
  const { info, keys } = fixture()
  const view = await verifyHandoffSite(info, keys, target, now)
  const storage = tab()
  const first = new URL(await prepareHandoff(view!, source, storage, now))
  const next = new URL(await prepareHandoff(view!, source, storage, now))
  expect(next.origin + next.pathname).toBe(source + '/handoff/')
  expect(next.search).toBe('')
  const request = handoffStart(next.hash, source)!
  expect(request.to).toBe(target)
  const previous = handoffStart(first.hash, source)
  if (!previous) throw new Error('Expected a valid first request.')
  expect(request.state).not.toBe(previous.state)
  expect(request.challenge).not.toBe(previous.challenge)
  const result = '#code=' + code + '&state=' + request.state
  expect(consumeHandoff(result, target, tab(), now)).toBeNull()
  const held = consumeHandoff(result, target, storage, now)
  if (!held || held === 'cancelled') throw Error('Expected a valid local return.')
  expect(held.site).toBe(request.site)
  expect(held.source).toBe(source)
  expect(held.code).toBe(code)
  expect(next.href).not.toContain(held.verifier)
  expect(await challengeOf(held.verifier)).toBe(request.challenge)
  expect(consumeHandoff(result, target, storage, now)).toBeNull()
})

test('reject unsafe destinations, silent prompts, duplicate fields, and stale or wrong state', async () => {
  const { info, keys } = fixture()
  const view = await verifyHandoffSite(info, keys, target, now)
  const storage = tab()
  const url = new URL(await prepareHandoff(view!, source, storage, now))
  for (const to of [
    source,
    'http://students.example.org',
    target + '/elsewhere',
    target + '#x',
    'https://name@students.example.org',
    'https://127.0.0.1',
    'https://students.example.org:443',
  ]) {
    const fields = new URLSearchParams(url.hash.slice(1))
    fields.set('to', to)
    expect(handoffStart('#' + fields, source)).toBeNull()
  }
  expect(handoffStart(url.hash + '&prompt=none', source)).toBeNull()
  expect(handoffStart(url.hash + '&state=' + code, source)).toBeNull()
  const key = 'rchat_handoff@' + target
  const raw = storage.getItem(key)!
  const state = handoffStart(url.hash, source)!.state
  const result = '#code=' + code + '&state=' + state
  for (const bad of [
    '#code=' + code + '&state=' + code,
    result + '&code=' + code,
    result + '&error=access_denied',
  ]) {
    storage.setItem(key, raw)
    expect(consumeHandoff(bad, target, storage, now)).toBeNull()
    expect(storage.getItem(key)).toBeNull()
  }
  storage.setItem(key, raw)
  expect(consumeHandoff(result, target, storage, now + INTENT_TTL_MS)).toBeNull()
  storage.setItem(key, raw)
  expect(consumeHandoff('#error=access_denied&state=' + state, target, storage, now)).toBe(
    'cancelled'
  )
})

test('the service worker never handles either sign-in navigation, including its offline fallback', () => {
  const worker = readFileSync(new URL('../../../public/sw.js', import.meta.url), 'utf8')
  let navigate: (event: unknown) => void = () => {
    throw Error('Missing fetch handler')
  }
  runInNewContext(worker, {
    self: {
      location: new URL(target),
      addEventListener: (name: string, handler: typeof navigate) => {
        if (name === 'fetch') navigate = handler
      },
    },
    URL,
  })
  for (const path of ['/handoff', '/handoff/', '/handoff/return', '/handoff/return/']) {
    navigate({
      request: { url: target + path, mode: 'navigate', method: 'GET' },
      respondWith: () => {
        throw Error('Worker intercepted sign-in')
      },
    })
  }
})
