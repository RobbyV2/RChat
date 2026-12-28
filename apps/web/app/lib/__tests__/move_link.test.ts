import { beforeAll, describe, expect, test } from 'bun:test'
import { encode } from '../api/protobuf'
import { ManualTime } from '../clock'
import { ready } from '../crypto/load'
import {
  DIRECT_MS,
  MoveLink,
  type DirectPipe,
  type DirectTransport,
  type LinkEvents,
} from '../move/link'
import { Offer, isRefused } from '../move/protocol'
import type { RelaySocket } from '../move/transport'
import { cryptoWasm } from './helpers/crypto'

const ORIGIN = 'https://a.example'
const SLOT = 'Q2hhdFNsb3RGb3JUZXN0cw'

// A relay in memory: two seats, frames pass once both are open, as the site's relay does.
class FakeRelay {
  seats: (Seat | null)[] = [null, null]

  open(at: 0 | 1): RelaySocket {
    const seat = new Seat(this, at)
    this.seats[at]?.drop()
    this.seats[at] = seat
    queueMicrotask(() => {
      seat.readyState = 1
      seat.onopen?.({})
      const [a, b] = this.seats
      if (a?.readyState === 1 && b?.readyState === 1)
        for (const s of [a, b])
          s.onmessage?.({ data: JSON.stringify({ type: 'joined', slot: SLOT }) })
    })
    return seat
  }

  pass(from: 0 | 1, data: Uint8Array) {
    const to = this.seats[from === 0 ? 1 : 0]
    if (to?.readyState === 1) queueMicrotask(() => to.onmessage?.({ data: data.slice().buffer }))
  }

  left(at: 0 | 1) {
    const other = this.seats[at === 0 ? 1 : 0]
    if (other?.readyState === 1)
      queueMicrotask(() => other.onmessage?.({ data: '{"type":"left"}' }))
  }
}

class Seat implements RelaySocket {
  binaryType = 'blob'
  readyState = 0
  bufferedAmount = 0
  onopen: ((ev: unknown) => void) | null = null
  onmessage: ((ev: { data: unknown }) => void) | null = null
  onclose: ((ev: { code?: number; reason?: string }) => void) | null = null
  onerror: ((ev: unknown) => void) | null = null

  constructor(
    private relay: FakeRelay,
    private at: 0 | 1
  ) {}

  send(data: Uint8Array) {
    this.relay.pass(this.at, data)
  }

  close() {
    this.drop()
  }

  drop(code = 1006) {
    if (this.readyState === 3) return
    this.readyState = 3
    if (this.relay.seats[this.at] === this) {
      this.relay.seats[this.at] = null
      this.relay.left(this.at)
    }
    this.onclose?.({ code })
  }
}

interface Side {
  link: MoveLink
  messages: Uint8Array[]
  restarted: number
}

// A signaling stand-in: one id listens, another dials it, and the two ends are joined.
class FakeDirect {
  listeners = new Map<string, (pipe: DirectPipe) => void>()
  pipes: [End, End][] = []
  dials = 0
  refuse = false

  transport(): DirectTransport {
    return {
      listen: async (id, onPipe) => {
        this.listeners.set(id, onPipe)
        return { close: () => void this.listeners.delete(id) }
      },
      dial: async (from, to) => {
        if (!this.listeners.has(from)) throw new Error('not registered')
        this.dials += 1
        const answer = this.listeners.get(to)
        if (!answer || this.refuse) throw new Error('unreachable')
        const a = new End()
        const b = new End()
        a.other = b
        b.other = a
        this.pipes.push([a, b])
        answer(b)
        return a
      },
    }
  }
}

class End implements DirectPipe {
  other: End | null = null
  sent = 0
  private data: ((d: Uint8Array) => void)[] = []
  private closed: (() => void)[] = []
  private shut = false
  send(d: Uint8Array) {
    if (this.shut) throw new Error('closed')
    this.sent += d.length
    const to = this.other
    queueMicrotask(() => to?.data.forEach(fn => fn(d.slice())))
  }
  onData(fn: (d: Uint8Array) => void) {
    this.data.push(fn)
  }
  onClose(fn: () => void) {
    this.closed.push(fn)
  }
  close() {
    if (this.shut) return
    this.shut = true
    this.closed.forEach(fn => fn())
    this.other?.close()
  }
}

const side = (
  relay: FakeRelay,
  time: ManualTime,
  role: 'new' | 'old',
  scanned?: Uint8Array | null,
  offer?: Offer,
  direct: DirectTransport | null = null
): Side => {
  const out: Side = { link: null as unknown as MoveLink, messages: [], restarted: 0 }
  const on: LinkEvents = {
    changed: () => {},
    message: m => out.messages.push(m),
    restarted: () => (out.restarted += 1),
  }
  out.link = new MoveLink(
    { role, origin: ORIGIN, slot: SLOT, seat: role, scanned },
    () => relay.open(role === 'new' ? 0 : 1),
    time,
    on,
    offer,
    direct
  )
  return out
}

const made = () => {
  const offer = Offer.create()
  if (isRefused(offer)) throw new Error(offer.refused)
  return offer
}

const settle = async (time: ManualTime) => {
  for (let i = 0; i < 20; i += 1) await time.pass(10)
}

beforeAll(() => ready(cryptoWasm))

describe('pairing two devices over the relay', () => {
  test('a scanned code shows six digits, a typed one eight, and both confirm before anything is sent', async () => {
    for (const scanned of [true, false]) {
      const relay = new FakeRelay()
      const time = new ManualTime()
      const offer = made()
      const n = side(relay, time, 'new', null, offer)
      const o = side(relay, time, 'old', scanned ? offer.fingerprint() : null)
      await settle(time)
      expect([n.link.protobuf, o.link.protobuf]).toEqual([false, false])
      expect([n.link.phase, o.link.phase]).toEqual(['checking', 'checking'])
      expect(n.link.digits).toBe(o.link.digits as string)
      expect(n.link.digits?.length).toBe(scanned ? 6 : 8)
      void o.link.send(new Uint8Array([1, 2, 3]))
      n.link.matches()
      await settle(time)
      expect(n.link.phase).toBe('confirmed')
      expect(n.messages).toEqual([])
      o.link.matches()
      await settle(time)
      expect([n.link.phase, o.link.phase]).toEqual(['linked', 'linked'])
      expect([n.link.protobuf, o.link.protobuf]).toEqual([true, true])
      expect(n.messages).toEqual([new Uint8Array([1, 2, 3])])
    }
  })

  test('a code scanned from another device stops before any digits', async () => {
    const relay = new FakeRelay()
    const time = new ManualTime()
    const n = side(relay, time, 'new', null, made())
    const o = side(relay, time, 'old', made().fingerprint())
    await settle(time)
    expect([o.link.phase, o.link.end]).toEqual(['ended', 'wrong-device'])
    expect(n.link.digits).toBeNull()
  })

  test('digits that differ end the move on both devices', async () => {
    const relay = new FakeRelay()
    const time = new ManualTime()
    const n = side(relay, time, 'new', null, made())
    const o = side(relay, time, 'old', null)
    await settle(time)
    o.link.differs()
    await settle(time)
    expect([n.link.end, o.link.end]).toEqual(['mismatch', 'mismatch'])
  })

  test('a paired move carries on after the connection drops and comes back', async () => {
    const relay = new FakeRelay()
    const time = new ManualTime()
    const offer = made()
    const n = side(relay, time, 'new', null, offer)
    const o = side(relay, time, 'old', offer.fingerprint())
    await settle(time)
    n.link.matches()
    o.link.matches()
    await settle(time)
    relay.seats[1]?.drop()
    await time.flush()
    expect(n.link.phase).toBe('reconnecting')
    void o.link.send(new Uint8Array([7]))
    await time.pass(2000)
    await settle(time)
    expect([n.link.phase, o.link.phase]).toEqual(['linked', 'linked'])
    expect(n.messages).toEqual([new Uint8Array([7])])
    expect([n.restarted, o.restarted]).toEqual([0, 0])
  })
})

describe('the direct path', () => {
  const pairedOver = async (direct: FakeDirect, offerDirect = true) => {
    const relay = new FakeRelay()
    const time = new ManualTime()
    const offer = made()
    const n = side(relay, time, 'new', null, offer, offerDirect ? direct.transport() : null)
    const o = side(relay, time, 'old', offer.fingerprint(), undefined, direct.transport())
    await settle(time)
    n.link.matches()
    o.link.matches()
    await settle(time)
    return { relay, time, n, o }
  }

  test('the move goes straight between the devices once the connection is up', async () => {
    const direct = new FakeDirect()
    const { time, n, o } = await pairedOver(direct)
    expect([n.link.isDirect, o.link.isDirect]).toEqual([true, true])
    const id = [...direct.listeners.keys()][0]
    expect(n.link.sent).toBe(1 + encode({ direct: id }).length)
    expect([n.link.phase, o.link.phase]).toEqual(['linked', 'linked'])
    const before = direct.pipes[0][0].sent
    void o.link.send(new Uint8Array(100_000).fill(4))
    await settle(time)
    expect(n.messages.map(m => m.length)).toEqual([100_000])
    expect(direct.pipes[0][0].sent - before).toBeGreaterThan(100_000)
    expect([n.restarted, o.restarted]).toEqual([0, 0])
  })

  test('without a connection in time the move stays on the relay', async () => {
    const direct = new FakeDirect()
    direct.refuse = true
    const { time, n, o } = await pairedOver(direct)
    await time.pass(DIRECT_MS + 1000)
    expect([n.link.isDirect, o.link.isDirect]).toEqual([false, false])
    expect(direct.listeners.size).toBe(0)
    void o.link.send(new Uint8Array([9]))
    await settle(time)
    expect(n.messages).toEqual([new Uint8Array([9])])
  })

  test('a direct connection that drops falls back to the relay and nothing is lost', async () => {
    const direct = new FakeDirect()
    const { time, n, o } = await pairedOver(direct)
    void o.link.send(new Uint8Array([1]))
    await settle(time)
    direct.pipes[0][0].close()
    void o.link.send(new Uint8Array([1, 2]))
    await settle(time)
    expect([n.link.isDirect, o.link.isDirect]).toEqual([false, false])
    expect([n.link.phase, o.link.phase]).toEqual(['linked', 'linked'])
    expect(n.messages).toEqual([new Uint8Array([1]), new Uint8Array([1, 2])])
    expect(direct.listeners.size).toBe(0)
  })

  test('a device without signaling never offers or dials', async () => {
    const direct = new FakeDirect()
    const { o } = await pairedOver(direct, false)
    expect(direct.dials).toBe(0)
    expect(o.link.isDirect).toBe(false)
  })

  test('malformed binary notes are ignored and a legacy direct offer dials', async () => {
    const direct = new FakeDirect()
    const { n, o, time } = await pairedOver(direct, false)
    const note = { direct: 'rcm-' + 'a'.repeat(32) }
    await n.link.send(new Uint8Array([0x82, 0xff]))
    await n.link.send(new Uint8Array([0x82, ...encode({ direct: 'invalid' })]))
    await n.link.send(new Uint8Array([0x82, ...encode({ ...note, extra: 'x'.repeat(1024) })]))
    await settle(time)
    expect(direct.dials).toBe(0)
    await n.link.send(new Uint8Array([2, ...new TextEncoder().encode(JSON.stringify(note))]))
    await settle(time)
    expect(direct.dials).toBe(1)
    expect(o.messages).toEqual([])
  })
})
