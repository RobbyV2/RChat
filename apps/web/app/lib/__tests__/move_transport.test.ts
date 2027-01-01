import { beforeAll, describe, expect, test } from 'bun:test'
import { ManualTime } from '../clock'
import { ready } from '../crypto/load'
import { Joined, Offer, Paired, isRefused, type Refused } from '../move/protocol'
import {
  Channel,
  FRAME_MAX,
  MESSAGE_MAX,
  RelayConn,
  WINDOW,
  type ChannelEvents,
  type RelaySocket,
  type Wire,
} from '../move/transport'
import { cryptoWasm } from './helpers/crypto'

function ok<T>(x: T | Refused): T {
  if (isRefused(x)) throw new Error(x.refused)
  return x
}

const pair = (): [Paired, Paired] => {
  const offer = ok(Offer.create())
  const join = ok(Joined.start(offer.hello(), offer.fingerprint()))
  const n = ok(offer.answer('https://a.example', 'Q2hhdFNsb3RGb3JUZXN0cw', join.reply()))
  const o = ok(
    join.reveal('https://a.example', 'Q2hhdFNsb3RGb3JUZXN0cw', n.reveal() ?? new Uint8Array())
  )
  const cn = n.confirm()
  const co = o.confirm()
  return [ok(cn.paired(co.frame)), ok(co.paired(cn.frame))]
}

// Two wires joined in memory. Frames wait in a queue until `run` delivers them, and a cut wire
// drops what it is asked to send.
class Pipe {
  queue: [0 | 1, Uint8Array][] = []
  up = true
  sizes: number[] = []
  held = false
  ends: [Channel | null, Channel | null] = [null, null]

  wire(side: 0 | 1): Wire {
    return {
      send: bytes => {
        if (!this.up) return false
        this.sizes.push(bytes.length)
        this.queue.push([side, bytes])
        return true
      },
      buffered: 0,
    }
  }

  run() {
    while (this.queue.length > 0 && !this.held) {
      const [from, bytes] = this.queue.shift() as [0 | 1, Uint8Array]
      this.ends[from === 0 ? 1 : 0]?.frame(bytes)
    }
  }
}

interface Log {
  messages: Uint8Array[]
  linked: number
  restarted: number
  broken: string[]
}

const events = (): [ChannelEvents, Log] => {
  const log: Log = { messages: [], linked: 0, restarted: 0, broken: [] }
  return [
    {
      message: m => log.messages.push(m),
      linked: () => (log.linked += 1),
      restarted: () => (log.restarted += 1),
      broken: why => log.broken.push(why),
    },
    log,
  ]
}

const filled = (n: number, seed: number) =>
  Uint8Array.from({ length: n }, (_, i) => (i + seed) & 255)

const settle = async (time: ManualTime, pipe: Pipe) => {
  for (let i = 0; i < 50; i += 1) {
    pipe.run()
    await time.pass(100)
  }
  pipe.run()
}

const linkedPair = () => {
  const [pn, po] = pair()
  const time = new ManualTime()
  const pipe = new Pipe()
  const [en, ln] = events()
  const [eo, lo] = events()
  const n = new Channel(pn, pipe.wire(0), time, en)
  const o = new Channel(po, pipe.wire(1), time, eo)
  pipe.ends = [n, o]
  n.start()
  o.start()
  pipe.run()
  return { pn, po, time, pipe, n, o, ln, lo }
}

beforeAll(() => ready(cryptoWasm))

describe('a channel over a pair', () => {
  test('each sealed hello negotiates control support, including a restart on an older build', () => {
    const { n, o, po, pipe, ln } = linkedPair()
    expect([n.protobuf, o.protobuf]).toEqual([true, true])
    o.close()
    n.pause()
    n.start()
    const peer = ok(po.link())
    const link = ok(peer.finish(pipe.queue.shift()![1]))
    n.frame(peer.frame)
    const hello = ok(link.open(pipe.queue.shift()![1]))
    expect(hello[0]).toBe(2)
    expect(hello[26] & 1).toBe(1)
    // A previous build only sends the sequence, epoch and whether it knew our epoch.
    const legacy = new Uint8Array(26)
    legacy[0] = 2
    legacy.set(new TextEncoder().encode('0123456789abcdef'), 9)
    n.frame(ok(link.seal(legacy)))
    expect(ln.restarted).toBe(1)
    expect(n.linked).toBe(true)
    expect(n.protobuf).toBe(false)
    link.free()
  })

  test('carries messages whole and in order, in frames no larger than the relay takes', async () => {
    const { time, pipe, n, o, ln, lo } = linkedPair()
    expect([ln.linked, lo.linked]).toEqual([1, 1])
    const big = filled(200_000, 3)
    await n.send(big)
    await n.send(new Uint8Array())
    await o.send(new TextEncoder().encode('back'))
    await settle(time, pipe)
    expect(lo.messages.map(m => m.length)).toEqual([200_000, 0])
    expect(lo.messages[0]).toEqual(big)
    expect(new TextDecoder().decode(ln.messages[0])).toBe('back')
    expect(Math.max(...pipe.sizes)).toBeLessThanOrEqual(FRAME_MAX)
    expect(n.pending).toBe(0)
  })

  test('sends again on a new link what the other side had not acknowledged', async () => {
    const { time, pipe, n, o, lo } = linkedPair()
    await n.send(filled(100, 1))
    pipe.run()
    pipe.up = false
    await n.send(filled(150_000, 2))
    await n.send(filled(10, 3))
    expect(n.pending).toBe(150_010)
    n.pause()
    o.pause()
    pipe.queue = []
    pipe.up = true
    n.start()
    o.start()
    await settle(time, pipe)
    expect(lo.messages.map(m => m.length)).toEqual([100, 150_000, 10])
    expect(lo.messages[1]).toEqual(filled(150_000, 2))
    expect(n.pending).toBe(0)
  })

  test('a frame lost in the middle of a link breaks it rather than skipping', async () => {
    const { time, pipe, n, lo } = linkedPair()
    await n.send(filled(200_000, 1))
    pipe.queue.splice(1, 1)
    await settle(time, pipe)
    expect(lo.broken).toEqual(['a frame did not open'])
    expect(lo.messages).toEqual([])
  })

  test('a reloaded side starts the stream over and both are told', async () => {
    const { po, time, pipe, n, ln, o } = linkedPair()
    await n.send(filled(10, 1))
    await settle(time, pipe)
    o.close()
    const [eo2, lo2] = events()
    const restored = ok(Paired.restore(po.export()))
    const o2 = new Channel(restored, pipe.wire(1), time, eo2)
    pipe.ends = [n, o2]
    n.pause()
    n.start()
    o2.start()
    await settle(time, pipe)
    expect([ln.restarted, lo2.restarted]).toEqual([1, 1])
    await n.send(filled(5, 9))
    await settle(time, pipe)
    expect(lo2.messages).toEqual([filled(5, 9)])
  })

  test('a message past the limit ends the move', async () => {
    const { time, pipe, n, lo } = linkedPair()
    void n.send(new Uint8Array(MESSAGE_MAX + 1))
    await settle(time, pipe)
    expect(lo.broken).toEqual(['a message over the limit'])
  })

  test('a held side acknowledges nothing, so the sender stops at its window', async () => {
    const { time, pipe, n, o, lo } = linkedPair()
    o.hold(true)
    const part = 1_500_000
    let sent = 0
    const sending = (async () => {
      for (let i = 0; i < 5; i += 1) {
        await n.send(filled(part, i))
        sent += 1
      }
    })()
    await settle(time, pipe)
    expect(sent).toBeLessThan(5)
    expect(n.pending).toBeGreaterThan(0)
    o.hold(false)
    await settle(time, pipe)
    await sending
    expect(sent).toBe(5)
    expect(lo.messages.length).toBe(5)
    expect(n.pending).toBe(0)
  })

  test('closing a disconnected channel releases queued bytes and a waiting send', async () => {
    const { time, pipe, n, lo } = linkedPair()
    n.pause()
    const message = new Uint8Array(MESSAGE_MAX)
    await n.send(message)
    const blocked = n.send(message)
    await time.flush()
    expect(n.pending).toBeGreaterThan(message.length)
    expect(time.pending).toBe(1)
    n.close()
    await blocked
    expect(n.pending).toBe(0)
    expect(time.pending).toBe(0)
    n.start()
    pipe.run()
    expect(lo.messages).toEqual([])
  })

  test('moving to another wire starts a new link there and loses nothing', async () => {
    const { time, pipe, n, o, lo } = linkedPair()
    await n.send(filled(10, 1))
    await settle(time, pipe)
    const second = new Pipe()
    second.ends = [n, o]
    pipe.up = false
    await n.send(filled(20, 2))
    n.rewire(second.wire(0))
    o.rewire(second.wire(1))
    n.start()
    o.start()
    await settle(time, second)
    await n.send(filled(30, 3))
    await settle(time, second)
    expect(lo.messages.map(m => m.length)).toEqual([10, 20, 30])
    expect(pipe.queue.length).toBe(0)
    expect(second.sizes.length).toBeGreaterThan(0)
  })

  test('sending waits while the window is full and goes on as acknowledgements come', async () => {
    const { time, pipe, n, lo } = linkedPair()
    pipe.held = true
    let done = false
    const part = 1_500_000
    const sending = (async () => {
      for (let i = 0; i < 4; i += 1) await n.send(filled(part, i))
    })().then(() => (done = true))
    await time.pass(500)
    expect(done).toBe(false)
    expect(n.pending).toBeLessThanOrEqual(WINDOW)
    pipe.held = false
    await settle(time, pipe)
    await sending
    expect(done).toBe(true)
    expect(lo.messages.map(m => m.length)).toEqual([part, part, part, part])
    expect(lo.messages[3]).toEqual(filled(part, 3))
  })
})

class FakeSocket implements RelaySocket {
  binaryType = 'blob'
  readyState = 0
  bufferedAmount = 0
  sent: Uint8Array[] = []
  onopen: ((ev: unknown) => void) | null = null
  onmessage: ((ev: { data: unknown }) => void) | null = null
  onclose: ((ev: { code?: number; reason?: string }) => void) | null = null
  onerror: ((ev: unknown) => void) | null = null
  send(data: Uint8Array) {
    this.sent.push(data)
  }
  close() {
    this.readyState = 3
  }
  open() {
    this.readyState = 1
    this.onopen?.({})
  }
  drop(code = 1006, reason = '') {
    this.readyState = 3
    this.onclose?.({ code, reason })
  }
}

describe('the relay seat', () => {
  test('opens again after a dropped connection, and stops when the move ends', async () => {
    const time = new ManualTime()
    const sockets: FakeSocket[] = []
    const seen: string[] = []
    const conn = new RelayConn(
      () => {
        const s = new FakeSocket()
        sockets.push(s)
        return s
      },
      'slot',
      'seat',
      time,
      {
        joined: () => seen.push('joined'),
        left: () => seen.push('left'),
        frame: b => seen.push(`frame ${b.length}`),
        down: () => seen.push('down'),
        ended: why => seen.push(`ended ${why}`),
      }
    )
    sockets[0].open()
    sockets[0].onmessage?.({ data: '{"type":"joined","slot":"slot","extra":1}' })
    sockets[0].onmessage?.({ data: '{"type":"later-kind"}' })
    sockets[0].onmessage?.({ data: new Uint8Array([1, 2]).buffer })
    expect(conn.send(new Uint8Array([5]))).toBe(true)
    sockets[0].drop()
    expect(conn.send(new Uint8Array([5]))).toBe(false)
    await time.pass(999)
    expect(sockets.length).toBe(1)
    await time.pass(1)
    expect(sockets.length).toBe(2)
    sockets[1].open()
    sockets[1].onmessage?.({ data: '{"type":"left"}' })
    sockets[1].drop(4008, '{"type":"closed","reason":"limit"}')
    await time.pass(60_000)
    expect(sockets.length).toBe(2)
    expect(seen).toEqual(['joined', 'frame 2', 'down', 'left', 'ended limit'])
    expect(conn.met).toBe(true)
  })

  test('a seat the relay never opens ends as gone after the retries', async () => {
    const time = new ManualTime()
    let opened = 0
    const seen: string[] = []
    new RelayConn(
      () => {
        opened += 1
        const s = new FakeSocket()
        time.after(10, () => s.drop())
        return s
      },
      'slot',
      'seat',
      time,
      {
        joined: () => {},
        left: () => {},
        frame: () => {},
        down: () => {},
        ended: why => seen.push(why),
      }
    )
    await time.pass(120_000)
    expect(seen).toEqual(['gone'])
    expect(opened).toBe(6)
  })
})
