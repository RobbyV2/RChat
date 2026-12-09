import { describe, expect, test } from 'bun:test'
import {
  HOPS_MAX,
  Presence,
  PRESENCE_MAX,
  PRESENCE_TAG,
  presenceBody,
  type Entry,
  type Signed,
} from '../p2p/presence'
import { verifyTagged } from '../p2p/keys'
import type { Message } from '../p2p/frames'
import { LOCAL } from '../p2p/limits'
import type { Session } from '../p2p/session'
import type { Sync } from '../p2p/sync'
import { prng } from './p2p_net'
import { Hub, joinWithCode, makeMember, ManualClock, pump, type Member } from './p2p_server_net'

// Presence by gossip in a simulated server of 1,000 members, all online, linked as the overlay
// links them (each dials outTarget others, at most perRoom links): every member's frame every
// presenceMs, newcomers relayed within a second. Within the ttl each member sees at least 95% of
// the others online, and stays so; no link carries more than a fixed bound.

const simulate = (M: number, seconds: number, seed = 1) => {
  const rand = prng(seed)
  const { perRoom, outTarget, presenceMs, presenceTtl } = LOCAL.gossip
  const adj: number[][] = Array.from({ length: M }, () => [])
  for (let round = 0; round < 3; round++)
    for (let x = 0; x < M; x++) {
      let tries = 0
      let out = adj[x].length
      while (out < outTarget && adj[x].length < perRoom && tries++ < 50) {
        const y = Math.floor(rand() * M)
        if (y === x || adj[x].includes(y) || adj[y].length >= perRoom) continue
        adj[x].push(y)
        adj[y].push(x)
        out++
      }
    }
  const ids = Array.from({ length: M }, (_, i) => `m${i}`)
  const p = ids.map(ik => new Presence(ik, presenceTtl, PRESENCE_MAX, presenceMs))
  const linkKey = adj.map(l => l.map(() => ({})))
  const phase = ids.map(() => Math.floor(rand() * (presenceMs / 1000)))
  const relayAt = new Int32Array(M).fill(-1)
  // Entries each link carried per presence period, most of any link.
  let busiest = 0
  const carried = new Map<object, number>()
  const send = (x: number, now: number) => {
    adj[x].forEach((y, k) => {
      const f: Entry[] = p[x].frame(linkKey[x][k], now)
      carried.set(linkKey[x][k], (carried.get(linkKey[x][k]) ?? 0) + f.length)
      if (p[y].take(f, now)) relayAt[y] = relayAt[y] < 0 ? now / 1000 + 1 : relayAt[y]
    })
  }
  // Per 10 s: the share the 5th percentile member sees online, the mean, the least.
  const cover: number[] = []
  const mean: number[] = []
  const least: number[] = []
  for (let t = 0; t <= seconds; t++) {
    const now = t * 1000
    for (let x = 0; x < M; x++) {
      if ((t - phase[x]) % (presenceMs / 1000) === 0 && t >= phase[x]) send(x, now)
      else if (relayAt[x] === t) send(x, now)
      if (relayAt[x] === t) relayAt[x] = -1
    }
    if (t % (presenceMs / 1000) === 0) {
      for (const n of carried.values()) busiest = Math.max(busiest, n)
      carried.clear()
      for (const q of p) q.prune(now)
    }
    if (t % 10 === 0) {
      const sizes = p.map(q => (q.online(now).size + 1) / M).sort((a, b) => a - b)
      cover.push(sizes[Math.floor(M * 0.05)])
      mean.push(sizes.reduce((a, b) => a + b, 0) / M)
      least.push(sizes[0])
    }
  }
  return { cover, mean, least, busiest }
}

describe('presence digest gossip', () => {
  test('1,000 members: 95% seen within the ttl, and kept, at a bounded cost per link', () => {
    const { cover, busiest } = simulate(1000, 180)
    const ttlAt = LOCAL.gossip.presenceTtl / 10_000
    expect(cover[ttlAt]).toBeGreaterThanOrEqual(0.95)
    for (const c of cover.slice(ttlAt)) expect(c).toBeGreaterThanOrEqual(0.95)
    // Entries a link carries in one presence period: a frame a period, and relays.
    expect(busiest).toBeLessThanOrEqual(PRESENCE_MAX * 21)
  }, 300_000)

  test('claims stop after HOPS_MAX hops, and stale ones are dropped', () => {
    const a = new Presence('a', 60_000, 64)
    expect(a.take([['far', 0, HOPS_MAX + 1]], 0)).toBe(false)
    expect(a.take([['old', 61_000, 1]], 0)).toBe(false)
    expect(a.take([['near', 1000, 2]], 5000)).toBe(true)
    expect([...a.online(5000)]).toEqual(['near'])
    expect([...a.online(64_001)]).toEqual([])
  })
})

// Two real members: each takes the other's presence by gossip; a member of an older version, which
// never says it does, gets the one-hop report; a malformed entry is a strike, an unknown field not.
type Gossiped = { sendPresence: () => void }
const gossipOf = (m: Member) => (m.servers as unknown as { gossip: Gossiped }).gossip
const syncOf = (m: Member) => (m.servers as unknown as { sync: Sync }).sync

const pair = async (older: boolean) => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  if (older) {
    // Bob's link frames lose their caps, and he never hears a gossip frame.
    const send = (s: Session) => {
      const out = s.send.bind(s)
      s.send = (x: Message) => {
        if (x.t === 'gps' || x.t === 'gpd') return Promise.resolve()
        if (x.t === 'grlink' || x.t === 'grlink_ok') {
          const { caps: _c, ...rest } = x
          return out(rest as Message)
        }
        return out(x)
      }
    }
    const node = b.node as unknown as { exts: unknown[] }
    node.exts.unshift({ attach: send, ready: () => {} } as never)
  }
  const room = await a.servers.create('Here')
  await joinWithCode(clock, a, room, b)
  return { clock, a, b, room }
}

const framesTo = (m: Member, room: string) => {
  const got: Message[] = []
  for (const link of syncOf(m).linksOf(room)) {
    const s = link.session as unknown as { send: (x: Message) => Promise<void> }
    const send = s.send.bind(s)
    s.send = (x: Message) => {
      if (x.t === 'gps' || x.t === 'gpd' || x.t === 'gpresence') got.push(x)
      return send(x)
    }
  }
  return got
}

describe('presence frames between members', () => {
  test('new members send each other gossip frames, and see each other online', async () => {
    const { a, b, room } = await pair(false)
    const fromA = framesTo(a, room)
    gossipOf(a).sendPresence()
    expect(fromA.map(f => f.t)).toEqual(['gps'])
    const [ik, age, hops, n, dk, sig] = (fromA[0].on as Signed[])[0]
    expect([ik, age, hops]).toEqual([a.node.ik, 0, 0])
    expect(verifyTagged(dk, PRESENCE_TAG, presenceBody(room, ik, n), sig)).toBe(true)
    expect(b.servers.views.view(room)?.members.every(m => m.online)).toBe(true)
  }, 60_000)

  test('an older member gets the one-hop report, with no strike', async () => {
    const { a, room } = await pair(true)
    const fromA = framesTo(a, room)
    gossipOf(a).sendPresence()
    expect(fromA.map(f => f.t)).toEqual(['gpresence'])
  }, 60_000)

  test('a malformed entry is a strike, an unknown field is not', async () => {
    const { clock, a, b, room } = await pair(false)
    const s = syncOf(a).linksOf(room)[0].session
    const strikes = () =>
      syncOf(b)
        .linksOf(room)
        .reduce((n, l) => n + ((l.session as unknown as { strikes?: number }).strikes ?? 0), 0)
    const before = strikes()
    await s.send({ t: 'gpd', room, on: [[a.node.ik, 0, 0]], more: 1 })
    await pump(clock, () => true, 'sent', 100)
    expect(strikes()).toBe(before)
    await s.send({ t: 'gpd', room, on: [[a.node.ik, -5, 0]] })
    await pump(clock, () => strikes() === before + 1, 'struck', 100)
  }, 60_000)
})

describe('signed presence claims', () => {
  const proof = (n: number) => ({ n, dk: 'device', sig: `sig${n}` })

  test('a claim is heard once per number, so passing it on again keeps nobody online', () => {
    const p = new Presence('me', 1000, PRESENCE_MAX)
    expect(p.takeSigned([['a', 0, 1, 5, 'device', 'sig5']], 100, () => true)).toBe(true)
    expect(p.online(900).has('a')).toBe(true)
    expect(p.newer('a', 5)).toBe(false)
    expect(p.newer('a', 6)).toBe(true)
    expect(p.takeSigned([['a', 0, 1, 5, 'device', 'sig5']], 900, () => true)).toBe(false)
    expect(p.online(1200).has('a')).toBe(false)
    expect(p.proven('a', 1200, 1, proof(6))).toBe(true)
    expect(p.online(2100).has('a')).toBe(true)
  })

  test('a relay cannot revive a pruned proof or pin a distant future clock', () => {
    const p = new Presence('me', 1000, PRESENCE_MAX)
    const entry: Signed = ['a', 0, 1, 100, 'device', 'sig']
    expect(p.takeSigned([entry], 100, () => true)).toBe(true)
    expect(p.prune(1101)).toBe(true)
    expect(p.takeSigned([entry], 1102, () => true)).toBe(false)
    expect(p.takeSigned([['a', 0, 1, 3000, 'device', 'future']], 1102, () => true)).toBe(false)
    expect(p.takeSigned([['a', 0, 1, 1102, 'device', 'new']], 1102, () => true)).toBe(true)
  })

  test('a claim whose proof does not hold is not heard', () => {
    const p = new Presence('me', 1000, PRESENCE_MAX)
    expect(p.takeSigned([['a', 0, 1, 5, 'device', 'bad']], 100, () => false)).toBe(false)
    expect(p.online(100).size).toBe(0)
    expect(p.newer('me', 1)).toBe(false)
  })

  test('a signed frame carries our claim and only what we hold a proof of', () => {
    const p = new Presence('me', 1000, PRESENCE_MAX)
    p.seen('plain', 100, 0)
    p.proven('a', 100, 1, proof(7))
    const link = {}
    expect(p.signedFrame(link, 150, proof(150))).toEqual([
      ['me', 0, 0, 150, 'device', 'sig150'],
      ['a', 50, 2, 7, 'device', 'sig7'],
    ])
    expect(p.signedFrame({}, 150, null)).toEqual([['a', 50, 2, 7, 'device', 'sig7']])
    const names = (frame: Entry[]) => frame.map(e => e[0]).sort()
    expect(names(p.frame({}, 150))).toEqual(['a', 'me', 'plain'])
  })

  test('seeing a member directly keeps the proof held for it', () => {
    const p = new Presence('me', 1000, PRESENCE_MAX)
    p.proven('a', 100, 2, proof(7))
    p.seen('a', 200, 0)
    expect(p.newer('a', 7)).toBe(false)
    expect(p.signedFrame({}, 250, null)).toEqual([['a', 50, 1, 7, 'device', 'sig7']])
  })
})
