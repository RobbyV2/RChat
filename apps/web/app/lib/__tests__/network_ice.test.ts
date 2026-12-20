import { describe, expect, test } from 'bun:test'
import { ManualTime, flush } from '../clock'
import { IceCache } from '../ice'
import { noCandidates } from '../net/browser'
import { type Invoke } from '../platform/desktop'
import { type ProxyTag } from '../platform/network'
import { ShellIce, approved } from '../platform/network_ice'
import { answerConfig, OfferGate } from '../p2p/transport'
import { AUTO, createRelayBook } from '../relays'

const origin = 'https://chat.example'
const udp = 'turn:relay.example:3478?transport=udp'
const tls = 'turns:relay.example:443'
const credentials = { username: 'test-user', credential: 'temporary' }
const url = (port: number) => 'turn:127.0.0.1:' + port + '?transport=tcp'

function fixture() {
  const clock = new ManualTime(0)
  const events = new Map<string, (data?: unknown) => void>()
  const owners: ProxyTag[] = []
  let tickets = 0
  let offline = false
  const call: Invoke = async <T>(cmd: string, args?: unknown) => {
    expect(cmd).toBe('network_ice')
    const { owner, ticket, stream, servers } = args as {
      owner: ProxyTag
      ticket?: unknown
      stream?: number
      servers: RTCIceServer[]
    }
    owners.push(owner)
    if (offline || !servers.length) throw Error('held')
    if (owner.id.endsWith('/direct')) return { kind: 'direct' } as T
    if (stream !== undefined && !ticket) return { kind: 'ticket' } as T
    return {
      kind: 'relay',
      servers: [{ urls: url(owner.kind === 'identity' ? 45002 : 45001), ...credentials }],
    } as T
  }
  const shell = new ShellIce(
    origin,
    () => 'alice@chat.example',
    async () => {
      tickets++
      return { ticket: 'test-only', expires_at: clock.now() / 1000 + 600 }
    },
    call,
    clock,
    async (name, cb) => {
      events.set(name, cb)
      return () => {
        events.delete(name)
      }
    }
  )
  const cache = new IceCache(
    {
      origin: () => origin,
      info: () => ({ relay: true, stream: true, stun: [], turn: true, turns: [tls] }),
      fetch: async () => ({ ice_servers: [{ urls: [udp], ...credentials }], expires_at: 3600 }),
      now: () => clock.now(),
      shell,
    },
    { set: () => null, clear: () => {} }
  )
  return {
    cache,
    shell,
    clock,
    owners,
    tickets: () => tickets,
    events,
    hold: () => {
      offline = true
    },
  }
}

describe('Native ICE', () => {
  test('separates account and identity listeners and retains an explicit direct exception', async () => {
    const { cache, tickets, owners } = fixture()
    const first = await cache.setSignedIn(true)
    expect(first).toEqual({
      iceServers: [{ urls: url(45001), ...credentials }],
      iceTransportPolicy: 'relay',
    })
    expect(approved(first)).toBe(true)
    expect(approved({ ...first, iceTransportPolicy: 'all' })).toBe(false)
    expect(cache.instanceServers()).toEqual([{ urls: [udp, tls], ...credentials }])
    const book = createRelayBook(cache)
    expect(answerConfig(true, book, 'peer')).toEqual(noCandidates())
    let hits = 0
    const gate = new OfferGate(book, () => null, undefined, undefined, 'peer')
    gate.offer('peer', null, () => hits++)
    expect(hits).toBe(0)
    const second = await book.check(AUTO, 'peer')
    expect(second.config.iceServers?.[0]?.urls).toBe(url(45002))
    expect(answerConfig(true, book, 'peer')).toEqual(second.config)
    gate.offer('peer', null, () => hits++)
    expect(hits).toBe(1)
    const direct = await book.check(AUTO, 'direct')
    expect(direct.config.iceTransportPolicy).toBeUndefined()
    expect(direct.config.iceServers).toEqual(cache.instanceServers())
    expect(owners.some(o => o.kind === 'identity' && o.id === 'alice@chat.example/peer')).toBe(true)
    expect(tickets()).toBe(2)
    cache.dispose()
    expect(approved(first)).toBe(false)
  })
  test('renews at 80% and on a matching tunnel event, then releases timers and handlers', async () => {
    const { cache, clock, tickets, events } = fixture()
    await cache.setSignedIn(true)
    expect(tickets()).toBe(1)
    clock.advance(479999)
    expect(tickets()).toBe(1)
    clock.advance(1)
    await flush()
    expect(tickets()).toBe(2)
    const renew = (id: string) =>
      events.get('tunnel_renew')?.({
        owner: { kind: 'account', id },
        host: 'chat.example',
        port: 443,
      })
    renew('bob@chat.example')
    await flush()
    expect(tickets()).toBe(2)
    renew('alice@chat.example')
    await flush()
    expect(tickets()).toBe(3)
    cache.dispose()
    await flush()
    expect(events.size).toBe(0)
    expect(clock.pending).toBe(0)
  })
  test('a settings change invalidates old decisions before issuing any new candidates', async () => {
    const { cache, events, hold } = fixture()
    const before = await cache.setSignedIn(true)
    hold()
    events.get('proxy_state')?.({ kind: 'changed' })
    expect(approved(before)).toBe(false)
    expect(cache.config()).toEqual(noCandidates())
    await flush()
    expect(cache.config()).toEqual(noCandidates())
    cache.dispose()
  })
  test('guests with no relay are held without fetching a ticket', async () => {
    const { cache, tickets } = fixture()
    expect(await cache.setSignedIn(false)).toEqual(noCandidates())
    expect(tickets()).toBe(0)
    cache.dispose()
  })
})
