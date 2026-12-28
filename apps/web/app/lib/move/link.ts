// One device's end of a move's connection: its seat on the relay, the pairing over it, and once
// both people confirmed the digits, the channel the move runs on. The new device makes the
// code and offers; the old device claims the code and joins.
import { decode, encode } from '../api/protobuf'
import type { Time } from '../clock'
import { PROTOBUF } from './frames'
import {
  Checked,
  Confirmed,
  Joined,
  Offer,
  Paired,
  frameKind,
  isRefused,
  type Role,
} from './protocol'
import { Channel, RelayConn, type Ended, type OpenRelay, type Wire } from './transport'
import type { Port } from './sender'
import type { Cancel } from '../clock'
import { obj, parseJson, str } from '../schema'

// What a direct connection needs: the P2P transport's way to register an id and to dial one.
export interface DirectPipe {
  drain?: () => Promise<void>
  send: (data: Uint8Array) => void
  onData: (fn: (data: Uint8Array) => void) => void
  onClose: (fn: () => void) => void
  close: () => void
}

export interface DirectTransport {
  listen: (
    id: string,
    onPipe: (pipe: DirectPipe) => void,
    onLost: () => void
  ) => Promise<{ close: () => void }>
  dial: (from: string, to: string) => Promise<DirectPipe>
}

// How long the direct connection may take before the move stays on the site's relay.
export const DIRECT_MS = 10_000
// A message of the link itself, not of the move: older builds ignore the kind.
const LINK_NOTE = 2
const BINARY_NOTE = LINK_NOTE | PROTOBUF
const BINARY_NOTE_MAX = 1024
const directNote = obj({
  direct: str({ max: 36 }).refine(id => /^rcm-[0-9a-f]{32}$/.test(id), 'a move peer'),
})
const BUSY = 2 * 1024 * 1024

const peerId = () => {
  const b = new Uint8Array(16)
  crypto.getRandomValues(b)
  return `rcm-${Array.from(b, x => x.toString(16).padStart(2, '0')).join('')}`
}

export type LinkPhase =
  // Waiting for the other device to join the relay.
  | 'waiting'
  // Exchanging the pairing frames.
  | 'pairing'
  // The digits are shown; this device's person has not answered.
  | 'checking'
  // This person confirmed; waiting for the other.
  | 'confirmed'
  // Paired, and a link is up.
  | 'linked'
  // Paired, and the connection is down for now.
  | 'reconnecting'
  | 'ended'

export type LinkEnd =
  | Ended
  // The scanned code is not the device that answered.
  | 'wrong-device'
  // The digits did not match, here or there.
  | 'mismatch'
  | 'broken'

export interface LinkEvents {
  changed(): void
  message(bytes: Uint8Array): void
  // The other device started over.
  restarted(): void
}

const MISMATCH = new Uint8Array([0xff, 1])

export interface Seat {
  role: Role
  // The origin of the site whose relay carries the move.
  origin: string
  slot: string
  seat: string
  // The fingerprint from a scanned code, on the old device.
  scanned?: Uint8Array | null
  // A pair from before a reload.
  paired?: Paired
}

export class MoveLink implements Port {
  phase: LinkPhase = 'waiting'
  end: LinkEnd | null = null
  digits: string | null = null
  private relay: RelayConn
  private offer: Offer | null = null
  private joined: Joined | null = null
  private checked: Checked | null = null
  private confirmed: Confirmed | null = null
  private theirs: Uint8Array | null = null
  private pair: Paired | null = null
  private channel: Channel | null = null
  private backlog: Uint8Array[] = []
  private pipe: DirectPipe | null = null
  private listener: { close: () => void } | null = null
  private offered = false
  private giveUp: Cancel | null = null

  constructor(
    private seat: Seat,
    open: OpenRelay,
    private time: Time,
    private on: LinkEvents,
    offer?: Offer,
    // The way to a direct connection, when the site offers signaling.
    private direct: DirectTransport | null = null
  ) {
    this.offer = seat.role === 'new' && !seat.paired ? (offer ?? null) : null
    if (seat.paired) this.adopt(seat.paired)
    this.relay = new RelayConn(open, seat.slot, seat.seat, time, {
      joined: () => this.met(),
      left: () => this.apart(),
      down: () => this.apart(),
      frame: bytes => this.frame(bytes),
      ended: why => this.finish(why),
    })
  }

  get paired() {
    return this.pair
  }

  private set(phase: LinkPhase) {
    this.phase = phase
    this.on.changed()
  }

  private finish(why: LinkEnd) {
    if (this.phase === 'ended') return
    this.end = why
    this.checked?.free()
    this.checked = null
    const pipe = this.pipe
    this.pipe = null
    this.stopListening()
    pipe?.close()
    this.channel?.close()
    this.relay.close()
    this.set('ended')
  }

  private adopt(pair: Paired) {
    this.pair = pair
    const relay = () => this.relay
    const wire: Wire = {
      send: bytes => relay().send(bytes),
      get buffered() {
        return relay().buffered
      },
    }
    this.relayWire = wire
    this.channel = new Channel(pair, wire, this.time, {
      message: bytes => this.note(bytes),
      linked: () => {
        if (this.pipe) {
          this.giveUp?.()
          this.giveUp = null
        }
        this.set('linked')
        this.offerDirect()
      },
      restarted: () => this.on.restarted(),
      broken: () => this.finish('broken'),
    })
    for (const m of this.backlog.splice(0)) void this.channel.send(m)
  }

  private relayWire: Wire | null = null

  // Whether the move's bytes go straight between the devices now.
  get isDirect() {
    return this.pipe !== null
  }

  get protobuf() {
    return this.channel?.protobuf ?? false
  }

  // A message off the channel: the link's own notes stay here, the rest is the move's.
  private note(bytes: Uint8Array) {
    if (bytes[0] !== LINK_NOTE && bytes[0] !== BINARY_NOTE) return this.on.message(bytes)
    const body = bytes.subarray(1)
    let read
    try {
      read =
        bytes[0] === BINARY_NOTE
          ? directNote.parse(decode(body, false, BINARY_NOTE_MAX))
          : parseJson(new TextDecoder().decode(body), directNote)
    } catch {
      return
    }
    if (read.ok) this.dialDirect(read.value.direct)
  }

  // The new device registers a fresh id and tells the old one, once per move.
  private offerDirect() {
    if (!this.direct || this.offered || this.pipe || this.seat.role !== 'new') return
    this.offered = true
    const id = peerId()
    void this.direct
      .listen(
        id,
        pipe => this.adoptPipe(pipe),
        () => {}
      )
      .then(
        listener => {
          if (this.phase === 'ended') return listener.close()
          this.listener = listener
          const note = { direct: id }
          const body = this.protobuf ? encode(note) : new TextEncoder().encode(JSON.stringify(note))
          const out = new Uint8Array(1 + body.length)
          out[0] = this.protobuf ? BINARY_NOTE : LINK_NOTE
          out.set(body, 1)
          void this.channel?.send(out)
          this.giveUp = this.time.after(DIRECT_MS, () => this.stopListening())
        },
        () => {}
      )
  }

  private stopListening() {
    this.giveUp?.()
    this.giveUp = null
    this.listener?.close()
    this.listener = null
  }

  // The old device dials the id; without a connection in time the move stays on the relay.
  private dialDirect(id: string) {
    if (!this.direct || this.offered || this.pipe || this.seat.role !== 'old') return
    this.offered = true
    const from = peerId()
    const direct = this.direct
    this.giveUp = this.time.after(DIRECT_MS, () => this.stopListening())
    void direct
      .listen(
        from,
        pipe => pipe.close(),
        () => {}
      )
      .then(async listener => {
        if (!this.giveUp || this.phase === 'ended') return listener.close()
        this.listener = listener
        const pipe = await direct.dial(from, id)
        if (this.listener !== listener) return pipe.close()
        this.adoptPipe(pipe)
      })
      .catch(() => this.stopListening())
  }

  private adoptPipe(pipe: DirectPipe) {
    if (this.pipe || !this.channel || this.phase === 'ended') return pipe.close()
    this.pipe = pipe
    // Destroying the signaling peer also closes its active data channels.
    this.giveUp?.()
    this.giveUp = this.time.after(DIRECT_MS, () => this.fallBack(pipe))
    let waiting = false
    const wire: Wire = {
      send: bytes => {
        try {
          pipe.send(bytes)
        } catch {
          this.fallBack(pipe)
          return false
        }
        if (pipe.drain && !waiting) {
          waiting = true
          void pipe.drain().then(
            () => {
              waiting = false
            },
            () => {
              waiting = false
            }
          )
        }
        return true
      },
      get buffered() {
        return waiting ? BUSY : 0
      },
    }
    pipe.onData(bytes => {
      if (this.pipe === pipe) this.channel?.frame(bytes)
    })
    pipe.onClose(() => this.fallBack(pipe))
    this.channel.rewire(wire)
    // The dialer initiates once its receive handler is attached.
    if (this.seat.role === 'old') this.channel.start()
    this.on.changed()
  }

  // The direct connection ended: the move goes on through the site's relay.
  private fallBack(pipe: DirectPipe | null = this.pipe) {
    if (!pipe || this.pipe !== pipe || !this.channel || !this.relayWire) return
    this.pipe = null
    this.stopListening()
    pipe.close()
    this.channel.rewire(this.relayWire)
    if (this.phase === 'ended') return
    if (this.relay.up) this.channel.start()
    else this.set('reconnecting')
    this.on.changed()
  }

  private met() {
    if (this.pipe) return
    if (this.channel) {
      this.channel.start()
      return
    }
    if (this.phase !== 'waiting') return this.finish('broken')
    this.set('pairing')
    if (this.offer) this.relay.send(this.offer.hello())
  }

  private apart() {
    if (!this.channel) {
      // A pairing does not survive a lost connection: the person starts again with a new code.
      if (this.phase !== 'waiting' && this.phase !== 'ended') this.finish('broken')
      return
    }
    if (this.pipe) return
    this.channel.pause()
    if (this.phase !== 'ended') this.set('reconnecting')
  }

  private frame(bytes: Uint8Array) {
    if (this.channel) {
      if (this.pipe) {
        // The other device went back to the relay: follow it there.
        if (frameKind(bytes) !== 'link') return
        this.fallBack()
      }
      return this.channel.frame(bytes)
    }
    if (bytes.length === MISMATCH.length && bytes.every((b, i) => b === MISMATCH[i]))
      return this.finish('mismatch')
    const { origin, slot } = this.seat
    switch (frameKind(bytes)) {
      case 'hello': {
        if (this.seat.role !== 'old' || this.joined || this.checked) return
        const joined = Joined.start(bytes, this.seat.scanned ?? null)
        if (isRefused(joined))
          return this.finish(joined.refused === 'invalid' ? 'wrong-device' : 'broken')
        this.joined = joined
        this.relay.send(joined.reply())
        return
      }
      case 'reply': {
        const offer = this.offer
        if (!offer) return
        this.offer = null
        const checked = offer.answer(origin, slot, bytes)
        if (isRefused(checked)) return this.finish('broken')
        const reveal = checked.reveal()
        if (reveal) this.relay.send(reveal)
        this.show(checked)
        return
      }
      case 'reveal': {
        const joined = this.joined
        if (!joined) return
        this.joined = null
        const checked = joined.reveal(origin, slot, bytes)
        if (isRefused(checked)) return this.finish('broken')
        this.show(checked)
        return
      }
      case 'confirm':
        this.theirs = bytes
        this.settle()
        return
      default:
        return
    }
  }

  private show(checked: Checked) {
    this.checked = checked
    this.digits = checked.digits
    this.set('checking')
  }

  // This device's person says the digits match.
  matches() {
    if (this.phase !== 'checking' || !this.checked) return
    this.confirmed = this.checked.confirm()
    this.checked = null
    this.relay.send(this.confirmed.frame)
    this.set('confirmed')
    this.settle()
  }

  // This device's person says they differ: both devices stop and the code is spent.
  differs() {
    if (this.phase !== 'checking' && this.phase !== 'confirmed') return
    this.relay.send(MISMATCH)
    this.finish('mismatch')
  }

  private settle() {
    if (!this.confirmed || !this.theirs) return
    const pair = this.confirmed.paired(this.theirs)
    this.confirmed = null
    if (isRefused(pair)) return this.finish('mismatch')
    this.adopt(pair)
    this.channel?.start()
  }

  // Sends a message of the move once paired; before a link is up it waits its turn.
  send(message: Uint8Array): Promise<void> {
    if (this.channel) return this.channel.send(message)
    this.backlog.push(message)
    return Promise.resolve()
  }

  hold(on: boolean) {
    this.channel?.hold(on)
  }

  // Bytes of the move this device sent so far.
  get sent() {
    return this.channel?.sentBytes ?? 0
  }

  // Bytes sent and not yet acknowledged by the other device.
  get pending() {
    return this.channel?.pending ?? 0
  }

  // The page came back to the front: reconnect now.
  wake() {
    this.relay.wake()
  }

  close() {
    this.finish('gone')
  }
}
