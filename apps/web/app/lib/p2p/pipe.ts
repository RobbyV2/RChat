import { isRecord } from '../bytes'
import { answer, core } from './core_load'
import { time } from '../platform/time'
import { TransportError, type Listener, type OfferGuard, type Transport } from './node'
import type { Pipe } from './session'

// P2P connections that go through the instance in place of a data channel: a WebSocket to the
// instance's pipe relay, which passes the frames on to its widget bridge. What crosses it is
// already encrypted end to end, like every P2P connection.

// What a pipe needs of a WebSocket.
export interface PipeSocket {
  binaryType: string
  readonly readyState: number
  readonly bufferedAmount: number
  send: (data: Uint8Array<ArrayBuffer>) => void
  close: () => void
  onopen: ((ev: unknown) => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onclose: ((ev: unknown) => void) | null
  onerror: ((ev: unknown) => void) | null
}

// Opens the socket of a pipe; `query` says who opens it and to whom.
export type OpenPipe = (query: string) => PipeSocket

const OPEN = 1

export interface PipeLimits {
  dialMs: number
  lowMark: number
}

// The request a bridge sends through signaling for a pipe to it: its number, and `bulk` for one
// that carries files. Null for anything else.
export const pipeAsk = (payload: unknown): { n: number; kind?: 'bulk' } | null => {
  if (!isRecord(payload) || typeof payload.n !== 'number') return null
  const ask = core().pipeAsk(
    JSON.stringify({ n: payload.n, kind: payload.kind === 'bulk' ? 'bulk' : undefined })
  )
  return ask === undefined ? null : answer(ask)
}

export const pipeQuery = (o: { id: string; to: string; kind?: 'bulk'; answer?: number }) => {
  const q = new URLSearchParams({ id: o.id, to: o.to })
  if (o.kind) q.set('kind', o.kind)
  if (o.answer !== undefined) q.set('answer', String(o.answer))
  return q.toString()
}

const bytesOf = (data: unknown): Uint8Array | null =>
  data instanceof ArrayBuffer
    ? new Uint8Array(data)
    : ArrayBuffer.isView(data)
      ? new Uint8Array(data.buffer, data.byteOffset, data.byteLength).slice()
      : null

// The pipe over a socket that is open.
const socketPipe = (
  ws: PipeSocket,
  remote: string,
  kind: 'bulk' | undefined,
  lowMark: number
): Pipe => {
  const dataFns: ((d: Uint8Array) => void)[] = []
  const closeFns: (() => void)[] = []
  let closed = false
  const shut = () => {
    if (closed) return
    closed = true
    for (const fn of closeFns) fn()
  }
  ws.onmessage = ev => {
    const data = closed ? null : bytesOf(ev.data)
    if (data) for (const fn of dataFns) fn(data)
  }
  ws.onclose = shut
  ws.onerror = shut
  return {
    remote,
    ...(kind ? { kind } : {}),
    drain: () =>
      new Promise<void>(resolve => {
        if (closed || ws.bufferedAmount <= lowMark) return resolve()
        const stop = time().every(50, () => {
          if (!closed && ws.readyState === OPEN && ws.bufferedAmount > lowMark) return
          stop()
          resolve()
        })
      }),
    send: data => {
      if (closed || ws.readyState !== OPEN) throw new Error('closed')
      ws.send(new Uint8Array(data))
    },
    onData: fn => void dataFns.push(fn),
    onClose: fn => void closeFns.push(fn),
    close: () => {
      ws.close()
      shut()
    },
  }
}

// Dials the instance's bridge through the pipe relay.
export class PipeDialer {
  constructor(
    private open: OpenPipe,
    readonly limits: PipeLimits
  ) {}

  dial(from: string, to: string, kind?: 'bulk', answer?: number): Promise<Pipe> {
    return new Promise((resolve, reject) => {
      let ws: PipeSocket
      try {
        ws = this.open(pipeQuery({ id: from, to, kind, answer }))
      } catch {
        return reject(new TransportError('network'))
      }
      ws.binaryType = 'arraybuffer'
      let done = false
      const finish = (err: TransportError | null) => {
        if (done) return
        done = true
        timer()
        if (err) {
          ws.onopen = ws.onclose = ws.onerror = null
          ws.close()
          reject(err)
        } else resolve(socketPipe(ws, to, kind, this.limits.lowMark))
      }
      const timer = time().after(this.limits.dialMs, () => finish(new TransportError('timeout')))
      ws.onopen = () => finish(null)
      ws.onclose = () => finish(new TransportError('peer-unavailable'))
      ws.onerror = () => finish(new TransportError('peer-unavailable'))
    })
  }
}

// A transport that hears a bridge ask for a pipe (transport.ts hears it on signaling).
export interface AskedTransport extends Transport {
  onPipeAsk?: (fn: (src: string, payload: unknown) => void) => void
}

// One transport over two: the peers `bridges` names are reached through pipes, in both
// directions, and everyone else through `inner`. A request for a pipe from anyone else is
// ignored.
export class PipedTransport implements Transport {
  constructor(
    readonly inner: AskedTransport,
    readonly pipes: PipeDialer,
    private bridges: () => ReadonlySet<string>
  ) {}

  listen(
    id: string,
    onPipe: (pipe: Pipe) => void,
    onLost: () => void,
    prove?: (challenge: string) => string
  ): Promise<Listener> {
    this.inner.onPipeAsk?.((src, payload) => {
      const ask = pipeAsk(payload)
      if (!ask || !this.bridges().has(src)) return
      void this.pipes.dial(id, src, ask.kind, ask.n).then(onPipe, () => {})
    })
    return this.inner.listen(id, onPipe, onLost, prove)
  }

  dial(from: string, to: string, kind?: 'bulk'): Promise<Pipe> {
    return this.bridges().has(to)
      ? this.pipes.dial(from, to, kind)
      : this.inner.dial(from, to, kind)
  }

  guard(g: OfferGuard) {
    this.inner.guard?.(g)
  }
}

export const withPipes = (
  inner: AskedTransport,
  pipes: PipeDialer,
  bridges: () => ReadonlySet<string>
): Transport => new PipedTransport(inner, pipes, bridges)
