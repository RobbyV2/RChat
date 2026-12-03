import { isRecord } from '../bytes'
import { isGuestName } from '../guest_voice'
import { hasKeys } from './canonical'
import { isGuestId } from './guest_mod'
import { isRoomId } from './signal'
import { isShortId } from './state'
import { readAs, struck, type Read } from './strike'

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

export const readGuestFrame = (x: unknown): Read<GuestFrame> => {
  if (!isRecord(x) || !hasKeys(x, ['t', 'room', 'ch', 'g', 'on', 'n'])) return struck('gvguest')
  const { t, room, ch, g, on, n, h } = x
  if (t !== 'gvguest' || !isRoomId(room)) return struck('room')
  if (!isShortId(ch)) return struck('ch')
  if (!isGuestId(g)) return struck('g')
  if (typeof on !== 'boolean') return struck('on')
  if (!Number.isSafeInteger(n) || (n as number) < 0) return struck('n')
  if (h !== undefined && typeof h !== 'boolean') return struck('h')
  return readAs({ t, room, ch, g, on, n: n as number, ...(h === true ? { h: true as const } : {}) })
}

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
  private rooms = new Map<string, Map<string, GuestState>>()

  constructor(private ttl: number) {}

  // Takes a frame of bridge `via`: true when it changed what we had. A frame of another bridge
  // about a guest that one seats, or an older one, changes nothing.
  apply(room: string, f: GuestFrame, via: string, now: number): boolean {
    let map = this.rooms.get(room)
    const cur = map?.get(f.g)
    const fresh = !!cur && now - cur.at <= this.ttl
    if (cur && fresh && cur.via !== via) return false
    if (cur && cur.via === via && f.n <= cur.n) return false
    if (!f.on) {
      if (!cur) return false
      map?.delete(f.g)
      if (!map?.size) this.rooms.delete(room)
      return true
    }
    if (!map) {
      map = new Map()
      this.rooms.set(room, map)
    }
    const stays = !!cur && fresh && cur.ch === f.ch
    map.set(f.g, {
      ch: f.ch,
      n: f.n,
      at: now,
      since: stays ? cur.since : now,
      via,
      hushed: f.h === true,
    })
    return true
  }

  state(room: string, g: string, now: number): GuestState | null {
    const s = this.rooms.get(room)?.get(g)
    return s && now - s.at <= this.ttl ? s : null
  }

  // The guests in a channel, longest there first.
  in(room: string, ch: string, now: number): string[] {
    return [...(this.rooms.get(room) ?? [])]
      .filter(([, s]) => s.ch === ch && now - s.at <= this.ttl)
      .sort(([a, x], [b, y]) => x.since - y.since || (a < b ? -1 : 1))
      .map(([g]) => g)
  }

  count(room: string, ch: string, now: number) {
    return this.in(room, ch, now).length
  }

  // Every guest of the room with its channel.
  all(room: string, now: number): [string, GuestState][] {
    return [...(this.rooms.get(room) ?? [])].filter(([, s]) => now - s.at <= this.ttl)
  }

  // The bridges of the guests in a channel.
  vias(room: string, ch: string, now: number): Set<string> {
    const out = new Set<string>()
    for (const [, s] of this.rooms.get(room) ?? [])
      if (s.ch === ch && now - s.at <= this.ttl) out.add(s.via)
    return out
  }

  forget(room: string, g?: string) {
    if (g === undefined) return void this.rooms.delete(room)
    const map = this.rooms.get(room)
    map?.delete(g)
    if (map && !map.size) this.rooms.delete(room)
  }

  // Forgets what we haven't heard of within the time to live; the rooms that changed.
  prune(now: number): string[] {
    const out: string[] = []
    for (const [room, map] of this.rooms) {
      let gone = false
      for (const [g, s] of map)
        if (now - s.at > this.ttl) {
          map.delete(g)
          gone = true
        }
      if (!map.size) this.rooms.delete(room)
      if (gone) out.push(room)
    }
    return out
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
