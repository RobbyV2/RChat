import type { LinkSocket, RoomFact } from '../p2p/bridge/link'
import type { Transport } from '../p2p/node'
import { PipeDialer, withPipes, type AskedTransport, type PipeSocket } from '../p2p/pipe'

// The instance's side of a bridge for tests: the link of one bridge and the pipes of member
// devices, relayed in memory the way the server relays them.

type Handler = ((ev: never) => void) | null

class End {
  binaryType = 'arraybuffer'
  readyState = 0
  bufferedAmount = 0
  onopen: Handler = null
  onmessage: Handler = null
  onclose: Handler = null
  onerror: Handler = null
  peer: End | null = null
  heard: ((data: string | Uint8Array) => void) | null = null
  gone: (() => void) | null = null

  open() {
    queueMicrotask(() => {
      if (this.readyState !== 0) return
      this.readyState = 1
      ;(this.onopen as ((ev: unknown) => void) | null)?.({})
    })
  }

  send(data: string | Uint8Array) {
    if (this.readyState !== 1) throw new Error('closed')
    const copy = typeof data === 'string' ? data : data.slice()
    queueMicrotask(() => this.heard?.(copy))
  }

  // Delivers to whoever holds this end.
  give(data: string | Uint8Array) {
    queueMicrotask(() => {
      if (this.readyState !== 1) return
      const out = typeof data === 'string' ? data : data.slice().buffer
      ;(this.onmessage as ((ev: { data: unknown }) => void) | null)?.({ data: out })
    })
  }

  // The far side closed it.
  drop() {
    if (this.readyState === 3) return
    this.readyState = 3
    queueMicrotask(() => (this.onclose as ((ev: unknown) => void) | null)?.({}))
  }

  close() {
    if (this.readyState === 3) return
    this.readyState = 3
    this.gone?.()
  }
}

export class FakeRelay {
  hello: { ik: string; peer: string } | null = null
  rooms: RoomFact[] | null = null
  // Every text frame the bridge sent, parsed.
  said: Record<string, unknown>[] = []
  config = { on: true, servers_max: 5 }
  private link: End | null = null
  private pipes = new Map<number, End>()
  private nextPipe = 1
  private nextCall = 1
  private calls = new Map<number, (reply: Record<string, unknown>) => void>()
  private asks = new Map<string, (src: string, payload: unknown) => void>()
  private answers = new Map<number, (data: unknown) => void>()
  // What the bridge sent for visitors on its own.
  pushed: Record<string, unknown>[] = []

  // The bridge's side of its link.
  open = (): LinkSocket => {
    const end = new End()
    this.link?.drop()
    this.link = end
    this.hello = null
    end.heard = data => {
      if (this.link !== end) return
      if (typeof data === 'string') this.fromBridge(JSON.parse(data) as Record<string, unknown>)
      else {
        const id = new DataView(data.buffer, data.byteOffset, 4).getUint32(0)
        this.pipes.get(id)?.give(data.slice(4))
      }
    }
    end.gone = () => {
      if (this.link === end) this.link = null
      for (const [id, p] of [...this.pipes]) {
        this.pipes.delete(id)
        p.drop()
      }
    }
    end.open()
    queueMicrotask(() => this.tell({ op: 'config', ...this.config }))
    return end as unknown as LinkSocket
  }

  tell(msg: Record<string, unknown>) {
    this.link?.give(JSON.stringify(msg))
  }

  setConfig(config: { on: boolean; servers_max: number }) {
    this.config = config
    this.tell({ op: 'config', ...config })
  }

  private fromBridge(msg: Record<string, unknown>) {
    this.said.push(msg)
    if (msg.op === 'hello') this.hello = { ik: String(msg.ik), peer: String(msg.peer) }
    else if (msg.op === 'rooms') this.rooms = msg.rooms as RoomFact[]
    else if (msg.op === 'reply') {
      const n = msg.n as number
      this.calls.get(n)?.(msg)
      this.calls.delete(n)
    } else if (msg.op === 'answer') {
      const n = msg.n as number
      this.answers.get(n)?.(msg.ok === true ? msg.data : null)
      this.answers.delete(n)
    } else if (msg.op === 'content') this.pushed.push(msg)
    else if (msg.op === 'dial') {
      const ask = this.asks.get(String(msg.to))
      if (!ask || !this.hello) return this.tell({ op: 'dialed', n: msg.n, ok: false })
      ask(this.hello.peer, { n: msg.n, ...(msg.kind ? { kind: msg.kind } : {}) })
    } else if (msg.op === 'close') {
      const p = this.pipes.get(msg.pipe as number)
      this.pipes.delete(msg.pipe as number)
      p?.drop()
    }
  }

  // Asks the bridge to join with `code`.
  join(code: string) {
    return new Promise<Record<string, unknown>>(resolve => {
      const n = this.nextCall++
      this.calls.set(n, resolve)
      this.tell({ op: 'join', n, code })
    })
  }

  // Asks the bridge what visitors see of a room; null when it shows nothing.
  ask(
    what: 'view' | 'page' | 'frame' | 'frame_page' | 'frame_forum' | 'post' | 'voice',
    room: string,
    more: {
      ch?: string
      before?: string
      frame?: string
      post?: string
      body?: string
      g?: string
      hushed?: boolean
    } = {}
  ) {
    return new Promise<unknown>(resolve => {
      const n = this.nextCall++
      this.answers.set(n, resolve)
      this.tell({ op: 'ask', n, what, room, ...more })
    })
  }

  // A member device's pipe socket.
  pipe = (query: string): PipeSocket => {
    const q = new URLSearchParams(query)
    const end = new End()
    if (!this.link || !this.hello || q.get('to') !== this.hello.peer) {
      queueMicrotask(() => end.drop())
      return end as unknown as PipeSocket
    }
    const id = this.nextPipe++
    this.pipes.set(id, end)
    end.heard = data => {
      if (typeof data === 'string' || this.pipes.get(id) !== end) return
      const out = new Uint8Array(4 + data.length)
      new DataView(out.buffer).setUint32(0, id)
      out.set(data, 4)
      this.link?.give(out)
    }
    end.gone = () => {
      if (this.pipes.get(id) !== end) return
      this.pipes.delete(id)
      this.tell({ op: 'close', pipe: id })
    }
    const answer = q.get('answer')
    this.tell({
      op: 'open',
      pipe: id,
      src: q.get('id'),
      ...(q.get('kind') === 'bulk' ? { kind: 'bulk' } : {}),
      ...(answer === null ? {} : { answer: Number(answer) }),
    })
    end.open()
    return end as unknown as PipeSocket
  }

  // A member device's transport: the bridge through pipes, everyone else through `inner`. The
  // bridge's requests for a pipe reach it as they would through signaling.
  member(inner: Transport): Transport {
    let ask: ((src: string, payload: unknown) => void) | null = null
    const asked: AskedTransport = {
      listen: async (id, onPipe, onLost) => {
        if (ask) this.asks.set(id, ask)
        const listener = await inner.listen(id, onPipe, onLost)
        return {
          close: () => {
            this.asks.delete(id)
            listener.close()
          },
        }
      },
      dial: inner.dial,
      onPipeAsk: fn => {
        ask = fn
      },
    }
    return withPipes(
      asked,
      new PipeDialer(this.pipe, { dialMs: 15_000, lowMark: 256 * 1024 }),
      () => new Set(this.hello ? [this.hello.peer] : [])
    )
  }
}
