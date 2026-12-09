import { beforeAll, describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { ready } from '../crypto/load'
import { MoveLink, type LinkEvents } from '../move/link'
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
        for (const s of [a, b]) s.onmessage?.({ data: JSON.stringify({ type: 'joined', slot: SLOT }) })
    })
    return seat
  }

  pass(from: 0 | 1, data: Uint8Array) {
    const to = this.seats[from === 0 ? 1 : 0]
    if (to?.readyState === 1) queueMicrotask(() => to.onmessage?.({ data: data.slice().buffer }))
  }

  left(at: 0 | 1) {
    const other = this.seats[at === 0 ? 1 : 0]
    if (other?.readyState === 1) other.onmessage?.({ data: '{"type":"left"}' })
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

const side = (relay: FakeRelay, time: ManualTime, role: 'new' | 'old', scanned?: Uint8Array | null, offer?: Offer): Side => {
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
    offer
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
