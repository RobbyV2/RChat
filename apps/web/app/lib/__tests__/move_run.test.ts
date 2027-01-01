import { beforeAll, describe, expect, test } from 'bun:test'
import { ApiError } from '../api'
import type { Book } from '../client/book'
import { ManualTime } from '../clock'
import { ready } from '../crypto/load'
import type { InstanceConnection } from '../instances'
import { everything, type Held } from '../move/manifest'
import { parseQr } from '../move/protocol'
import { MoveRun, type RunDeps } from '../move/run'
import { savedRole } from '../move/saved'
import type { RelaySocket } from '../move/transport'
import type { StorageLike } from '../settings'
import { cryptoWasm } from './helpers/crypto'

const ORIGIN = 'https://a.example'
const SLOT = 'Q2hhdFNsb3RGb3JUZXN0cw'

// The site's move endpoints and relay in memory: one slot, two seats.
class FakeSite {
  seats: (Seat | null)[] = [null, null]
  off = false
  claimed = false

  conn(): InstanceConnection {
    return {
      origin: ORIGIN,
      api: {
        moveSlot: async () => {
          if (this.off)
            throw new ApiError('Not found', 404, {
              error: 'Not found',
              reason: { kind: 'off_site', control: 'device_move' },
            })
          return { slot: SLOT, code: 'K7QM2XRD', seat: 'new-seat', expires_at: 2_000_000 }
        },
        moveClaim: async (by: { code: string } | { slot: string }) => {
          const good = 'code' in by ? by.code === 'K7QM2XRD' : by.slot === SLOT
          if (!good || this.claimed) throw new ApiError('Not found', 404, { error: 'Not found' })
          this.claimed = true
          return { slot: SLOT, seat: 'old-seat', expires_at: 2_000_000, limit_bytes: 1024 }
        },
      },
      moveRelay: (_slot: string, seat: string) => this.open(seat === 'new-seat' ? 0 : 1),
    } as unknown as InstanceConnection
  }

  open(at: 0 | 1): RelaySocket {
    const seat = new Seat(this, at)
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
    private site: FakeSite,
    private at: 0 | 1
  ) {}
  send(data: Uint8Array) {
    this.site.pass(this.at, data)
  }
  close() {
    this.readyState = 3
  }
}

const book: Book = {
  v: 1,
  instances: [
    {
      origin: ORIGIN,
      id: 'a',
      name: 'A',
      guest: false,
      accounts: [
        { username: 'ana', display: null, avatar: null, connect: true, added: 1, identities: [] },
      ],
    },
  ],
}

const memory = (): StorageLike => {
  const map = new Map<string, string>()
  return {
    getItem: k => map.get(k) ?? null,
    setItem: (k, v) => void map.set(k, v),
    removeItem: k => void map.delete(k),
  }
}

const emptyHeld: Held = {
  allows: () => true,
  signedIn: () => false,
  admission: () => null,
  identities: () => [],
}

const deps = (site: FakeSite, time: ManualTime, calls: string[]): RunDeps => ({
  time,
  store: memory(),
  site: () => site.conn(),
  held: emptyHeld,
  book: () => book,
  allowed: () => true,
  sender: () => ({
    binding: () => ({ key: 'k', pairing: 'p' }),
    grant: async (origin, username) => {
      calls.push(`grant ${username}`)
      return { id: 'g1', grant: 'secret' }
    },
    revoke: async () => {},
    config: async () => 'rc1.settings',
    dump: async () => ({ dump: new Uint8Array(), files: null }),
    approve: async () => 'skipped',
  }),
  receiver: () => ({
    signIn: async (_origin, username, id) => {
      calls.push(`signIn ${username} ${id}`)
      return { state: 'done' }
    },
    applyConfig: async (_origin, _username, text) => {
      calls.push(`config ${text}`)
      return { state: 'done' }
    },
    applyDump: async () => ({ state: 'done' }),
    approval: async () => null,
    applyFiles: async () => ({ state: 'done' }),
  }),
})

const settle = async (time: ManualTime) => {
  for (let i = 0; i < 30; i += 1) await time.pass(10)
}

beforeAll(() => ready(cryptoWasm))

describe('a move as the dialog drives it', () => {
  test('goes from the code to done on both devices, by scan or by typed code', async () => {
    for (const typed of [false, true]) {
      const site = new FakeSite()
      const time = new ManualTime()
      const calls: string[] = []
      const n = new MoveRun('new', ORIGIN, deps(site, time, calls))
      const o = new MoveRun('old', ORIGIN, deps(site, time, calls))
      await n.showCode()
      expect(n.view().code).toBe('K7QM-2XRD')
      const scanned = parseQr(n.view().qr as string)
      expect(scanned?.origin).toBe(ORIGIN)
      await o.join(typed ? { code: 'k7qm 2xrd', origin: ORIGIN } : { scanned: scanned! })
      await settle(time)
      expect([n.view().step, o.view().step]).toEqual(['digits', 'digits'])
      expect(n.view().digits).toBe(o.view().digits as string)
      expect(n.view().digits?.length).toBe(typed ? 8 : 6)
      n.matches()
      o.matches()
      await settle(time)
      expect([n.view().step, o.view().step]).toEqual(['choose', 'choose'])
      expect(o.view().limit).toBe(1024)
      o.move(everything(book, () => true))
      await settle(time)
      expect(n.view().step).toBe('plan')
      expect(n.view().plan?.[0].signIn).toBe(true)
      n.accept()
      await settle(time)
      expect([n.view().step, o.view().step]).toEqual(['done', 'done'])
      expect(calls).toEqual(['grant ana', 'signIn ana g1', 'config rc1.settings'])
      expect(o.view().items.map(i => i.state)).toEqual(['done', 'done'])
      expect(o.view().path).toBe('site')
    }
  })

  test('an offer leaves out hidden guest sites and consent rechecks site policy', async () => {
    const time = new ManualTime()
    const site = new FakeSite()
    const calls: string[] = []
    let allowed = true
    const n = new MoveRun('new', ORIGIN, { ...deps(site, time, calls), allowed: () => allowed })
    const o = new MoveRun('old', ORIGIN, {
      ...deps(site, time, calls),
      allowed: origin => origin === ORIGIN,
      book: () => ({
        ...book,
        instances: [
          ...book.instances,
          { origin: 'https://other.example', id: 'b', name: 'Private', guest: true, accounts: [] },
        ],
      }),
    })
    await n.showCode()
    await o.join({ code: 'k7qm 2xrd', origin: ORIGIN })
    await settle(time)
    n.matches()
    o.matches()
    await settle(time)
    o.move(everything(book, () => true))
    await settle(time)
    expect(n.view().manifest?.instances.map(i => i.origin)).toEqual([ORIGIN])
    allowed = false
    n.accept()
    await settle(time)
    expect(calls).toEqual([])
    expect(n.view().items[0].state).toBe('refused')
  })

  test('a site with moves off, a wrong code and differing numbers each say what happened', async () => {
    const time = new ManualTime()
    const off = new FakeSite()
    off.off = true
    const n = new MoveRun('new', ORIGIN, deps(off, time, []))
    await n.showCode()
    expect([n.view().step, n.view().failure]).toEqual(['failed', 'unavailable'])

    const site = new FakeSite()
    const o = new MoveRun('old', ORIGIN, deps(site, time, []))
    await o.join({ code: 'not a code', origin: ORIGIN })
    expect(o.view().failure).toBe('no-code')
    const wrong = new MoveRun('old', ORIGIN, deps(site, time, []))
    await wrong.join({ code: 'AAAA-AAAA', origin: ORIGIN })
    expect(wrong.view().failure).toBe('no-code')

    const n2 = new MoveRun('new', ORIGIN, deps(site, time, []))
    const o2 = new MoveRun('old', ORIGIN, deps(site, time, []))
    await n2.showCode()
    await o2.join({ code: 'K7QM-2XRD', origin: ORIGIN })
    await settle(time)
    n2.differs()
    await settle(time)
    expect([n2.view().failure, o2.view().failure]).toEqual(['mismatch', 'mismatch'])
  })

  test('declining the plan cancels the move on both devices', async () => {
    const site = new FakeSite()
    const time = new ManualTime()
    const calls: string[] = []
    const n = new MoveRun('new', ORIGIN, deps(site, time, calls))
    const o = new MoveRun('old', ORIGIN, deps(site, time, calls))
    await n.showCode()
    await o.join({ code: 'K7QM2XRD', origin: ORIGIN })
    await settle(time)
    n.matches()
    o.matches()
    await settle(time)
    o.move(everything(book, () => true))
    await settle(time)
    await n.cancel()
    await settle(time)
    expect([n.view().failure, o.view().failure]).toEqual(['cancelled', 'cancelled'])
    expect(calls).toEqual([])
  })

  test('cancelling a blocked offer releases the connection and clears the saved move', async () => {
    const site = new FakeSite()
    const time = new ManualTime(0)
    const calls: string[] = []
    const old = deps(site, time, calls)
    const n = new MoveRun('new', ORIGIN, deps(site, time, calls))
    const o = new MoveRun('old', ORIGIN, old)
    await n.showCode()
    await o.join({ code: 'K7QM2XRD', origin: ORIGIN })
    await settle(time)
    n.matches()
    o.matches()
    await settle(time)
    const seat = site.seats[1]!
    seat.bufferedAmount = 2 * 1024 * 1024
    o.move(everything(book, () => true))
    await time.flush()
    expect(savedRole(old.store, time.now())).toBe('old')
    expect(time.pending).toBeGreaterThan(0)
    const cancelling = o.cancel()
    await time.flush()
    expect(o.view().failure).toBe('cancelled')
    expect(o.busy).toBe(false)
    expect(seat.readyState).toBe(3)
    expect(time.pending).toBe(0)
    expect(savedRole(old.store, time.now())).toBeNull()
    await cancelling
    seat.bufferedAmount = 0
    o.wake()
    await settle(time)
    expect(n.view().step).toBe('choose')
    expect(calls).toEqual([])
    await n.cancel()
  })
})
