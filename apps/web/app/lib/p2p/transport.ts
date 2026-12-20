import Peer, { type DataConnection } from 'peerjs'
import { openPeer } from '../api/peer'
import { peerChallenge } from '../api/public'
import { randomHex } from '../bytes'
import type { InstanceConnection } from '../instances'
import type { IceCache } from '../ice'
import { AUTO, declaredHosts, hidesIp, unknownHosts, type RelayBook } from '../relays'
import { LOCAL, type Local } from './limits'
import { core, type OfferGateCore } from './core_load'
import { TransportError, type Listener, type OfferGuard, type Transport } from './node'
import type { Pipe } from './session'
import { logError } from '../log'
import { time } from '../platform/time'

// The PeerJS side of P2P messaging: our own Peer on the instance's PeerServer (never the one P2P
// files use), configured only from the shared ICE seam. Every connection is a reliable binary
// data channel labeled `rcp1`, plus `rcp1b` for attachments (opened on demand, so file transfers
// never hold up chat); what crosses them is already encrypted.

export const LABEL = 'rcp1'
export const BULK_LABEL = 'rcp1b'
// The signaling message a bridge asks for a pipe with. PeerJS itself ignores the type.
export const PIPE_ASK = 'PIPE'
// limits.ts `transport`: a bulk sender waits once `lowMark` is queued in the data channel; a dial
// gives up after `dialMs`; offers held while the user decides about a relay host they don't know,
// in all and per peer, and the proofs of such offers checked a minute.
export type TransportLimits = Local['transport']

type Hooked = Peer & { _handleMessage?: (msg: unknown) => void }

type Offer = {
  type?: unknown
  src?: unknown
  payload?: { label?: unknown; metadata?: unknown }
}

const field = (meta: unknown, key: string): unknown =>
  typeof meta === 'object' && meta !== null ? (meta as Record<string, unknown>)[key] : undefined

// Without the hook every offer would be answered at once: then connections use relays only
// while the user wants to be asked, so no relay of theirs sees this side's address.
export const answerConfig = (
  hooked: boolean,
  book: RelayBook,
  local?: string
): RTCConfiguration => {
  const config = book.autoConfig(local)
  return hooked || !book.prefs.ask ? config : { ...config, iceTransportPolicy: 'relay' }
}

// An offer through relay hosts we don't know is answered only once the user allowed them, and
// asked about only for a signed device of someone we'd talk to (node.ts OfferGuard); anything
// else is dropped and the other side's dial times out.
export class OfferGate {
  private gate: OfferGateCore | null = null

  constructor(
    private book: RelayBook,
    private guard: () => OfferGuard | null,
    private now: () => number = () => time().now(),
    private limits: TransportLimits = LOCAL.transport,
    private local?: string
  ) {}

  offer(src: string, meta: unknown, answer: () => void) {
    const plan = this.book.resolve(AUTO, this.local)
    if (!plan.ok) return
    const declared = field(meta, 'relays')
    const ask =
      this.book.prefs.ask && !hidesIp(plan) && unknownHosts(declared, this.book.known()).length > 0
    if (!ask) return answer()
    const hosts = declaredHosts(declared)
    const guard = this.guard()
    if (hosts === null || !guard) return
    // A device transfer can use this adapter before P2P starts. Only authenticated
    // P2P offers need the gate.
    const gate = (this.gate ??= new (core().OfferGate)())
    if (!gate.check(this.now(), this.limits.checksPerMin)) return
    const who = guard.sender(src, field(meta, 'ask'), hosts)
    if (who === null || !gate.hold(who, this.limits.heldMax, this.limits.heldPerPeer)) return
    const done = () => gate.release(who)
    void this.book.consent(hosts, who).then(denied => {
      done()
      if (denied === null) answer()
    }, done)
  }
}

const channelOf = (conn: DataConnection) =>
  (conn as { dataChannel?: RTCDataChannel }).dataChannel ?? null

// PeerJS keeps its own queue in front of the channel.
const queuedIn = (conn: DataConnection) =>
  (channelOf(conn)?.bufferedAmount ?? 0) +
  ((conn as { bufferSize?: number }).bufferSize ?? 0) * 16384

const drainOf = (conn: DataConnection, lowMark: number) => () =>
  new Promise<void>(resolve => {
    const ch = channelOf(conn)
    if (!ch || queuedIn(conn) <= lowMark || ch.readyState !== 'open') return resolve()
    ch.bufferedAmountLowThreshold = lowMark
    const done = () => {
      poll()
      ch.removeEventListener('bufferedamountlow', check)
      ch.removeEventListener('close', done)
      resolve()
    }
    const check = () => {
      if (queuedIn(conn) <= lowMark || ch.readyState !== 'open') done()
    }
    // PeerJS's own queue drains on a timer, so the event alone isn't enough.
    const poll = time().every(50, check)
    ch.addEventListener('bufferedamountlow', check)
    ch.addEventListener('close', done)
  })

export const pipeOf = (conn: DataConnection, lowMark: number): Pipe => {
  const dataFns: ((d: Uint8Array) => void)[] = []
  const closeFns: (() => void)[] = []
  const channel = channelOf(conn)
  let closed = false
  const shut = () => {
    if (closed) return
    closed = true
    channel?.removeEventListener('error', close)
    for (const fn of closeFns) fn()
  }
  const close = () => {
    if (closed) return
    conn.close()
    shut()
  }
  conn.on('data', data => {
    if (closed) return
    if (data instanceof ArrayBuffer) dataFns.forEach(f => f(new Uint8Array(data)))
    else if (ArrayBuffer.isView(data))
      dataFns.forEach(f => f(new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice()))
  })
  // A raw channel can report a failed send asynchronously, after PeerJS has
  // returned success. PeerJS forwards close but does not forward that RTC error.
  channel?.addEventListener('error', close)
  conn.on('close', shut)
  conn.on('error', close)
  return {
    remote: conn.peer,
    ...(conn.label === BULK_LABEL ? { kind: 'bulk' as const } : {}),
    drain: drainOf(conn, lowMark),
    send: data => {
      // A channel can enter "closing" before PeerJS gets its close event. Once a
      // frame is lost, retire the entire encrypted session so it reconnects.
      if (closed || !conn.open || channelOf(conn)?.readyState !== 'open') {
        close()
        throw new Error('closed')
      }
      try {
        const sent = conn.send(data)
        if (sent) void sent.catch(close)
      } catch (error) {
        close()
        throw error
      }
    },
    onData: fn => void dataFns.push(fn),
    onClose: fn => void closeFns.push(fn),
    close,
  }
}

interface TransportOwner {
  conn: Pick<InstanceConnection, 'peer'>
  ice: Pick<IceCache, 'onChange'>
  relays: RelayBook
}

export class PeerTransport implements Transport {
  private peer: Peer | null = null
  private unwatch: (() => void)[] = []
  private offers: OfferGuard | null = null
  private limits: TransportLimits
  private gate: OfferGate
  private listenMs: number
  private asks: ((src: string, payload: unknown) => void) | null = null

  constructor(
    limits: Partial<TransportLimits> = {},
    // PeerJS's Peer; tests pass a stand-in.
    private peerClass: typeof Peer = Peer,
    // How long the PeerJS server may take to accept our id: `dialMs` unless given.
    listenMs: number | undefined,
    private owner: TransportOwner,
    private local?: string
  ) {
    this.limits = { ...LOCAL.transport, ...limits }
    this.listenMs = listenMs ?? this.limits.dialMs
    this.gate = new OfferGate(owner.relays, () => this.offers, undefined, this.limits, local)
  }

  guard(g: OfferGuard) {
    this.offers = g
  }

  // Hears a peer ask, through signaling, for a pipe to it (pipe.ts decides whom to answer).
  onPipeAsk(fn: (src: string, payload: unknown) => void) {
    this.asks = fn
  }

  async listen(
    id: string,
    onPipe: (pipe: Pipe) => void,
    onLost: () => void,
    prove?: (challenge: string) => string
  ): Promise<Listener> {
    // A fresh token each time, so an old registration never blocks the new one: the proof that
    // the id is ours when the signaling server hands out a challenge, else a random one.
    const challenge = prove ? await this.challenge() : null
    const ready = this.owner.relays.prepare(AUTO, this.local)
    if (ready) await ready
    return this.register(id, challenge && prove ? prove(challenge) : randomHex(8), onPipe, onLost)
  }

  // A join challenge from the signaling server, or null from one that hands out none.
  private async challenge(): Promise<string | null> {
    try {
      const res = await peerChallenge(this.owner.conn.peer(), this.listenMs).send()
      const text = res.ok ? (await res.text()).trim() : ''
      return /^\d{1,15}\.[0-9a-f]{32}$/.test(text) ? text : null
    } catch {
      return null
    }
  }

  private register(
    id: string,
    token: string,
    onPipe: (pipe: Pipe) => void,
    onLost: () => void
  ): Promise<Listener> {
    this.close()
    const Peer = this.peerClass
    return new Promise((resolve, reject) => {
      const peer = openPeer(Peer, id, this.owner.conn.peer(), {
        token,
        config: answerConfig(false, this.owner.relays, this.local),
      })
      this.peer = peer
      const hooked = this.hookOffers(peer)
      if (!hooked) logError('P2P offers cannot be checked: connecting through relays only')
      const refresh = () => {
        if (!peer.destroyed)
          peer.options.config = answerConfig(hooked, this.owner.relays, this.local)
      }
      refresh()
      this.unwatch = [this.owner.ice.onChange(refresh), this.owner.relays.onChange(refresh)]
      let opened = false
      const timer = time().after(this.listenMs, () => {
        this.close(peer)
        reject(new TransportError('timeout'))
      })
      peer.on('open', () => {
        opened = true
        timer?.()
        resolve({ close: () => this.close(peer) })
      })
      peer.on('connection', conn => {
        if ((conn.label !== LABEL && conn.label !== BULK_LABEL) || conn.serialization !== 'raw')
          return conn.close()
        conn.on('open', () => onPipe(pipeOf(conn, this.limits.lowMark)))
      })
      peer.on('disconnected', () => {
        if (peer.destroyed || this.peer !== peer) return
        // The signaling socket dropped; sessions already up keep running.
        try {
          peer.reconnect()
        } catch {
          this.close(peer)
          onLost()
        }
      })
      peer.on('error', err => {
        const type = (err as { type?: string }).type
        if (type === 'peer-unavailable') return
        if (!opened) {
          timer?.()
          this.close(peer)
          reject(
            new TransportError(
              type === 'unavailable-id'
                ? 'unavailable-id'
                : type === 'browser-incompatible'
                  ? 'unsupported'
                  : 'network'
            )
          )
        } else if (
          type === 'unavailable-id' ||
          type === 'server-error' ||
          type === 'network' ||
          type === 'socket-error' ||
          type === 'socket-closed'
        ) {
          // The node registers again after a while.
          this.close(peer)
          onLost()
        }
      })
    })
  }

  // A connection through relay hosts we don't know waits for the user's answer (OfferGate),
  // as P2P files do. False when PeerJS has no method to hook.
  private hookOffers(peer: Peer) {
    const p = peer as Hooked
    const handle = p._handleMessage
    if (typeof handle !== 'function') return false
    p._handleMessage = (msg: unknown) => {
      const m = msg as Offer | null
      if (m?.type === PIPE_ASK) return void this.asks?.(String(m.src), m.payload)
      const label = m?.payload?.label
      if (m?.type !== 'OFFER' || (label !== LABEL && label !== BULK_LABEL))
        return handle.call(peer, msg)
      this.gate.offer(String(m.src), m.payload?.metadata, () => {
        if (!peer.destroyed) handle.call(peer, msg)
      })
    }
    return true
  }

  dial(from: string, to: string, kind?: 'bulk'): Promise<Pipe> {
    const peer = this.peer
    if (!peer || peer.destroyed) return Promise.reject(new TransportError('network'))
    const plan = this.owner.relays.resolve(AUTO, this.local)
    if (!plan.ok) return Promise.reject(new TransportError('network'))
    const relays = plan.declared
    const ask = relays.length ? this.offers?.vouch(from, to, relays) : null
    const conn = peer.connect(to, {
      label: kind === 'bulk' ? BULK_LABEL : LABEL,
      reliable: true,
      serialization: 'raw',
      metadata: { relays, ...(ask ? { ask } : {}) },
    })
    return new Promise((resolve, reject) => {
      let done = false
      const finish = (err: TransportError | null) => {
        if (done) return
        done = true
        timer?.()
        peer.off('error', onError)
        if (err) {
          conn.close()
          reject(err)
        } else resolve(pipeOf(conn, this.limits.lowMark))
      }
      const onError = (err: { type?: string; message?: string }) => {
        if (err.type === 'peer-unavailable' && String(err.message).endsWith(to))
          finish(new TransportError('peer-unavailable'))
      }
      const timer = time().after(this.limits.dialMs, () => finish(new TransportError('timeout')))
      peer.on('error', onError)
      conn.on('open', () => finish(null))
      conn.on('close', () => finish(new TransportError('peer-unavailable')))
      conn.on('error', () => finish(new TransportError('network')))
    })
  }

  close(which: Peer | null = this.peer) {
    if (!which) return
    if (which === this.peer) {
      this.peer = null
      for (const u of this.unwatch) u()
      this.unwatch = []
    }
    if (!which.destroyed) which.destroy()
  }
}
