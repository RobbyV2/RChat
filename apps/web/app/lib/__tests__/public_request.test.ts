import { describe, expect, test } from 'bun:test'
import { ACCEPT, decode, encode, MEDIA_TYPE } from '../api/protobuf'
import {
  appAsset,
  clientConsent,
  instanceDocument,
  PublicRequest,
  publicPeerWake,
  publicSettings,
} from '../api/public'

const capture = async (request: PublicRequest) => {
  let seen: { url: string; init: RequestInit } | undefined
  await request.send(async (url, init = {}) => {
    seen = { url, init }
    return new Response('{}')
  })
  if (!seen) throw new Error('nothing was sent')
  return seen
}

const all = () => [
  instanceDocument('https://other.example', 'document', 1000),
  instanceDocument('https://other.example', 'wellKnown', 1000),
  publicSettings('https://chat.example/api/', 1000),
  clientConsent({ receipt: 'r1', action: 'allow' }),
  appAsset('fieldNotes'),
]

describe('public requests', () => {
  test('none carries a cookie, a token or a grant', async () => {
    for (const request of all()) {
      const { init } = await capture(request)
      expect(init.credentials).toBe('omit')
      const names = Object.keys(init.headers as Record<string, string>).map(n => n.toLowerCase())
      expect(names.filter(n => n !== 'accept' && n !== 'content-type')).toEqual([])
    }
  })

  test('each goes to its fixed address', () => {
    expect(all().map(r => r.url)).toEqual([
      'https://other.example/api/instance',
      'https://other.example/.well-known/rchat',
      'https://chat.example/api/v1/settings',
      '/api/auth/oidc/client-consent',
      '/app-examples/field-notes.json',
    ])
  })

  test('public API reads negotiate without changing well-known discovery', async () => {
    const { init } = await capture(instanceDocument('https://other.example', 'document', 1000))
    expect(init.method).toBe('GET')
    expect(init.redirect).toBe('manual')
    expect(init.headers).toEqual({ Accept: ACCEPT })
    expect(init.signal instanceof AbortSignal).toBe(true)
    expect(init.body).toBeUndefined()
    const wellKnown = await capture(instanceDocument('https://other.example', 'wellKnown', 1000))
    expect(wellKnown.init.headers).toEqual({ Accept: 'application/json' })
    const settings = await capture(publicSettings('https://other.example/api', 1000))
    expect(settings.init.headers).toEqual({ Accept: ACCEPT })
  })

  test('peer wakes use only direct public reads of their exact root, never retrying a write', async () => {
    const origin = 'https://peer.example'
    const request = { target: 't', site: 's', sender: 'a', ts: 1, nonce: 'n', proof: 'p' }
    const wake = (path?: string) =>
      publicPeerWake(
        origin,
        { ...request, extra: 'private' } as typeof request,
        new AbortController().signal,
        path
      )
    const answer = () => new Response(encode({}), { headers: { 'Content-Type': MEDIA_TYPE } })
    const redirected = answer()
    Object.defineProperty(redirected, 'redirected', { value: true })
    await publicSettings(origin + '/api', 1000).send(async () => redirected)
    expect((await capture(wake())).init.body).toBe(JSON.stringify(request))
    await instanceDocument(origin, 'document', 1000).send(async () => answer())
    expect((await capture(wake('/other'))).init.body).toBe(JSON.stringify(request))
    let calls = 0
    await wake().send(async (url, init) => {
      calls++
      expect(url).toBe(origin + '/api/v1/push/peer_wake')
      expect(init?.headers).toEqual({ 'Content-Type': MEDIA_TYPE })
      expect(decode(init?.body as Uint8Array)).toEqual(request)
      return new Response(null, { status: 415 })
    })
    expect(calls).toBe(1)
    expect((await capture(wake())).init.body).toBe(JSON.stringify(request))
  })

  test('a consent decision is posted to this site only', async () => {
    const { init } = await capture(clientConsent({ receipt: 'r1', action: 'describe' }))
    expect(init.method).toBe('POST')
    expect(init.mode).toBe('same-origin')
    expect(init.redirect).toBe('error')
    expect(init.cache).toBe('no-store')
    expect(JSON.parse(String(init.body))).toEqual({ receipt: 'r1', action: 'describe' })
  })

  test('fields outside a consent decision are not sent', async () => {
    const extra = { receipt: 'r1', action: 'cancel', token: 'tok' } as Parameters<
      typeof clientConsent
    >[0]
    const { init } = await capture(clientConsent(extra))
    expect(JSON.parse(String(init.body))).toEqual({ receipt: 'r1', action: 'cancel' })
  })

  test('a public request cannot be built outside its builders', () => {
    const Raw = PublicRequest as unknown as new (key: symbol, plan: object) => unknown
    expect(() => new Raw(Symbol('public request'), { url: 'https://x.example' })).toThrow()
  })
})
