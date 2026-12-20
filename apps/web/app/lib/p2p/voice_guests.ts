import { answer, core, type ServerGuests } from './core_load'
import { isRecord } from '../bytes'
import { isGuestName } from '../guest_voice'
import { isGuestId } from './guest_mod'
import { isRoomId } from './signal'
import { isShortId } from './state'
import { readWith, type Read } from './strike'
import { bool, guarded, int, lit, obj } from '../schema'

// Guests in voice channels of published rooms. A guest has no P2P node: it talks to the instance
// of a bridge the room lists, and that bridge, a member device, says who it seats where in
// `gvguest {room, ch, g, on, n, h?}` frames on its sessions with members who may view the
// channel, refreshed while the guest stays. `n` orders one bridge's frames about a guest; `h`:
// the bridge's instance muted the guest's address for everyone. Members take a guest only from a
// bridge the room lists while it lets guests into voice, and only into a channel a member without
// roles may join. The media runs directly between the guest and each member (through the
// member's relay only, when it has one), negotiated in `gvrtc` frames with the guest's id `g`
// over the session with the bridge, which passes them to and from the guest's instance. A guest
// is in voice lists under `@guest:` and its id.

export const guestVoiceName = (g: string) => `@guest:${g}`

// The guest id of a voice name, or null for anyone else.
export const guestIdOf = (name: string): string | null => {
  if (!isGuestName(name)) return null
  const g = name.slice('@guest:'.length)
  return isGuestId(g) ? g : null
}

export interface GuestFrame {
  t: 'gvguest'
  room: string
  ch: string
  g: string
  on: boolean
  n: number
  h?: true
}

const guestFrame = obj({
  t: lit('gvguest'),
  room: guarded(isRoomId, 'a room id'),
  ch: guarded(isShortId, 'a channel id'),
  g: guarded(isGuestId, 'a guest id'),
  on: bool,
  n: int({ min: 0 }),
  h: bool.optional(),
}).map(({ h, ...frame }): GuestFrame => ({ ...frame, ...(h === true ? { h: true as const } : {}) }))

export const readGuestFrame = (x: unknown): Read<GuestFrame> => readWith(guestFrame, x, 'gvguest')

// The guest id a `gvrtc` frame carries for its guest: absent, or null when it is malformed.
export const rtcGuest = (x: unknown): string | undefined | null => {
  if (!isRecord(x) || x.g === undefined) return undefined
  return isGuestId(x.g) ? x.g : null
}

export interface GuestState {
  ch: string
  n: number
  // When we last heard of it, and since when it is in this channel (our clock).
  at: number
  since: number
  // The bridge that seats it.
  via: string
  hushed: boolean
}

// Who of the guests bridges seat is in which voice channel of each room, as far as we heard.
export class GuestRoster {
  private readonly seats: ServerGuests

  constructor(ttl: number) {
    this.seats = new (core().ServerGuests)(ttl)
  }

  apply(room: string, f: GuestFrame, via: string, now: number): boolean {
    return this.seats.apply(room, JSON.stringify(f), via, now)
  }

  state(room: string, g: string, now: number): GuestState | null {
    return answer(this.seats.state(room, g, now))
  }

  in(room: string, ch: string, now: number): string[] {
    return answer(this.seats.channel(room, ch, now))
  }

  count(room: string, ch: string, now: number) {
    return this.seats.count(room, ch, now)
  }

  all(room: string, now: number): [string, GuestState][] {
    return answer(this.seats.all(room, now))
  }

  vias(room: string, ch: string, now: number): Set<string> {
    return new Set(answer<string[]>(this.seats.vias(room, ch, now)))
  }

  forget(room: string, g?: string) {
    this.seats.forget(room, g)
  }

  prune(now: number): string[] {
    return answer(this.seats.prune(now))
  }
}

const hasRelay = (c: RTCConfiguration) =>
  (c.iceServers ?? []).some(s =>
    (Array.isArray(s.urls) ? s.urls : [s.urls]).some(
      u => typeof u === 'string' && /^turns?:/i.test(u)
    )
  )

// The ICE configuration of a member's leg with a guest: only through the member's relay when it
// has one, so a guest never learns the member's address.
export const guestLeg = (c: RTCConfiguration): RTCConfiguration =>
  hasRelay(c) ? { ...c, iceTransportPolicy: 'relay' } : c
