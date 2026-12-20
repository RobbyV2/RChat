import { describe, expect, test } from 'bun:test'
import cases from '../../../../../assets/proxy_cases.json'
import { browserIce, previewRoute, type RouteQuery } from '../net/routes'
import { jsBuild, wasmBuild } from './helpers/perms'

const settings = JSON.stringify({
  v: 1,
  mode: 'chain',
  chain: [
    { kind: 'socks5', id: 'abcdefgh', host: '10.0.0.1', port: 1080 },
    { kind: 'http', id: 'ijklmnop', host: 'second.example', port: 8080, tls: true },
  ],
})
const query = (host: string, port: number, entry: string): RouteQuery => {
  const dest = { host, port, ownPorts: [443] }
  switch (entry) {
    case 'account':
      return { ...dest, entry, tag: { kind: 'account', id: 'a' } }
    case 'engine':
      return { ...dest, entry, engine: 'tor' }
    case 'configured':
      return { ...dest, entry, service: 'http://127.0.0.1:9000' }
    case 'preview':
    case 'webview':
    case 'federation':
      return { ...dest, entry }
    default:
      throw new Error('unknown entry')
  }
}

for (const [name, build] of [
  ['WebAssembly', wasmBuild],
  ['JavaScript', jsBuild],
] as const) {
  describe('network routes in ' + name, () => {
    test('each entry agrees with the shared admission cases', async () => {
      const rules = await build()
      for (const c of cases) {
        const actual = previewRoute(query(c.host, c.port, c.entry), settings, rules)
        expect([c.host, c.entry, actual?.status === 'allowed']).toEqual([
          c.host,
          c.entry,
          c.allowed,
        ])
      }
    })
    test('missing, unreadable, paused, and newer settings are distinct', async () => {
      const rules = await build()
      const dest = query('chat.example', 443, 'webview')
      const route = (text: string | null) => previewRoute(dest, text, rules)
      expect(route(null)).toEqual({ proxy: false, status: 'lookup', path: 'direct' })
      expect(route('')).toEqual({ proxy: true, status: 'held', path: 'unreadable' })
      expect(route('{"v":9}')).toEqual({ proxy: true, status: 'held', path: 'newer' })
      expect(route('{"v":1,"mode":"direct","chain":[],"paused":true}')).toEqual({
        proxy: true,
        status: 'held',
        path: 'paused',
      })
      expect(route(settings)).toEqual({ proxy: true, status: 'allowed', path: 'chain' })
    })
    test('a browser using a proxy retains only TCP and TLS relay URLs with the right credentials', async () => {
      const rules = await build()
      const origin = new URL('https://chat.example')
      const stun = { urls: 'stun:relay.example' }
      const udp = { urls: 'turn:relay.example?transport=udp' }
      const tcp = { urls: 'turn:relay.example?transport=tcp', username: 'bob', credential: 'one' }
      const tls = { urls: 'turns:relay.example', username: 'alice', credential: 'two' }
      const list = [stun, udp, { ...tcp, urls: [tcp.urls, udp.urls] }, tls]
      expect(browserIce(origin, list, true, rules)).toEqual({
        iceTransportPolicy: 'relay',
        iceServers: [tls, tcp],
      })
      expect(browserIce(origin, [stun, udp], true, rules)).toBeNull()
      expect(browserIce(origin, [stun, udp, tcp], false, rules)).toEqual({
        iceServers: [stun, udp, tcp],
      })
      expect(browserIce(origin, [{ urls: 'turn:localhost?transport=tcp' }], true, rules)).toBeNull()
      expect(
        browserIce(
          origin,
          Array.from({ length: 33 }, () => tcp),
          true,
          rules
        )
      ).toBeNull()
    })
  })
}
