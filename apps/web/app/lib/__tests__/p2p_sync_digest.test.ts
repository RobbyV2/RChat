import { describe, expect, test } from 'bun:test'
import type { Message } from '../p2p/frames'
import type { Session } from '../p2p/session'
import { headsDigest, type Link, type Sync } from '../p2p/sync'
import {
  bodies,
  general,
  Hub,
  joinWithCode,
  makeMember,
  ManualClock,
  pump,
  type Member,
} from './p2p_server_net'

// Heads frames carry a digest of the lists, and between peers that both take it, only what
// changed since the last frame on the link; a peer that doesn't know the digest gets and sends the
// full lists, with no strike either way.

const syncOf = (m: Member) => (m.servers as unknown as { sync: Sync }).sync

// The heads frames `m` sends on its links of `room` from now on.
const watchHeads = (m: Member, room: string) => {
  const sent: Message[] = []
  for (const link of syncOf(m).linksOf(room)) {
    const s = link.session as unknown as { send: (x: Message) => Promise<void> }
    const send = s.send.bind(s)
    s.send = (x: Message) => {
      if (x.t === 'sheads') sent.push(x)
      return send(x)
    }
  }
  return sent
}

// `m` as a version without the digest: its frames lose the fields, and it reads none of them.
const older = (m: Member) => {
  const sy = syncOf(m) as unknown as {
    sendHeads: (l: Link, ask?: boolean, whole?: boolean) => Promise<void>
    onHeads: (x: Message, s: Session) => void
    send: (l: Link, x: Message) => void
  }
  const send = sy.sendHeads.bind(sy)
  sy.sendHeads = (l, ask) => send(l, ask, true)
  const on = sy.onHeads.bind(sy)
  sy.onHeads = (x, s) => {
    const { caps: _c, hd: _h, ...rest } = x
    on(rest as Message, s)
  }
  const out = sy.send.bind(sy)
  sy.send = (l, x) => {
    if (x.t !== 'sheads') return out(l, x)
    const { caps: _c, hd: _h, ...rest } = x
    return out(l, rest as Message)
  }
}

const strikes = (m: Member, room: string) =>
  syncOf(m)
    .linksOf(room)
    .reduce((n, l) => n + ((l.session as unknown as { strikes?: number }).strikes ?? 0), 0)

const setup = async (old = false) => {
  const clock = new ManualClock()
  const hub = new Hub()
  const a = await makeMember(hub, 'Alice', clock)
  const b = await makeMember(hub, 'Bob', clock)
  if (old) older(b)
  const room = await a.servers.create('Digest')
  await joinWithCode(clock, a, room, b)
  return { clock, a, b, room, ch: general(a, room) }
}

const exchange = async (clock: ManualClock, a: Member, b: Member, room: string, ch: string) => {
  for (const [who, other, body] of [
    [a, b, 'one'],
    [b, a, 'two'],
    [a, b, 'three'],
  ] as const) {
    await who.servers.send(room, { ch, body })
    await pump(clock, async () => (await bodies(other, room, ch)).includes(body), body, 300)
  }
}

describe('heads digest', () => {
  test('two new peers converge, and after the first exchange their heads frames carry changes', async () => {
    const { clock, a, b, room, ch } = await setup()
    const fromA = watchHeads(a, room)
    const fromB = watchHeads(b, room)
    await exchange(clock, a, b, room, ch)
    expect(await bodies(a, room, ch)).toEqual(await bodies(b, room, ch))
    // The smaller of the changes and the full lists: changes once the lists outgrow them.
    for (const frames of [fromA, fromB]) {
      expect(frames.length).toBeGreaterThan(0)
      for (const f of frames) {
        expect(f.caps).toEqual(['hd', 'rs'])
        expect(typeof f.hd).toBe('string')
        expect(JSON.stringify(f).length).toBeLessThanOrEqual(512)
      }
    }
    expect([...fromA, ...fromB].some(f => f.heads === undefined && Array.isArray(f.ha))).toBe(true)
    // What each side holds of the other's heads matches the other's digest.
    for (const [m, other] of [
      [a, b],
      [b, a],
    ] as const) {
      const link = syncOf(m).linksOf(room)[0]
      const last = (m === a ? fromB : fromA).at(-1)!
      expect(headsDigest(link.peerHeads, link.peerState)).toBe(last.hd as string)
      expect(link.peerHd).toBe(true)
      void other
    }
    expect(strikes(a, room) + strikes(b, room)).toBe(0)
  }, 90_000)

  test('a new peer and an old peer converge, with no strike on either side', async () => {
    const { clock, a, b, room, ch } = await setup(true)
    const fromA = watchHeads(a, room)
    await exchange(clock, a, b, room, ch)
    expect(await bodies(a, room, ch)).toEqual(['one', 'two', 'three'])
    expect(await bodies(b, room, ch)).toEqual(['one', 'two', 'three'])
    // Alice never takes Bob for a peer that reads changes: full lists only.
    expect(fromA.length).toBeGreaterThan(0)
    for (const f of fromA) expect(Array.isArray(f.heads)).toBe(true)
    expect(strikes(a, room) + strikes(b, room)).toBe(0)
  }, 90_000)

  test('a digest of the wrong size is a strike; unknown caps and a stale base are not', async () => {
    const { clock, a, b, room } = await setup()
    const link = syncOf(b).linksOf(room)[0]
    const toB = syncOf(a).linksOf(room)[0].session
    const before = strikes(b, room)
    await toB.send({
      t: 'sheads',
      room,
      heads: [],
      caps: ['hd', 'zz', 'future'],
      hd: link.peerHd ? headsDigest([], []) : headsDigest([], []),
    })
    await pump(clock, () => true, 'sent', 100)
    expect(strikes(b, room)).toBe(before)
    // Changes against a base Bob doesn't hold: he asks for the full lists, no strike.
    await toB.send({ t: 'sheads', room, hd: headsDigest(['x'.repeat(43)], []), ha: [] })
    await pump(clock, () => true, 'sent', 100)
    expect(strikes(b, room)).toBe(before)
    await toB.send({ t: 'sheads', room, heads: [], hd: 'short' })
    await pump(clock, () => strikes(b, room) === before + 1, 'struck', 100)
  }, 90_000)
})
