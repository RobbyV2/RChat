// One device's end of a move's connection: its seat on the relay, the pairing over it, and once
// both people confirmed the digits, the channel the move runs on. The new device makes the
// code and offers; the old device claims the code and joins.
import type { Time } from '../clock'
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

  constructor(
    private seat: Seat,
    open: OpenRelay,
    private time: Time,
    private on: LinkEvents,
    offer?: Offer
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
    this.channel = new Channel(pair, wire, this.time, {
      message: bytes => this.on.message(bytes),
      linked: () => this.set('linked'),
      restarted: () => this.on.restarted(),
      broken: () => this.finish('broken'),
    })
    for (const m of this.backlog.splice(0)) void this.channel.send(m)
  }

  private met() {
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
    this.channel.pause()
    if (this.phase !== 'ended') this.set('reconnecting')
  }

  private frame(bytes: Uint8Array) {
    if (this.channel) return this.channel.frame(bytes)
    if (bytes.length === MISMATCH.length && bytes[0] === MISMATCH[0]) return this.finish('mismatch')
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
