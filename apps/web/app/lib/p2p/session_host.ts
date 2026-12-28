import { encodeMessage, FrameError, type Message } from './frames'
import { Session, SessionView, type CloseReason, type Handler, type SessionOpts } from './session'
import { linkWriter, type Reply, type Request } from './session_port'
import type { Strike } from './strike'

type BulkKeys = Awaited<ReturnType<Session['waitBulkKeys']>>

// Page side of one worker-backed link. The pipe, admission policy, application
// handlers and their visible state stay with the node. No session keys here.
export class PortSession extends SessionView {
  private out: ReturnType<typeof linkWriter<Request>>
  private currentEpoch = -1
  private seq = 0
  private pending = new Map<number, (ok: boolean) => void>()
  private bulk = new Map<number, (keys: BulkKeys) => void>()
  private started = false
  private finished = false
  private admitted: Extract<Reply, { op: 'admit' }> | null = null

  constructor(
    opts: SessionOpts,
    private port: MessagePort,
    private releasePort: () => void,
    private failHost: () => void = () => this.lost()
  ) {
    super(opts)
    this.out = linkWriter<Request>(port)
    port.onmessage = ({ data }: MessageEvent<Reply>) => this.incoming(data)
    port.onmessageerror = () => this.lost()
    const { role, pipe, version, me, limits } = opts
    this.out.post({
      op: 'open',
      remote: pipe.remote,
      config: {
        role,
        version,
        limits,
        me: { dk: me.dk, cert: me.cert, peer: me.peer, hybrid: me.hybrid },
      },
    })
    pipe.onData(data => {
      // Bound the queue before crossing threads, including a blocked worker.
      if (this.credit(data)) this.out.frame(data)
    })
    pipe.onClose(() => {
      if (this.state !== 'closed') this.out.post({ op: 'remote' })
    })
  }

  private incoming(m: Reply) {
    if (this.finished) return
    switch (m.op) {
      case 'frames':
        try {
          for (const f of m.batch) this.opts.pipe.send(f)
        } catch {
          this.close('remote')
        }
        return
      case 'credit':
        this.queued -= m.cost
        return
      case 'epoch':
        this.currentEpoch = m.epoch
        return
      case 'done':
        this.pending.get(m.id)?.(m.ok)
        this.pending.delete(m.id)
        return
      case 'bulk':
        this.bulk.get(m.id)?.(m.keys)
        this.bulk.delete(m.id)
        return
      case 'lost':
        return this.failHost()
      case 'closed':
        this.answered = m.answered
        return this.finish(m.reason)
    }
    if (this.state === 'closed') return
    switch (m.op) {
      case 'struck':
        this.struck = m.why
        this.strikes = m.strikes
        return
      case 'admit':
        this.answered = this.role === 'initiator'
        this.admitted = m
        void this.admit(m)
        return
      case 'open':
        if (!this.admitted) return this.lost()
        this.remote = this.admitted.remote
        this.version = this.admitted.version
        this.openedAt = this.lastUseful = m.openedAt
        this.state = 'open'
        for (const fn of this.openFns) fn(this)
        return
      case 'ready':
        this.state = 'ready'
        for (const fn of this.readyFns) fn(this)
        return
      case 'deliver':
        void this.handle(m.msg)
        return
    }
  }

  private async admit({ remote, version }: Extract<Reply, { op: 'admit' }>) {
    try {
      const accepted = await (this.opts.admit?.(remote, version) ?? true)
      if (this.state === 'handshake')
        this.out.post({ op: 'admit', hello: accepted ? this.localHello(remote) : null })
    } catch {
      this.close('refused')
    }
  }

  private async handle(msg: Message) {
    let accepted = true
    try {
      if (msg.t === 'hello') accepted = await this.receiveHello(msg)
      else await this.deliver(msg)
    } catch {
      accepted = false
    }
    if (this.state !== 'closed') this.out.post({ op: 'handled', accepted })
  }

  on(type: string, fn: Handler) {
    if (this.started && !this.handlers.has(type)) this.out.post({ op: 'on', type })
    return super.on(type, fn)
  }

  start() {
    this.started = true
    this.out.post({ op: 'start', handlers: [...this.handlers.keys()] })
  }

  get epoch() {
    return this.currentEpoch
  }

  waitBulkKeys(epoch: number, ms?: number): Promise<BulkKeys> {
    if (this.state === 'closed') return Promise.resolve(null)
    const id = ++this.seq
    return new Promise(resolve => {
      this.bulk.set(id, resolve)
      this.out.post({ op: 'bulk', id, epoch, ms })
    })
  }

  private request(
    request: { op: 'alive' | 'rekey' } | { op: 'send'; bytes: Uint8Array<ArrayBuffer> }
  ): Promise<boolean> {
    const id = ++this.seq
    return new Promise(resolve => {
      this.pending.set(id, resolve)
      try {
        this.out.post({ ...request, id }, request.op === 'send' ? [request.bytes.buffer] : [])
      } catch {
        this.pending.delete(id)
        resolve(false)
      }
    })
  }

  async send(msg: Message) {
    if (this.state !== 'ready' && this.state !== 'open') return
    // RTCSessionDescription and other browser objects supply their wire
    // representation via toJSON. Structured cloning would drop that contract.
    const sent = await this.request({ op: 'send', bytes: encodeMessage(msg, this.protobuf) })
    if (!sent && !this.finished) throw new FrameError('message too large')
  }

  alive() {
    return this.state === 'ready' ? this.request({ op: 'alive' }) : Promise.resolve(false)
  }

  async rekey() {
    if (this.state === 'ready') await this.request({ op: 'rekey' })
  }

  strike(why: Strike, n = 1) {
    if (this.state !== 'closed') this.out.post({ op: 'strike', why, n })
  }

  close(reason: CloseReason = 'closed') {
    if (this.state === 'closed') return
    this.out.post({ op: 'close', reason })
    this.markClosed(reason)
  }

  private markClosed(reason: CloseReason) {
    if (this.state === 'closed') return
    this.state = 'closed'
    this.reason = reason
    this.notifyClose(reason)
  }

  lost() {
    // A local worker failure says nothing about the peer's supported version.
    this.answered = true
    this.finish('closed')
  }

  private finish(reason: CloseReason) {
    if (this.finished) return
    this.finished = true
    this.markClosed(reason)
    this.port.close()
    this.opts.pipe.close()
    this.releasePort()
    for (const resolve of this.pending.values()) resolve(false)
    for (const resolve of this.bulk.values()) resolve(null)
    this.pending.clear()
    this.bulk.clear()
  }
}
