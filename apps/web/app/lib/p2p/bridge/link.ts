import {
  anything,
  arr,
  bool,
  choice,
  int,
  obj,
  opt,
  parseJson,
  str,
  tagged,
  type Infer,
} from '../../schema'
import type { Clock, Pipe } from '../session'
import { TransportError, type Transport } from '../node'
import type { FrameLink } from '../room_frames'
import { CONTROL_PIPE, decodeControl, encodeControl } from './protobuf'

// The bridge's one connection to the server of its instance: what the instance allows, requests
// to join and leave rooms, the rooms the bridge is published in, and the pipes of member devices,
// which the server relays without reading. Every frame the server sends is parsed here once;
// unknown ops and fields are ignored.

// What the link needs of a WebSocket.
export interface LinkSocket {
  binaryType: string
  send: (data: string | Uint8Array<ArrayBuffer>) => void
  close: () => void
  onopen: ((ev: unknown) => void) | null
  onmessage: ((ev: { data: unknown }) => void) | null
  onclose: ((ev: unknown) => void) | null
  onerror: ((ev: unknown) => void) | null
}

const FROM_SERVER = tagged('op', {
  config: obj({ on: bool, servers_max: int({ min: 0 }) }),
  join: obj({ n: int({ min: 0 }), code: str({ max: 8192 }) }),
  leave: obj({ room: str({ max: 128 }) }),
  open: obj({
    pipe: int({ min: 0 }),
    src: str({ min: 1, max: 128 }),
    kind: opt(choice('bulk')),
    answer: opt(int({ min: 0 })),
  }),
  close: obj({ pipe: int({ min: 0 }) }),
  dialed: obj({ n: int({ min: 0 }), ok: bool }),
  ask: obj({
    n: int({ min: 0 }),
    what: str({ max: 32 }),
    room: str({ max: 128 }),
    ch: opt(str({ max: 128 })),
    before: opt(str({ max: 256 })),
    frame: opt(str({ max: 64 })),
    post: opt(str({ min: 1, max: 128 })),
    body: opt(str({ max: 16_384 })),
    reply: opt(str({ max: 128 })),
    g: opt(str({ max: 16 })),
    hushed: opt(bool),
  }),
  vleave: obj({ room: str({ max: 128 }), g: str({ max: 16 }) }),
  vhush: obj({ room: str({ max: 128 }), g: str({ max: 16 }), on: bool }),
  vrtc: obj({
    room: str({ max: 128 }),
    g: str({ max: 16 }),
    to: str({ max: 128 }),
    payload: anything,
  }),
  framed: obj({
    room: str({ max: 128 }),
    frames: arr(
      obj({
        frame: str({ min: 1, max: 64 }),
        id: str({ min: 1, max: 64 }),
        key: opt(str({ max: 128 })),
      }),
      { max: 50 }
    ),
  }),
})

type FromServer = Infer<typeof FROM_SERVER>

export interface BridgeConfig {
  // Whether the instance serves rooms through the bridge now.
  on: boolean
  // The most rooms it may be in.
  serversMax: number
}

// A room the bridge is published in, as the instance keeps it.
export interface RoomFact {
  room: string
  name: string
  read: boolean
  chat: boolean
  voice: boolean
}

export type JoinReply = { ok: true; room: string; name: string } | { ok: false; why: string }

export interface LinkDeps {
  open: () => LinkSocket
  clock: Clock
  // How long a dial waits for the member, and how long the link waits before it connects again.
  dialMs: number
  retryMs: number
  onConfig: (config: BridgeConfig) => void
  onJoin: (code: string) => Promise<JoinReply>
  // The answer to a join left for the server.
  onReplied: (reply: JoinReply) => void
  onLeave: (room: string) => void
  // The link is up: say who we are and where we are published.
  onUp: () => void
  // What the instance asks about a room for a visitor; null when there is nothing to show.
  onAsk?: (ask: LinkAsk) => Promise<unknown>
  // The ids and read keys the instance keeps for a room's frames.
  onFramed?: (room: string, frames: FrameLink[]) => void
  // A guest in voice: it left, its instance muted or unmuted its address, or it negotiates with
  // a participant of its channel.
  onVoice?: {
    leave: (room: string, g: string) => void
    hush: (room: string, g: string, on: boolean) => void
    rtc: (room: string, g: string, to: string, payload: unknown) => void
  }
}

// Someone in a voice channel with guests, as the guests' instance is told: a member by their
// identity and name in the room, or a guest by its voice name. `silenced`: nobody plays their
// audio.
export interface VoiceSeatFact {
  id: string
  name: string
  guest?: true
  muted?: true
  deafened?: true
  silenced?: true
}

// A question of the instance about a published room: how visitors see it (`view`), or a page of
// a channel's messages (`page`).
export interface LinkAsk {
  what: string
  room: string
  ch?: string
  before?: string
  frame?: string
  post?: string
  // A guest's text (`post`): the text, the message it answers and the guest's id.
  body?: string
  reply?: string
  g?: string
  // A guest joining voice (`voice`) from an address its instance muted for everyone.
  hushed?: boolean
}

interface Open {
  remote: string
  dataFns: ((d: Uint8Array) => void)[]
  closeFns: (() => void)[]
  closed: boolean
}

const facts = arr(obj({ room: str(), name: str(), read: bool, chat: bool, voice: bool }))

export class BridgeLink {
  private ws: LinkSocket | null = null
  private up = false
  private protobuf = false
  private stopped = false
  private retry: unknown = null
  private pipes = new Map<number, Open>()
  private dials = new Map<
    number,
    { to: string; resolve: (p: Pipe) => void; reject: (e: Error) => void; timer: unknown }
  >()
  private nextDial = 1
  // The instance serves rooms through the bridge: off, no pipe opens in either direction.
  private serving = false
  private listener: { onPipe: (p: Pipe) => void; onLost: () => void } | null = null

  constructor(private deps: LinkDeps) {}

  start() {
    this.stopped = false
    this.connect()
  }

  stop() {
    this.stopped = true
    this.deps.clock.clear(this.retry)
    this.retry = null
    this.ws?.close()
    this.down()
  }

  private connect() {
    if (this.stopped || this.ws) return
    let ws: LinkSocket
    try {
      ws = this.deps.open()
    } catch {
      return this.again()
    }
    this.ws = ws
    ws.binaryType = 'arraybuffer'
    ws.onmessage = ev => {
      if (this.ws !== ws) return
      if (typeof ev.data === 'string') this.heard(ev.data)
      else if (ev.data instanceof ArrayBuffer) this.frame(new Uint8Array(ev.data))
      else if (ArrayBuffer.isView(ev.data))
        this.frame(new Uint8Array(ev.data.buffer, ev.data.byteOffset, ev.data.byteLength))
    }
    const gone = () => {
      if (this.ws !== ws) return
      this.down()
      this.again()
    }
    ws.onclose = gone
    ws.onerror = gone
  }

  private again() {
    if (this.stopped || this.retry !== null) return
    this.retry = this.deps.clock.set(() => {
      this.retry = null
      this.connect()
    }, this.deps.retryMs)
  }

  // The link is gone: every pipe over it closed, and every dial failed.
  private down() {
    this.ws = null
    this.up = false
    this.protobuf = false
    for (const id of [...this.pipes.keys()]) this.shut(id)
    for (const [n, d] of [...this.dials]) {
      this.dials.delete(n)
      this.deps.clock.clear(d.timer)
      d.reject(new TransportError('network'))
    }
  }

  private say(msg: Record<string, unknown>) {
    if (!this.up || !this.ws) return false
    try {
      this.ws.send((this.protobuf ? encodeControl(msg) : null) ?? JSON.stringify(msg))
      return true
    } catch {
      return false
    }
  }

  // Follows the instance's switch. Turning off closes every pipe.
  serve(on: boolean) {
    this.serving = on
    if (on) return
    for (const id of [...this.pipes.keys()]) {
      this.say({ op: 'close', pipe: id })
      this.shut(id)
    }
  }

  // Who we are: our identity and the peer id members reach us under.
  hello(ik: string, peer: string) {
    this.say({ op: 'hello', ik, peer })
  }

  // The rooms we are published in, all of them.
  rooms(rooms: RoomFact[]) {
    const read = facts.parse(rooms)
    if (read.ok) this.say({ op: 'rooms', rooms: read.value })
  }

  // The frames a room we are published in has, all of them.
  frames(room: string, frames: readonly Record<string, unknown>[]) {
    this.say({ op: 'frames', room, frames })
  }

  // The guests of a room whose text its moderators paused, until when (Unix seconds).
  paused(room: string, guests: readonly { g: string; until: number }[]) {
    this.say({ op: 'paused', room, guests })
  }

  // Who is in a voice channel where guests are.
  voiceState(room: string, ch: string, users: readonly VoiceSeatFact[]) {
    if (this.serving) this.say({ op: 'vstate', room, ch, users })
  }

  // A participant's negotiation step for a guest.
  voiceRtc(room: string, g: string, from: string, payload: unknown) {
    if (this.serving) this.say({ op: 'vrtc', room, g, from, payload })
  }

  // A guest's seat in voice ended here.
  voiceOut(room: string, g: string) {
    this.say({ op: 'vout', room, g })
  }

  // The guests of a room kept out of voice or muted there, until when (Unix seconds).
  voiced(room: string, guests: readonly { g: string; out?: number; muted?: number }[]) {
    this.say({ op: 'voiced', room, guests })
  }

  // Something visitors of a room are told: a message that arrived, or that a channel changed.
  // Nothing while the instance does not serve.
  pushed(ev: Record<string, unknown>) {
    if (this.serving) this.say({ op: 'content', ...ev })
  }

  private heard(data: string | Uint8Array) {
    const read =
      typeof data === 'string'
        ? parseJson(data, FROM_SERVER)
        : FROM_SERVER.parse(decodeControl(data))
    if (!read.ok) return
    const msg: FromServer = read.value
    // Bun does not expose upgrade response headers. The server always
    // sends its config first, so the hello uses the selected encoding.
    if (!this.up) {
      if (msg.op !== 'config') return
      this.protobuf = typeof data !== 'string'
      this.up = true
      this.deps.onUp()
    }
    switch (msg.op) {
      case 'config':
        return this.deps.onConfig({ on: msg.on, serversMax: msg.servers_max })
      case 'join': {
        const { n } = msg
        return void this.deps
          .onJoin(msg.code)
          .catch((): JoinReply => ({ ok: false, why: 'refused' }))
          .then(reply => {
            this.say({ op: 'reply', n, ...reply })
            this.deps.onReplied(reply)
          })
      }
      case 'leave':
        return this.deps.onLeave(msg.room)
      case 'ask': {
        const { n, what, room, ch, before, frame, post, body, reply, g, hushed } = msg
        const asked = this.serving && this.deps.onAsk ? this.deps.onAsk : null
        return void (
          asked
            ? asked({ what, room, ch, before, frame, post, body, reply, g, hushed })
            : Promise.resolve(null)
        )
          .catch(() => null)
          .then(data => {
            this.say(
              data == null ? { op: 'answer', n, ok: false } : { op: 'answer', n, ok: true, data }
            )
          })
      }
      case 'framed':
        return this.deps.onFramed?.(msg.room, msg.frames)
      case 'vleave':
        return this.deps.onVoice?.leave(msg.room, msg.g)
      case 'vhush':
        return this.deps.onVoice?.hush(msg.room, msg.g, msg.on)
      case 'vrtc':
        if (this.serving) this.deps.onVoice?.rtc(msg.room, msg.g, msg.to, msg.payload)
        return
      case 'open':
        return this.opened(msg.pipe, msg.src, msg.kind, msg.answer)
      case 'close':
        return this.shut(msg.pipe)
      case 'dialed': {
        const d = this.dials.get(msg.n)
        if (!d || msg.ok) return
        this.dials.delete(msg.n)
        this.deps.clock.clear(d.timer)
        return d.reject(new TransportError('peer-unavailable'))
      }
    }
  }

  private frame(data: Uint8Array) {
    if (data.length < 4) return
    const id = new DataView(data.buffer, data.byteOffset, 4).getUint32(0)
    if (id === CONTROL_PIPE && (this.protobuf || !this.up)) return this.heard(data)
    const p = this.pipes.get(id)
    if (!p || p.closed) return
    const body = data.slice(4)
    for (const fn of p.dataFns) fn(body)
  }

  private shut(id: number) {
    const p = this.pipes.get(id)
    if (!p) return
    this.pipes.delete(id)
    if (p.closed) return
    p.closed = true
    for (const fn of p.closeFns) fn()
  }

  private opened(id: number, src: string, kind: 'bulk' | undefined, answer: number | undefined) {
    if (this.protobuf && id === CONTROL_PIPE) return
    if (this.pipes.has(id)) return
    if (!this.serving) return void this.say({ op: 'close', pipe: id })
    const state: Open = { remote: src, dataFns: [], closeFns: [], closed: false }
    this.pipes.set(id, state)
    const pipe: Pipe = {
      remote: src,
      ...(kind ? { kind } : {}),
      send: data => {
        if (state.closed || !this.ws) throw new Error('closed')
        const out = new Uint8Array(4 + data.length)
        new DataView(out.buffer).setUint32(0, id)
        out.set(data, 4)
        this.ws.send(out)
      },
      onData: fn => void state.dataFns.push(fn),
      onClose: fn => void state.closeFns.push(fn),
      close: () => {
        if (state.closed) return
        this.say({ op: 'close', pipe: id })
        this.shut(id)
      },
    }
    const dial = answer === undefined ? undefined : this.dials.get(answer)
    if (dial && dial.to === src) {
      this.dials.delete(answer as number)
      this.deps.clock.clear(dial.timer)
      return dial.resolve(pipe)
    }
    // An answer to a dial we gave up on, or to none: nobody waits for it.
    if (answer !== undefined || !this.listener) return pipe.close()
    this.listener.onPipe(pipe)
  }

  // The bridge's transport: members reach it through the server's pipe relay, and it reaches a
  // member by asking the server to signal that member's device, which then opens a pipe.
  transport(): Transport {
    return {
      listen: async (_id, onPipe, onLost) => {
        const mine = { onPipe, onLost }
        this.listener = mine
        return {
          close: () => {
            if (this.listener === mine) this.listener = null
          },
        }
      },
      dial: (_from, to, kind) =>
        new Promise<Pipe>((resolve, reject) => {
          const n = this.nextDial++
          if (!this.serving) return reject(new TransportError('network'))
          if (!this.say({ op: 'dial', n, to, ...(kind ? { kind } : {}) }))
            return reject(new TransportError('network'))
          const timer = this.deps.clock.set(() => {
            if (!this.dials.delete(n)) return
            reject(new TransportError('timeout'))
          }, this.deps.dialMs)
          this.dials.set(n, { to, resolve, reject, timer })
        }),
    }
  }
}
