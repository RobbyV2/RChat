import { afterEach, beforeEach, describe, expect, test } from 'bun:test'
import { IceCache, probeAddress } from '../ice'
import { NO_PROXY_RELAY, noCandidates, requireIce, routeIce, webProxy } from '../net/browser'
import { unload } from '../perms'
import { answerConfig, OfferGate } from '../p2p/transport'
import { AUTO, createRelayBook, defaultRelays } from '../relays'
import { loadPerms } from './helpers/perms'

const origin = 'https://chat.example'
const stun = 'stun:stun.example'
const udp = 'turn:udp.example?transport=udp'
const tcp = 'turn:tcp.example?transport=tcp'
const tls = 'turns:tls.example'
const credentials = { username: 'member', credential: 'temporary' }

const original = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')
beforeEach(async () => {
  const kept = new Map<string, string>()
  Object.defineProperty(globalThis, 'localStorage', {
    configurable: true,
    value: {
      getItem: (key: string) => kept.get(key) ?? null,
      setItem: (key: string, value: string) => kept.set(key, value),
      removeItem: (key: string) => kept.delete(key),
    },
  })
  await loadPerms()
})
afterEach(() => {
  if (original) Object.defineProperty(globalThis, 'localStorage', original)
  else Reflect.deleteProperty(globalThis, 'localStorage')
})

function cache(urls: string[]) {
  return new IceCache(
    {
      origin: () => origin,
      info: () => ({ stun: [stun], turn: true, relay: false }),
      fetch: async () => ({ ice_servers: [{ urls, ...credentials }], expires_at: 600 }),
      now: () => 0,
    },
    { set: () => null, clear: () => {} }
  )
}

describe('Browser proxy', () => {
  test('one device choice, independent of accounts and absent by default', () => {
    for (const text of [null, '', '{', '{"v":2,"on":true}', '{"v":1,"on":1}'])
      expect(webProxy.decode(text)).toBe(false)
    expect(webProxy.key()).toBe('rchat_proxy_web')
    expect(webProxy.read()).toBe(false)
    expect(webProxy.write(true)).toBe(true)
    expect(webProxy.read()).toBe(true)
    expect(webProxy.decode(webProxy.encode(false))).toBe(false)
  })

  test('hosted, P2P and unhooked answers share the filtered relay list and retain credentials', async () => {
    const ice = cache([udp, tcp, tls])
    const book = createRelayBook(ice)
    const normal = await ice.setSignedIn(true)
    expect(normal).toEqual({ iceServers: [{ urls: [udp, tcp, tls], ...credentials }] })
    webProxy.write(true)
    ice.policy = 'all'
    const routed: RTCConfiguration = {
      iceServers: [
        { urls: tls, ...credentials },
        { urls: tcp, ...credentials },
      ],
      iceTransportPolicy: 'relay',
    }
    expect(ice.relayActive()).toBe(true)
    expect(ice.config()).toEqual(routed)
    expect(answerConfig(false, book)).toEqual(routed)
    expect(answerConfig(true, book)).toEqual(routed)
    expect((await book.check(AUTO)).config).toEqual(routed)
    expect(ice.instanceServers()).toEqual(normal.iceServers!)
    expect(requireIce({ ...normal, bundlePolicy: 'max-bundle' }, origin)).toEqual({
      ...routed,
      bundlePolicy: 'max-bundle',
    })
    webProxy.write(false)
    ice.policy = null
    expect(ice.config()).toEqual(normal)
    ice.dispose()
  })

  test('no guest, UDP-only, disabled-helper or missing-rules fallback can open a direct leg', async () => {
    webProxy.write(true)
    const ice = cache([udp])
    const book = createRelayBook(ice)
    const gate = new OfferGate(book, () => null)
    let answered = false
    const answer = () => {
      answered = true
    }
    for (const signedIn of [false, true]) {
      expect(await ice.setSignedIn(signedIn)).toEqual(noCandidates())
      expect(book.resolve()).toEqual({ ok: false, error: NO_PROXY_RELAY })
      gate.offer('peer', {}, answer)
    }
    expect(answered).toBe(false)
    expect(answerConfig(true, book)).toEqual(noCandidates())
    const unavailable = await probeAddress({ iceServers: [{ urls: udp }] }, 1, () => {
      answered = true
      throw Error('opened')
    })
    expect(unavailable).toBe('unknown')
    expect(answered).toBe(false)
    const relay = cache([tls])
    await relay.setSignedIn(true)
    relay.setHelpers(false)
    expect(relay.config()).toEqual(noCandidates())
    relay.setHelpers(true)
    unload()
    try {
      expect(relay.config()).toEqual(noCandidates())
      expect(() => requireIce({ iceServers: [{ urls: tls }] }, origin)).toThrow(NO_PROXY_RELAY)
    } finally {
      await loadPerms()
      ice.dispose()
      relay.dispose()
    }
  })

  test('disclose only usable hosts, reject a pinned UDP choice before probing it', async () => {
    webProxy.write(true)
    const ice = cache([])
    const book = createRelayBook(ice)
    book.save({ ...defaultRelays(), relays: [{ url: udp }, { url: tcp, ...credentials }] })
    let probed = false
    book.probe = async () => {
      probed = true
      return true
    }
    await expect(book.check(udp)).rejects.toThrow(NO_PROXY_RELAY)
    expect(probed).toBe(false)
    const plan = await book.check(AUTO)
    expect(plan.declared).toEqual(['tcp.example'])
    expect(plan.config).toEqual({
      iceServers: [{ urls: tcp, ...credentials }],
      iceTransportPolicy: 'relay',
    })
    expect((await book.check(tcp)).declared).toEqual(['tcp.example'])
    expect(probed).toBe(true)
    let answered = false
    new OfferGate(book, () => null).offer('peer', { relays: ['other.example'] }, () => {
      answered = true
    })
    expect(answered).toBe(true)
    ice.dispose()
  })

  test('stale, malformed and unparseable routes are closed', () => {
    const config = { iceServers: [{ urls: tcp }] }
    expect(routeIce(config, origin)).toBe(config)
    webProxy.write(true)
    expect(routeIce(config, 'file:///')).toBeNull()
    expect(routeIce(config, 'broken')).toBeNull()
    expect(routeIce({ iceServers: [{ urls: 'turn:bad/path' }] }, origin)).toBeNull()
  })
})
