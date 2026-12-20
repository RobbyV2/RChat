import { afterEach, describe, expect, test } from 'bun:test'
import { flush } from './helpers/test_clock'
import { b64u } from '../p2p/canonical'
import { P2pStore, removeP2pDb } from '../p2p/db'
import type { Message } from '../p2p/frames'
import { LOCAL } from '../p2p/limits'
import type { Session } from '../p2p/session'
import { Sync, type SyncDeps } from '../p2p/sync'
import { ManualClock } from './p2p_net'

// Pulls across the links of one room: an id one link asks for isn't asked for on another while
// that pull runs, a link that drops leaves its ids to the others, and state pulls run on several
// links at once, each naming what the others pull as held so their walks don't overlap.

const ids = (n: number, seed: number) =>
  Array.from({ length: n }, (_, i) => {
    const b = new Uint8Array(32)
    b[0] = seed
    b[1] = i >> 8
    b[2] = i & 255
    return b64u(b)
  })

const session = (ik: string) => {
  const handlers = new Map<string, (m: Message) => void>()
  const sent: Message[] = []
  const struck: string[] = []
  const s = {
    remote: { ik },
    state: 'ready',
    queued: 0,
    onClose: () => {},
    on: (t: string, fn: (m: Message) => void) => void handlers.set(t, fn),
    send: async (m: Message) => void sent.push(m),
    strike: (why: string) => void struck.push(why),
    useful: () => {},
  } as unknown as Session
  return { s, handlers, sent }
}

const stores: string[] = []
afterEach(async () => {
  for (const name of stores.splice(0)) await removeP2pDb(name)
})

const world = async (state: boolean, limits: SyncDeps['limits'] = {}) => {
  const name = `sync-pulls-${Math.random()}`
  stores.push(name)
  const store = await P2pStore.create(name)
  await store.db.put('rooms', { id: 'r', kind: 'server', heads: [], missing: [] } as never)
  const clock = new ManualClock()
  const deps: Partial<SyncDeps> = {
    store,
    clock,
    me: () => 'me',
    devices: () => null,
    contact: () => undefined,
    allowed: () => true,
    strict: false,
    prefix: 's',
    onStored: () => {},
    onDelivered: () => {},
    onTyping: () => {},
    dag: () => LOCAL.dag as never,
    check: async () => ({ ok: false, later: true, id: null }),
    limits,
  }
  if (state) deps.stateHeads = async () => []
  const sync = new Sync(deps as SyncDeps)
  const peers = ['p1', 'p2', 'p3'].map(session)
  for (const p of peers) {
    sync.attach(p.s)
    sync.link(p.s, 'r')
  }
  const settle = async () => {
    for (let i = 0; i < 30; i++) await flush()
  }
  return { sync, peers, settle, store }
}

const wants = (sent: Message[], state?: boolean) =>
  sent.filter(m => m.t === 'swant' && (state === undefined || (m.state === true) === state))

describe('pulls across links', () => {
  test('a failed local heads read releases the request and lets another link pull', async () => {
    const { sync, peers, settle, store } = await world(false, { requests: 1 })
    await settle()
    const room = store.room.bind(store)
    let reads = 0
    store.room = async id => {
      if (++reads === 2) throw new Error('could not read held heads')
      return room(id)
    }
    const frame = { t: 'sheads', room: 'r', heads: ids(1, 5) }
    peers[0].handlers.get('sheads')!(frame)
    await settle()
    expect(reads).toBe(2)
    expect(wants(peers[0].sent)).toHaveLength(0)
    expect(sync.pulling('r')).toBe(false)
    peers[1].handlers.get('sheads')!(frame)
    await settle()
    expect(wants(peers[1].sent)[0]?.from).toEqual(frame.heads)
    expect(sync.pulling('r')).toBe(true)
  })

  test('three links announcing the same missing ids: each asked for once', async () => {
    const { peers, settle } = await world(false)
    const heads = ids(50, 1)
    for (const p of peers) p.handlers.get('sheads')!({ t: 'sheads', room: 'r', heads })
    await settle()
    const asked = peers.flatMap(p => wants(p.sent).flatMap(m => m.from as string[]))
    expect(asked.length).toBe(50)
    expect(new Set(asked).size).toBe(50)
  })

  test('a link that drops leaves what it pulled to another', async () => {
    const { sync, peers, settle } = await world(false)
    const heads = ids(30, 2)
    for (const p of peers) p.handlers.get('sheads')!({ t: 'sheads', room: 'r', heads })
    await settle()
    const first = wants(peers[0].sent)[0].from as string[]
    sync.unlink(peers[0].s, 'r')
    // The second link's pull ends with nothing; it asks again, now for the first link's ids.
    const w2 = wants(peers[1].sent)[0]
    peers[1].handlers.get('sevents')!({
      t: 'sevents',
      rid: w2.rid,
      room: 'r',
      evs: [],
      more: false,
    })
    await settle()
    const again = [...wants(peers[1].sent), ...wants(peers[2].sent)].flatMap(
      m => m.from as string[]
    )
    for (const id of first) expect(again).toContain(id)
  })

  test('a state pull runs on three links at once, each walk stopping at the others', async () => {
    const { peers, settle } = await world(true)
    const state = ids(50, 3)
    for (const p of peers) p.handlers.get('sheads')!({ t: 'sheads', room: 'r', heads: [], state })
    await settle()
    const ws = peers.map(p => wants(p.sent, true))
    expect(ws.map(w => w.length)).toEqual([1, 1, 1])
    const from = ws.map(w => w[0].from as string[])
    expect(new Set(from.flat()).size).toBe(50)
    // The later ones name the earlier ones' ids as held.
    for (const id of from[0].slice(0, 10)) expect(ws[1][0].have as string[]).toContain(id)
  })

  test('with one pull link, a state pull runs on one link', async () => {
    const { peers, settle } = await world(true, { pullLinks: 1 })
    const state = ids(50, 4)
    for (const p of peers) p.handlers.get('sheads')!({ t: 'sheads', room: 'r', heads: [], state })
    await settle()
    expect(peers.map(p => wants(p.sent, true).length).sort()).toEqual([0, 0, 1])
  })
})
