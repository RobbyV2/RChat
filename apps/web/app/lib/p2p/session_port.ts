import type { Message } from './frames'
import type { Remote, Version } from './handshake'
import { LocalSession, type CloseReason, type SessionOpts } from './session'
import type { Strike } from './strike'

// A private port per link, owned by the tab running the identity. No frames or
// device keys pass over the BroadcastChannel used by reader tabs.
export interface SessionJob {
  sessionPort: MessagePort
  base: string
  compiled?: WebAssembly.Module
}

interface Frames {
  op: 'frames'
  batch: Uint8Array<ArrayBuffer>[]
}

export type Request =
  | Frames
  | { op: 'open'; remote: string; config: Pick<SessionOpts, 'role' | 'me' | 'limits' | 'version'> }
  | { op: 'on'; type: string }
  | { op: 'start'; handlers: string[] }
  | { op: 'admit'; hello: Message | null }
  | { op: 'handled'; accepted: boolean }
  | { op: 'send'; id: number; bytes: Uint8Array<ArrayBuffer> }
  | { op: 'alive' | 'rekey'; id: number }
  | { op: 'bulk'; id: number; epoch: number; ms?: number }
  | { op: 'strike'; why: Strike; n: number }
  | { op: 'close'; reason: CloseReason }
  | { op: 'remote' }

export type Reply =
  | Frames
  | { op: 'admit'; remote: Remote; version: Version }
  | { op: 'open'; openedAt: number }
  | { op: 'ready' }
  | { op: 'deliver'; msg: Message }
  | { op: 'done'; id: number; ok: boolean }
  | { op: 'bulk'; id: number; keys: Awaited<ReturnType<LocalSession['waitBulkKeys']>> }
  | { op: 'credit'; cost: number }
  | { op: 'epoch'; epoch: number }
  | { op: 'struck'; why: Strike; strikes: number }
  | { op: 'closed'; reason: CloseReason; answered: boolean }
  | { op: 'lost' }

// Transfer complete wire buffers in a batch. Control messages flush first so
// they can never pass an earlier frame (especially a goodbye).
export function linkWriter<T extends Request | Reply>(port: MessagePort) {
  let batch: Uint8Array<ArrayBuffer>[] = []
  const flush = () => {
    if (!batch.length) return
    const frames = batch
    batch = []
    port.postMessage({ op: 'frames', batch: frames } satisfies Frames, [
      ...new Set(frames.map(f => f.buffer)),
    ])
  }
  return {
    frame(frame: Uint8Array) {
      if (!batch.length) queueMicrotask(flush)
      const buffer = frame.buffer
      batch.push(
        buffer instanceof ArrayBuffer && buffer.byteLength === frame.byteLength
          ? new Uint8Array(buffer)
          : frame.slice()
      )
    },
    post(message: Exclude<T, Frames>, transfers: Transferable[] = []) {
      flush()
      port.postMessage(message, transfers)
    },
  }
}

// Worker side. The session awaits admission and each node handler in receive
// order. Sending and heartbeats keep running while a handler awaits storage.
export function serveSession(port: MessagePort) {
  const { post, frame } = linkWriter<Reply>(port)
  let session: LocalSession
  let data: (frame: Uint8Array) => void
  let remoteClosed: () => void
  let admit: (hello: Message | null) => void
  let handled: (accepted: boolean) => void
  const deliver = (msg: Message) =>
    new Promise<boolean>(resolve => {
      handled = resolve
      post({ op: 'deliver', msg })
    })
  const open = ({ config, remote }: Extract<Request, { op: 'open' }>) => {
    let hello: Message
    session = new LocalSession(
      {
        ...config,
        pipe: {
          remote,
          onData: fn => {
            data = fn
          },
          onClose: fn => {
            remoteClosed = fn
          },
          send: frame,
          // The page releases the transport only after the queued sends below.
          close: () => {},
        },
        admit: (peer, version) =>
          new Promise<boolean>(resolve => {
            admit = message => {
              if (message) hello = message
              resolve(!!message)
            }
            post({ op: 'admit', remote: peer, version })
          }),
        hello: () => hello,
        onHello: deliver,
      },
      {
        consumed: cost => post({ op: 'credit', cost }),
        epoch: epoch => post({ op: 'epoch', epoch }),
        struck: (why, strikes) => post({ op: 'struck', why, strikes }),
        drained: reason => {
          post({ op: 'closed', reason, answered: session.answered })
          port.close()
        },
      }
    )
    session.onOpen(s => post({ op: 'open', openedAt: s.openedAt }))
    session.onReady(() => post({ op: 'ready' }))
  }
  const register = (type: string) => {
    session.on(type, async msg => {
      await deliver(msg)
    })
  }
  const done = (id: number, result: Promise<boolean | void>) => {
    void result.then(
      ok => post({ op: 'done', id, ok: ok !== false }),
      () => post({ op: 'done', id, ok: false })
    )
  }
  port.onmessage = ({ data: m }: MessageEvent<Request>) => {
    switch (m.op) {
      case 'open':
        return open(m)
      case 'on':
        return register(m.type)
      case 'start':
        for (const type of m.handlers) register(type)
        return session.start()
      case 'admit':
        return admit(m.hello)
      case 'handled':
        return handled(m.accepted)
      case 'frames':
        for (const f of m.batch) data(f)
        return
      case 'send':
        return done(m.id, session.sendEncoded(m.bytes))
      case 'alive':
        return done(m.id, session.alive())
      case 'rekey':
        return done(m.id, session.rekey())
      case 'bulk':
        void session.waitBulkKeys(m.epoch, m.ms).then(keys => {
          post({ op: 'bulk', id: m.id, keys }, keys ? [keys.send.buffer, keys.recv.buffer] : [])
        })
        return
      case 'strike':
        return session.strike(m.why, m.n)
      case 'close':
        return session.close(m.reason)
      case 'remote':
        return remoteClosed()
    }
  }
}
