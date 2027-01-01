// The two halves of carrying a move: `RelayConn` holds this device's seat on the site's move
// relay, opening it again after a dropped connection, and `Channel` turns a pair's sealed frames
// into an ordered stream of messages that survives reconnects. Each connection starts a new link
// (fresh keys); messages the other side had not acknowledged are sent again on the new link.
// When the other side restarted (a reload), the stream starts over and the flow is told, so it
// can pick up from what was applied.
import type { Cancel, Time } from '../clock'
import { obj, opt, parseJson, str } from '../schema'
import { frameKind, isRefused, type Link, type Linking, type Paired } from './protocol'

// What the relay needs of a WebSocket.
export interface RelaySocket {
  binaryType: string
  readonly readyState: number
  readonly bufferedAmount: number
  send: (data: Uint8Array<ArrayBuffer>) => void
  close: () => void
  onopen: ((ev: unknown) => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onclose: ((ev: { code?: number; reason?: string }) => void) | null
  onerror: ((ev: unknown) => void) | null
}

export type OpenRelay = (slot: string, seat: string) => RelaySocket

export const relayQuery = (slot: string, seat: string) =>
  `slot=${encodeURIComponent(slot)}&seat=${encodeURIComponent(seat)}`

export const FRAME_MAX = 64 * 1024
// The sealed frame's own bytes: kind, last flag and tag.
const SEAL_OVERHEAD = 2 + 16
const SEGMENT_HEADER = 1 + 8 + 1
export const SEGMENT_MAX = FRAME_MAX - SEAL_OVERHEAD - SEGMENT_HEADER
// The largest message the other side may send; longer ones end the move.
export const MESSAGE_MAX = 2 * 1024 * 1024
// Bytes sent and not yet acknowledged before `send` waits.
export const WINDOW = 4 * 1024 * 1024
// Bytes queued in the socket before sending waits for it to drain.
const LOW_MARK = 1024 * 1024
const ACK_EVERY = 16
const RETRY_MS = [1000, 2000, 5000, 10_000, 20_000]
const DRAIN_MS = 50

export type Ended = 'limit' | 'expired' | 'off' | 'replaced' | 'gone'

const CLOSE_LIMIT = 4008
const CLOSE_ENDED = 4004
const OPEN = 1

// The relay's text frames and close reasons; other fields are ignored.
const control = obj({ type: opt(str({ max: 32 })), reason: opt(str({ max: 32 })) })

const reasonOf = (code: number | undefined, reason: string | undefined): Ended | null => {
  if (code === CLOSE_LIMIT) return 'limit'
  if (code !== CLOSE_ENDED) return null
  const read = parseJson(reason ?? '', control)
  const r = read.ok ? read.value.reason : undefined
  return r === 'expired' || r === 'off' || r === 'replaced' ? r : 'gone'
}

export interface RelayEvents {
  // Both seats are taken: a new connection between the devices.
  joined(): void
  // The other device's socket closed; it may come back.
  left(): void
  frame(bytes: Uint8Array): void
  // This device's socket is down and trying again.
  down(): void
  // The move is over on the relay.
  ended(why: Ended): void
}

// This device's seat on the relay. Opens again after a dropped connection with growing waits,
// until the relay says the move ended or `close` is called.
export class RelayConn {
  private socket: RelaySocket | null = null
  private retry: Cancel | null = null
  private attempt = 0
  private stopped = false
  private everJoined = false
  on: RelayEvents

  constructor(
    private open: OpenRelay,
    private slot: string,
    private seat: string,
    private time: Time,
    on: RelayEvents
  ) {
    this.on = on
    this.connect()
  }

  get up() {
    return this.socket?.readyState === OPEN
  }

  get buffered() {
    return this.socket?.bufferedAmount ?? 0
  }

  private connect() {
    if (this.stopped) return
    const s = this.open(this.slot, this.seat)
    s.binaryType = 'arraybuffer'
    this.socket = s
    let opened = false
    s.onopen = () => {
      opened = true
      this.attempt = 0
    }
    s.onmessage = ev => {
      if (this.socket !== s) return
      if (typeof ev.data === 'string') {
        const read = parseJson(ev.data, control)
        const type = read.ok ? read.value.type : undefined
        if (type === 'joined') {
          this.everJoined = true
          this.on.joined()
        } else if (type === 'left') this.on.left()
        return
      }
      const bytes =
        ev.data instanceof ArrayBuffer
          ? new Uint8Array(ev.data)
          : ev.data instanceof Uint8Array
            ? ev.data
            : null
      if (bytes) this.on.frame(bytes)
    }
    s.onerror = () => {}
    s.onclose = ev => {
      if (this.socket !== s) return
      this.socket = null
      const ended = reasonOf(ev.code, ev.reason)
      if (ended) return this.finish(ended)
      // A seat the relay refused (it answers 404 to the upgrade) never opens.
      if (!opened && this.attempt >= RETRY_MS.length) return this.finish('gone')
      if (this.stopped) return
      this.on.down()
      const wait = RETRY_MS[Math.min(this.attempt, RETRY_MS.length - 1)]
      this.attempt += 1
      this.retry = this.time.after(wait, () => {
        this.retry = null
        this.connect()
      })
    }
  }

  private finish(why: Ended) {
    if (this.stopped) return
    this.stopped = true
    this.on.ended(why)
  }

  // Whether the other device was ever seen on this seat.
  get met() {
    return this.everJoined
  }

  send(bytes: Uint8Array): boolean {
    if (!this.socket || this.socket.readyState !== OPEN) return false
    this.socket.send(bytes as Uint8Array<ArrayBuffer>)
    return true
  }

  // Opens the socket again now, as after the page came back to the front.
  wake() {
    if (this.stopped || this.socket) return
    this.retry?.()
    this.retry = null
    this.attempt = 0
    this.connect()
  }

  close() {
    this.stopped = true
    this.retry?.()
    this.retry = null
    const s = this.socket
    this.socket = null
    s?.close()
  }
}

// What a channel needs to send and receive whole frames: the relay, or a direct path.
export interface Wire {
  send(bytes: Uint8Array): boolean
  readonly buffered: number
}

const SEG = 0
const ACK = 1
const HELLO = 2
// Older peers read this fixed prefix and ignore any following capability bits.
const HELLO_LEN = 1 + 8 + 16 + 1
const PROTOBUF_CONTROLS = 1

const u64 = (n: number) => {
  const out = new Uint8Array(8)
  new DataView(out.buffer).setBigUint64(0, BigInt(n))
  return out
}
const readU64 = (b: Uint8Array, at: number) =>
  Number(new DataView(b.buffer, b.byteOffset + at, 8).getBigUint64(0))

const randomEpoch = () => {
  const b = new Uint8Array(8)
  crypto.getRandomValues(b)
  return Array.from(b, x => x.toString(16).padStart(2, '0')).join('')
}

interface Pending {
  seq: number
  bytes: Uint8Array
  end: boolean
}

export interface ChannelEvents {
  message(bytes: Uint8Array): void
  // A link is up: messages flow.
  linked(): void
  // The other device started over (a reload): what it had not applied must be offered again.
  restarted(): void
  // A frame did not open or broke the stream's rules: the move cannot go on safely.
  broken(why: string): void
}

// An ordered, acknowledged stream of messages over a pair's links.
export class Channel {
  private link: Link | null = null
  private linking: Linking | null = null
  private ready = false
  private peerFeatures = 0
  private readonly epoch = randomEpoch()
  private theirEpoch: string | null = null
  private nextSeq = 0
  private unacked: Pending[] = []
  private unackedBytes = 0
  private received = 0
  private sinceAck = 0
  private parts: Uint8Array[] = []
  private partsBytes = 0
  private waiters: (() => void)[] = []
  private drain: Cancel | null = null
  private closed = false
  private held = false
  sentBytes = 0
  ackedBytes = 0

  constructor(
    private paired: Paired,
    private wire: Wire,
    private time: Time,
    private on: ChannelEvents
  ) {}

  get linked() {
    return this.ready
  }

  get protobuf() {
    return (this.peerFeatures & PROTOBUF_CONTROLS) !== 0
  }

  // Moves the stream onto another wire. The link ends; `start` makes a new one there, and what
  // the other side had not acknowledged is sent again on it.
  rewire(wire: Wire) {
    this.pause()
    this.wire = wire
  }

  // A new connection between the devices: start a link.
  start() {
    if (this.closed) return
    this.link?.free()
    this.link = null
    this.ready = false
    const linking = this.paired.link()
    if (isRefused(linking)) return this.on.broken(linking.refused)
    this.linking = linking
    this.wire.send(linking.frame)
  }

  // The other device's connection dropped; nothing is sent until the next link.
  pause() {
    this.link?.free()
    this.link = null
    this.linking = null
    this.ready = false
  }

  // A frame from the wire.
  frame(bytes: Uint8Array) {
    if (this.closed) return
    const kind = frameKind(bytes)
    if (kind === 'link') return this.linkFrame(bytes)
    if (kind !== 'sealed' || !this.link) return
    const plain = this.link.open(bytes)
    if (isRefused(plain)) return this.fail('a frame did not open')
    this.plain(plain)
  }

  private linkFrame(bytes: Uint8Array) {
    let linking = this.linking
    if (!linking) {
      this.link?.free()
      this.link = null
      const fresh = this.paired.link()
      if (isRefused(fresh)) return this.on.broken(fresh.refused)
      linking = fresh
      this.wire.send(linking.frame)
    }
    this.linking = null
    const link = linking.finish(bytes)
    if (isRefused(link)) return this.fail('the link did not form')
    this.link = link
    const hello = new Uint8Array(HELLO_LEN + 1)
    hello[0] = HELLO
    hello.set(u64(this.received), 1)
    hello.set(new TextEncoder().encode(this.epoch), 9)
    hello[25] = this.theirEpoch === null ? 0 : 1
    hello[HELLO_LEN] = PROTOBUF_CONTROLS
    this.seal(hello)
  }

  private plain(p: Uint8Array) {
    switch (p[0]) {
      case HELLO: {
        if (p.length < HELLO_LEN) return this.fail('a short hello')
        this.peerFeatures = p[HELLO_LEN] ?? 0
        const theirNext = readU64(p, 1)
        const epoch = new TextDecoder().decode(p.subarray(9, 25))
        const theyKnew = p[25] === 1
        if (this.theirEpoch !== null && this.theirEpoch !== epoch) {
          this.received = 0
          this.parts = []
          this.partsBytes = 0
          this.theirEpoch = epoch
          this.dropUnacked()
          this.ready = true
          this.on.linked()
          this.on.restarted()
          return
        }
        if (this.theirEpoch === null && (theirNext > 0 || theyKnew)) {
          // This side started over and the other kept its place: both begin again.
          this.dropUnacked()
          this.theirEpoch = epoch
          this.ready = true
          this.on.linked()
          this.on.restarted()
          return
        }
        this.theirEpoch = epoch
        this.acked(theirNext)
        this.ready = true
        for (const m of this.unacked) this.sendSeg(m)
        this.on.linked()
        this.wake()
        return
      }
      case ACK:
        if (p.length < 9) return this.fail('a short acknowledgement')
        this.acked(readU64(p, 1))
        return
      case SEG: {
        if (p.length < SEGMENT_HEADER) return this.fail('a short segment')
        const seq = readU64(p, 1)
        if (seq < this.received) return
        if (seq > this.received) return this.fail('a segment out of order')
        this.received += 1
        const body = p.subarray(SEGMENT_HEADER)
        this.partsBytes += body.length
        if (this.partsBytes > MESSAGE_MAX) return this.fail('a message over the limit')
        this.parts.push(body.slice())
        this.sinceAck += 1
        if (p[9] === 1) {
          const whole = new Uint8Array(this.partsBytes)
          let at = 0
          for (const part of this.parts) {
            whole.set(part, at)
            at += part.length
          }
          this.parts = []
          this.partsBytes = 0
          this.ack()
          this.on.message(whole)
        } else if (this.sinceAck >= ACK_EVERY) this.ack()
        return
      }
      default:
        return
    }
  }

  // While held, nothing is acknowledged: the other side fills its window and waits.
  hold(on: boolean) {
    if (this.held === on) return
    this.held = on
    if (!on && this.link) this.ack()
  }

  private ack() {
    if (this.held) return
    this.sinceAck = 0
    const a = new Uint8Array(9)
    a[0] = ACK
    a.set(u64(this.received), 1)
    this.seal(a)
  }

  private acked(upTo: number) {
    while (this.unacked.length > 0 && this.unacked[0].seq < upTo) {
      const done = this.unacked.shift() as Pending
      this.unackedBytes -= done.bytes.length
      this.ackedBytes += done.bytes.length
    }
    this.wake()
  }

  private dropUnacked() {
    this.unacked = []
    this.unackedBytes = 0
    this.nextSeq = 0
    this.wake()
  }

  private seal(plain: Uint8Array) {
    if (!this.link) return false
    const sealed = this.link.seal(plain)
    if (isRefused(sealed)) {
      this.fail('a frame did not seal')
      return false
    }
    return this.wire.send(sealed)
  }

  private sendSeg(m: Pending) {
    const p = new Uint8Array(SEGMENT_HEADER + m.bytes.length)
    p[0] = SEG
    p.set(u64(m.seq), 1)
    p[9] = m.end ? 1 : 0
    p.set(m.bytes, SEGMENT_HEADER)
    return this.seal(p)
  }

  private fail(why: string) {
    if (this.closed) return
    this.close()
    this.on.broken(why)
  }

  private wake() {
    const go = this.waiters.splice(0)
    for (const w of go) w()
  }

  private room() {
    return (
      this.closed ||
      (this.unackedBytes + SEGMENT_MAX <= WINDOW && (!this.ready || this.wire.buffered < LOW_MARK))
    )
  }

  // Waits until there is room to send more: the window has room and the wire drained.
  private async wait() {
    while (!this.room()) {
      await new Promise<void>(done => {
        this.waiters.push(done)
        this.drain ??= this.time.after(DRAIN_MS, () => {
          this.drain = null
          this.wake()
        })
      })
    }
  }

  // Queues a message; resolves once it is within the window. It is sent now when a link is up,
  // otherwise when the next one is.
  async send(message: Uint8Array) {
    for (let at = 0; at < message.length || at === 0; at += SEGMENT_MAX) {
      // Send immediately when possible, including the last notice before a local close.
      if (this.waiters.length || !this.room()) await this.wait()
      if (this.closed) return
      const bytes = message.slice(at, at + SEGMENT_MAX)
      const end = at + SEGMENT_MAX >= message.length
      const m = { seq: this.nextSeq++, bytes, end }
      this.unacked.push(m)
      this.unackedBytes += bytes.length
      this.sentBytes += bytes.length
      if (this.ready) this.sendSeg(m)
      if (end) break
    }
  }

  // Bytes not yet acknowledged.
  get pending() {
    return this.unackedBytes
  }

  close() {
    this.closed = true
    this.ready = false
    this.drain?.()
    this.drain = null
    this.link?.free()
    this.link = null
    this.parts = []
    this.partsBytes = 0
    this.dropUnacked()
  }
}
