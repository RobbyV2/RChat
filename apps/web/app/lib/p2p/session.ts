import type { Cancel } from '../clock'
import { b64u, fromB64u } from './canonical'
import { answer, core, type SessionCore } from './core_load'
import {
  decodeFrame,
  decodeApplication,
  encodeMessage,
  FrameError,
  FrameType,
  knownFrame,
  PEER_PROTOBUF,
  readCaps,
  HANDSHAKE_WIRE_MAX,
  WIRE_MAX,
  type Message,
} from './frames'
import { meText, type Me, type Remote, type Version } from './handshake'
import { LOCAL, type Local } from './limits'
import { time } from '../platform/time'
import { malformed, Strike, unentitled } from './strike'
import { cause, logError } from '../log'

// One authenticated, encrypted session with a remote device over a reliable binary pipe:
// handshake, then `hello` both ways, then typed messages. The P2P module computes every step
// (handshake, keys, frames, rate, rekeys); this class runs their order. Later tasks register handlers for
// their own message types with `on`. Misbehaving peers collect strikes and are dropped.

export interface Pipe {
  // The remote peer id, as the signaling server reported it.
  readonly remote: string
  // `bulk` for an attachment pipe of an established session (blobs.ts); absent for sessions.
  readonly kind?: 'bulk'
  // Resolves once the bytes waiting to go out dropped below the transport's low mark.
  drain?: () => Promise<void>
  send: (data: Uint8Array) => void
  onData: (fn: (data: Uint8Array) => void) => void
  onClose: (fn: () => void) => void
  close: () => void
}

export interface Clock {
  now: () => number
  set: (fn: () => void, ms: number) => unknown
  clear: (handle: unknown) => void
}

// `clear` takes what `set` gave, or null for a timer that was never set.
export const realClock: Clock = {
  now: () => time().now(),
  set: (fn, ms) => time().after(ms, fn),
  clear: h => (h as Cancel | null)?.(),
}

// limits.ts `session`.
export type Limits = Local['session']

export type CloseReason =
  'closed' | 'remote' | 'handshake' | 'timeout' | 'strikes' | 'refused' | 'replaced' | 'paused'

export type Handler = (msg: Message, session: Session) => void | Promise<void>

export interface SessionOpts {
  role: 'initiator' | 'responder'
  pipe: Pipe
  me: Me
  clock?: Clock
  limits?: Partial<Limits>
  // The handshake version an initiator offers; a responder takes either.
  version?: Version
  // After the handshake: false refuses the remote (blocked, not who we dialed, or a device
  // that spoke the hybrid version before and now offers the classical one).
  admit?: (remote: Remote, version: Version) => boolean | Promise<boolean>
  // Our hello for this remote, sent as soon as the session is up.
  hello: (remote: Remote) => Message
  // Their hello. Returning false closes the session.
  onHello: (msg: Message, session: Session) => boolean | Promise<boolean>
}

// The outcome of a handshake frame or a rekey message, as the module answers it.
type HsStep =
  | { send: string; done?: undefined; fail?: undefined }
  | { done: true; send?: string; remote: Remote; version: Version; fail?: undefined }
  | { fail: true; send?: undefined; done?: undefined }

type RkStep =
  | { send: { t: string; h: string }; done?: undefined }
  | { done: true; send?: { t: string; h: string } }
  | { unentitled: true; send?: undefined; done?: undefined }
  | { fail: true; send?: undefined; done?: undefined }

type BulkKeys = { send: Uint8Array; recv: Uint8Array }

// The page keeps the public view of each session and runs the handlers which
// need the node or media. The engine can run here or on a dedicated worker.
export abstract class SessionView {
  state: 'handshake' | 'open' | 'ready' | 'closed' = 'handshake'
  remote: Remote | null = null
  // The handshake version the session runs under, once it is open.
  version: Version | null = null
  // Whether the responder answered our first handshake message.
  answered = false
  reason: CloseReason | null = null
  strikes = 0
  // The reason of the last strike.
  struck: Strike | null = null
  openedAt = 0
  lastUseful = 0
  protected clock: Clock
  protected limits: Limits
  protected handlers = new Map<string, Handler>()
  protected openFns = new Set<(s: Session) => void>()
  protected readyFns = new Set<(s: Session) => void>()
  protected closeFns = new Set<(s: Session, why: CloseReason) => void>()
  // While set, messages past the hello wait here, in order (see `hold`).
  private held: Promise<void> | null = null
  private release: (() => void) | null = null
  // Bytes of received frames not yet read.
  queued = 0
  private offeredProtobuf = false
  private negotiatedProtobuf = false
  constructor(protected opts: SessionOpts) {
    this.clock = opts.clock ?? realClock
    this.limits = { ...LOCAL.session, ...opts.limits }
  }

  get peer() {
    return this.opts.pipe.remote
  }

  get protobuf() {
    return this.negotiatedProtobuf
  }

  protected localHello(remote: Remote) {
    const msg = this.opts.hello(remote)
    this.offeredProtobuf = readCaps(msg.caps)?.includes(PEER_PROTOBUF) === true
    return msg
  }

  protected receiveHello(msg: Message) {
    this.negotiatedProtobuf =
      this.offeredProtobuf && readCaps(msg.caps)?.includes(PEER_PROTOBUF) === true
    return this.opts.onHello(msg, this)
  }

  // The handshake version this side offered, as the initiator.
  get offered(): Version | null {
    return this.opts.role === 'initiator' ? (this.opts.version ?? 2) : null
  }

  get role() {
    return this.opts.role
  }

  on(type: string, fn: Handler) {
    this.handlers.set(type, fn)
    return this
  }

  onOpen(fn: (s: Session) => void) {
    this.openFns.add(fn)
  }

  onReady(fn: (s: Session) => void) {
    this.readyFns.add(fn)
  }

  onClose(fn: (s: Session, why: CloseReason) => void) {
    this.closeFns.add(fn)
    return () => void this.closeFns.delete(fn)
  }

  protected credit(data: Uint8Array) {
    if (this.state === 'closed') return 0
    const cost = Math.max(data.byteLength, this.limits.frameCost)
    const max = this.state === 'handshake' ? HANDSHAKE_WIRE_MAX : WIRE_MAX
    if (data.byteLength > max || this.queued + cost > this.limits.frameBacklogBytes) {
      this.close(this.state === 'ready' ? 'strikes' : 'handshake')
      return 0
    }
    this.queued += cost
    return cost
  }

  protected notifyClose(reason: CloseReason) {
    this.held = null
    this.release?.()
    this.release = null
    for (const fn of this.closeFns) fn(this, reason)
  }

  // Holds the messages of a ready session until the returned function runs (or it closes):
  // pings, pongs and goodbyes still pass until the first message waits.
  hold() {
    const held = new Promise<void>(resolve => {
      this.release = resolve
    })
    this.held = held
    return () => {
      if (this.held !== held) return
      this.held = null
      this.release?.()
      this.release = null
    }
  }

  useful() {
    this.lastUseful = this.clock.now()
  }

  protected async deliver(msg: Message) {
    const fn = this.handlers.get(msg.t)
    // A message type from a newer version (forward compatibility): ignored, at no cost, also
    // before hello. The session's rate limit still bounds how many arrive.
    if (!fn) return
    if (this.state !== 'ready') return this.strike(unentitled('message'))
    if (this.held) {
      await this.held
      if (this.state !== 'ready') return
    }
    try {
      await fn(msg, this)
    } catch (e) {
      // Only a handler's own verdict about the peer strikes. Anything else thrown is this side's
      // (its storage, or content of a newer version it can't read), never the peer's fault.
      if (e instanceof Strike) this.strike(e)
      else logError('P2P message handler failed', cause(e))
    }
  }

  abstract start(): void
  abstract send(msg: Message): Promise<void>
  abstract alive(): Promise<boolean>
  abstract rekey(): Promise<void>
  abstract strike(why: Strike, n?: number): void
  abstract close(reason?: CloseReason): void
  abstract get epoch(): number
  abstract waitBulkKeys(epoch: number, ms?: number): Promise<BulkKeys | null>
}

export type Session = SessionView

export interface SessionEvents {
  consumed(cost: number): void
  epoch(epoch: number): void
  struck(why: Strike, strikes: number): void
  drained(reason: CloseReason): void
}

export class LocalSession extends SessionView {
  private c: SessionCore
  private txChain: Promise<unknown> = Promise.resolve()
  // Sends queued so far, and those queued before a close of ours (still sent); the pipe closed
  // under us (what came before is still read).
  private queuedSends = 0
  private flushTo = 0
  private ending = false
  private rxChain: Promise<unknown> = Promise.resolve()
  private timers = new Set<unknown>()
  private lastHeard = 0
  private heardFns = new Set<() => void>()
  private wake: (() => void) | null = null
  // Bulk pipes derive their keys from the session's bulk keys of a key epoch (blobs.ts).
  private bulkWaiters = new Set<() => void>()

  constructor(
    opts: SessionOpts,
    private events?: SessionEvents
  ) {
    super(opts)
    this.c = new (core().SessionCore)(
      opts.role === 'initiator',
      meText(opts.me),
      opts.pipe.remote,
      opts.version ?? 2,
      this.limits.framesPerSec,
      this.limits.frameBurst,
      this.clock.now()
    )
    opts.pipe.onData(data => {
      const cost = this.credit(data)
      if (!cost) return
      this.rxChain = this.rxChain
        .then(() => this.receive(data))
        .catch(() => {})
        .finally(() => {
          this.queued -= cost
          this.events?.consumed(cost)
        })
    })
    // Frames already in arrive first (a goodbye among them).
    opts.pipe.onClose(() => {
      this.ending = true
      this.wake?.()
      void this.rxChain.then(() => this.finish('remote'))
    })
  }

  private schedule(fn: () => void, ms: number) {
    const handle = this.clock.set(() => {
      this.timers.delete(handle)
      fn()
    }, ms)
    this.timers.add(handle)
  }

  start() {
    this.lastHeard = this.clock.now()
    this.schedule(() => {
      if (this.state === 'handshake' || this.state === 'open') this.close('handshake')
    }, this.limits.handshakeMs)
    const h1 = this.c.start()
    if (h1) this.raw(h1)
  }

  private raw(frame: Uint8Array) {
    try {
      this.opts.pipe.send(frame)
    } catch {
      this.finish('remote')
    }
  }

  private bulkChanged() {
    if (this.state !== 'closed') this.events?.epoch(this.epoch)
    for (const fn of this.bulkWaiters) fn()
  }

  private async receive(data: Uint8Array) {
    if (this.state === 'closed') return
    let frame
    try {
      frame = decodeFrame(data)
    } catch {
      return this.state === 'handshake' ? this.close('handshake') : this.strike(malformed('frame'))
    }
    if (this.state === 'handshake') {
      if (!knownFrame(frame.type)) return this.close('handshake')
      return this.handshake(frame.type, frame.payload)
    }
    // A frame type of a newer version: skipped within the rate limit.
    if (!knownFrame(frame.type)) return void (await this.throttle())
    if (frame.type !== FrameType.Data) return this.strike(malformed('frame'))
    let pt: Uint8Array
    try {
      // Every frame is decrypted in order, so the counter always advances.
      pt = await Promise.resolve(this.c.open(frame.payload))
    } catch {
      // A frame that fails to authenticate means the stream is broken or tampered with.
      return this.close('strikes')
    }
    this.lastHeard = this.clock.now()
    for (const fn of this.heardFns) fn()
    if (!(await this.throttle())) return
    let msg: Message | null
    try {
      const whole = this.c.assemble(pt)
      if (!whole) return
      msg = decodeApplication(whole, this.protobuf)
    } catch {
      return this.strike(malformed('message'))
    }
    if (msg) await this.dispatch(msg)
  }

  // Takes one token, first waiting for the bucket to refill when it is empty. False once the
  // session closed meanwhile.
  private async throttle() {
    for (;;) {
      const wait = this.c.throttle(this.clock.now())
      if (wait === 0) return this.state !== 'closed'
      // Closed under us: what is left is read only within the bucket, the rest is dropped.
      if (this.state === 'closed' || this.ending) return false
      await new Promise<void>(resolve => {
        const h = this.clock.set(() => {
          this.wake = null
          resolve()
        }, wait)
        this.wake = () => {
          this.clock.clear(h)
          this.wake = null
          resolve()
        }
      })
    }
  }

  private async handshake(type: FrameType, payload: Uint8Array) {
    if (this.opts.role === 'initiator' && type === FrameType.H2) this.answered = true
    const r = answer<HsStep>(this.c.handshake(type, payload))
    if (r.fail) return this.close('handshake')
    if (r.send !== undefined) this.raw(fromB64u(r.send))
    if (!r.done) return
    if (this.state !== 'handshake') return
    const accepted = this.opts.admit?.(r.remote, r.version) ?? true
    if (!(typeof accepted === 'boolean' ? accepted : await accepted)) return this.close('refused')
    if (this.state !== 'handshake') return
    this.remote = r.remote
    this.version = r.version
    this.c.install(this.clock.now())
    this.bulkChanged()
    this.state = 'open'
    this.openedAt = this.clock.now()
    this.lastUseful = this.openedAt
    this.heartbeat()
    for (const fn of this.openFns) fn(this)
    void this.send(this.localHello(r.remote))
  }

  // The bulk keys of a key epoch (copies), or null when it is unknown or long gone.
  bulkKeys(epoch: number) {
    const k = this.state === 'ready' ? this.c.bulkKeys(epoch) : undefined
    return k ? { send: k.slice(0, 32), recv: k.slice(32) } : null
  }

  // The same, waiting up to `ms` for a rekey still on its way here.
  async waitBulkKeys(epoch: number, ms = this.limits.handshakeMs) {
    const end = this.clock.now() + ms
    for (;;) {
      const k = this.bulkKeys(epoch)
      if (k || this.state === 'closed' || this.clock.now() >= end) return k
      await new Promise<void>(resolve => {
        const done = () => {
          this.bulkWaiters.delete(done)
          this.clock.clear(h)
          resolve()
        }
        const h = this.clock.set(done, Math.max(1, end - this.clock.now()))
        this.bulkWaiters.add(done)
      })
    }
  }

  // Whether the peer still answers: false at once when it has been silent past its keepalive,
  // else whether anything comes back within the handshake time after a ping.
  alive(): Promise<boolean> {
    if (this.state !== 'ready' || this.clock.now() - this.lastHeard > this.limits.pingMs)
      return Promise.resolve(false)
    return new Promise(resolve => {
      const done = (yes: boolean) => {
        this.heardFns.delete(heard)
        this.closeFns.delete(closed)
        this.clock.clear(timer)
        resolve(yes)
      }
      const heard = () => done(true)
      const closed = () => done(false)
      const timer = this.clock.set(() => done(false), this.limits.handshakeMs)
      this.heardFns.add(heard)
      this.closeFns.add(closed)
      void this.send({ t: 'ping' })
    })
  }

  // Pings every pingMs; a peer not heard from for deadMs is gone right then.
  private heartbeat() {
    const tick = () => {
      if (this.state === 'closed') return
      void this.send({ t: 'ping' })
      if (this.opts.role === 'initiator' && this.needsRekey()) void this.rekey()
      this.schedule(tick, this.limits.pingMs)
    }
    const watch = () => {
      if (this.state === 'closed') return
      const left = this.lastHeard + this.limits.deadMs - this.clock.now()
      if (left < 0) return this.close('timeout')
      this.schedule(watch, left + 1)
    }
    this.schedule(tick, this.limits.pingMs)
    this.schedule(watch, this.limits.deadMs + 1)
  }

  private needsRekey() {
    return this.c.needsRekey(this.clock.now(), this.limits.rekeyMs, this.limits.rekeyBytes)
  }

  private async dispatch(msg: Message) {
    if (msg.t === 'ping') return void this.send({ t: 'pong' })
    if (msg.t === 'pong') return
    if (msg.t === 'bye') return this.finish('remote')
    if (msg.t === 'rk1' || msg.t === 'rk2' || msg.t === 'rk3') return this.onRekey(msg)
    if (msg.t === 'hello') {
      if (this.state !== 'open') return this.strike(unentitled('hello'))
      let ok: boolean
      try {
        ok = await this.receiveHello(msg)
      } catch {
        ok = false
      }
      if (!ok) return this.close('refused')
      if (this.state !== 'open') return
      this.state = 'ready'
      for (const fn of this.readyFns) fn(this)
      return
    }
    return this.deliver(msg)
  }

  strike(why: Strike, n = 1) {
    if (this.state === 'closed') return
    this.struck = why
    this.strikes += n
    this.events?.struck(why, this.strikes)
    if (this.strikes >= this.limits.strikes) this.close('strikes')
  }

  send(msg: Message): Promise<void> {
    if (this.state === 'closed' || this.state === 'handshake') return Promise.resolve()
    try {
      return this.sendEncoded(encodeMessage(msg, this.protobuf))
    } catch {
      return Promise.reject(new FrameError('invalid message'))
    }
  }

  sendEncoded(bytes: Uint8Array): Promise<void> {
    if (this.state === 'closed' || this.state === 'handshake' || !this.c.hasKeys())
      return Promise.resolve()
    let frames: Uint8Array[]
    try {
      frames = answer<string[]>(this.c.seal(bytes)).map(fromB64u)
    } catch {
      return Promise.reject(new FrameError('message too large'))
    }
    const seq = ++this.queuedSends
    const run = this.txChain.then(async () => {
      for (const f of frames) {
        // Closed by us: what was sent before still goes out, ahead of the goodbye.
        if (this.state === 'closed' && seq > this.flushTo) return
        this.raw(f)
      }
    })
    this.txChain = run.catch(() => {})
    return run
  }

  // A fresh handshake inside the encrypted session: new keys, same devices. Frames carry the key
  // epoch, so frames already on their way under the old keys still open.
  async rekey() {
    if (this.state !== 'ready' || this.c.rekeying() || this.opts.role !== 'initiator') return
    const h1 = this.c.rekey()
    if (!h1) return
    this.rekeyDeadline()
    await this.send({ t: 'rk1', h: b64u(h1) })
  }

  private async onRekey(msg: Message) {
    if (this.state !== 'ready' || !this.remote) return this.strike(unentitled('rekey'))
    let h: Uint8Array
    try {
      h = fromB64u(String(msg.h))
    } catch {
      return this.strike(malformed('h'))
    }
    const r = answer<RkStep>(this.c.onRekey(msg.t, h))
    if ('unentitled' in r) return this.strike(unentitled('rekey'))
    if ('fail' in r) return this.close('strikes')
    if (!r.done) {
      this.rekeyDeadline()
      return void (await this.send(r.send))
    }
    if (r.send) await this.send(r.send)
    this.c.switchKeys(this.clock.now())
    this.bulkChanged()
  }

  // A rekey that never finishes leaves the two sides unsure which keys are next: drop the
  // session (without a ban) and let it reconnect.
  private rekeyDeadline() {
    const pending = this.c.rekeyGen()
    this.schedule(() => {
      if (this.c.rekeying() && this.c.rekeyGen() === pending) this.close('timeout')
    }, this.limits.handshakeMs)
  }

  get epoch() {
    return this.c.epoch()
  }

  close(reason: CloseReason = 'closed') {
    if (this.state === 'closed') return
    this.flushTo = this.queuedSends
    // A goodbye, so the other side sees us leave at once instead of after the ping timeout.
    if (this.c.hasKeys() && (this.state === 'ready' || this.state === 'open')) {
      const [bye] = answer<string[]>(this.c.seal(encodeMessage({ t: 'bye' }, this.protobuf))).map(
        fromB64u
      )
      this.txChain = this.txChain.then(() => this.opts.pipe.send(bye)).catch(() => {})
    }
    const pipe = this.opts.pipe
    void this.txChain.then(() => pipe.close())
    this.finish(reason)
  }

  private finish(reason: CloseReason) {
    if (this.state === 'closed') return
    this.state = 'closed'
    this.reason = reason
    for (const t of this.timers) this.clock.clear(t)
    this.timers.clear()
    this.wake?.()
    this.c.end()
    this.bulkChanged()
    this.notifyClose(reason)
    if (this.events) void this.txChain.then(() => this.events?.drained(reason))
  }
}

export const Session = LocalSession
