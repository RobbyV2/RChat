import { guestLabel } from '../../guest_voice'
import type { RtcPayload } from '../../types'
import type { Summary } from '../acl/summary'
import { voiceModded } from '../guest_mod'
import type { Clock } from '../session'
import { readPayload } from '../signal'
import type { Voice, VoiceUser } from '../voice'
import { guestIdOf, guestVoiceName } from '../voice_guests'
import type { VoiceSeatFact } from './link'

// Guests in the voice channels of the rooms the bridge is published in. The instance asks to
// seat a guest; the bridge seats it while the room lets guests into that channel and no
// moderator keeps it out, says so to the room's members in `gvguest` frames, passes the
// negotiation between the guest and each participant, and tells the instance who is in the
// channel and which guests the room's moderators muted or keep out of voice.

const SEATS_MAX = 1000

export interface VoiceServers {
  readonly me: string
  voice: Pick<
    Voice,
    'channels' | 'announceGuest' | 'signalMember' | 'hosting' | 'onGuestSignal' | 'limits'
  >
  sumOf: (room: string) => Summary
  nameOf: (ik: string, room?: string) => string
  readonly searchOps: {
    voiceGuest: (room: string, ch: string, via: string, g: string) => { speak: boolean } | null
  }
  onChange: (fn: (room: string) => void) => () => void
}

export interface VoiceTell {
  state: (room: string, ch: string, users: VoiceSeatFact[]) => void
  rtc: (room: string, g: string, from: string, payload: RtcPayload) => void
  out: (room: string, g: string) => void
  voiced: (room: string, guests: { g: string; out?: number; muted?: number }[]) => void
}

export interface BridgeVoiceDeps {
  servers: VoiceServers
  // The rooms the bridge is published in.
  published: (room: string) => boolean
  tell: VoiceTell
  clock: Clock
  // How long changes of a room are gathered before the instance is told.
  settleMs?: number
}

interface Seat {
  room: string
  ch: string
  hushed: boolean
}

const seconds = (ms: number) => Math.floor(ms / 1000)

const isMember = (u: VoiceUser) => guestIdOf(u.ik) === null

export class BridgeVoice {
  private seats = new Map<string, Seat>()
  private stops: (() => void)[] = []
  private dirty = new Set<string>()
  private settleTimer: unknown = null
  private refreshTimer: unknown = null
  // What the instance was last told of each channel with guests, and of each room's moderation.
  private told = new Map<string, string>()
  private moderated = new Map<string, string>()

  constructor(private deps: BridgeVoiceDeps) {}

  start() {
    const { servers } = this.deps
    servers.voice.hosting = () => this.channels()
    servers.voice.onGuestSignal = (room, ch, g, from, payload) => {
      const seat = this.seats.get(g)
      if (seat?.room === room && seat.ch === ch) this.deps.tell.rtc(room, g, from, payload)
    }
    this.stops.push(servers.onChange(room => this.touch(room)))
    this.refresh()
  }

  stop() {
    for (const stop of this.stops.splice(0)) stop()
    this.deps.clock.clear(this.settleTimer)
    this.deps.clock.clear(this.refreshTimer)
    this.settleTimer = null
    this.refreshTimer = null
    this.deps.servers.voice.hosting = () => []
    this.deps.servers.voice.onGuestSignal = null
  }

  private channels() {
    const out = new Map<string, { room: string; ch: string }>()
    for (const { room, ch } of this.seats.values()) out.set(`${room}\n${ch}`, { room, ch })
    return [...out.values()]
  }

  private touch(room: string) {
    this.dirty.add(room)
    this.settleTimer ??= this.deps.clock.set(() => this.settle(), this.deps.settleMs ?? 200)
  }

  // Guest `g` may be in channel `ch` of the room through this bridge now.
  private rule(room: string, ch: string, g: string) {
    const { servers, published } = this.deps
    return published(room) ? servers.searchOps.voiceGuest(room, ch, servers.me, g) : null
  }

  // Who is in the channel besides the guests seated here.
  private members(room: string, ch: string) {
    return (this.deps.servers.voice.channels(room)[ch] ?? []).filter(isMember)
  }

  private inChannel(room: string, ch: string) {
    return [...this.seats].filter(([, s]) => s.room === room && s.ch === ch)
  }

  // Seats guest `g` in a voice channel of the room, unless the room keeps it out or the
  // channel's list is full. `hushed`: its instance muted its address for everyone.
  join(room: string, ch: string, g: string, hushed: boolean): boolean {
    if (guestIdOf(guestVoiceName(g)) === null || !this.rule(room, ch, g)) return false
    const was = this.seats.get(g)
    if (was && (was.room !== room || was.ch !== ch)) this.leave(was.room, g)
    const crowd = this.members(room, ch).length + this.inChannel(room, ch).length
    if (
      !this.seats.has(g) &&
      (crowd >= this.deps.servers.voice.limits.listMax || this.seats.size >= SEATS_MAX)
    )
      return false
    const seat = { room, ch, hushed }
    this.seats.set(g, seat)
    this.announce(g, seat)
    this.touch(room)
    return true
  }

  leave(room: string, g: string) {
    const seat = this.seats.get(g)
    if (seat?.room !== room) return
    this.seats.delete(g)
    this.deps.servers.voice.announceGuest({ room, ch: seat.ch, g, on: false })
    this.touch(room)
  }

  hush(room: string, g: string, on: boolean) {
    const seat = this.seats.get(g)
    if (seat?.room !== room || seat.hushed === on) return
    seat.hushed = on
    this.announce(g, seat)
    this.touch(room)
  }

  // A guest's negotiation step for a participant of its channel.
  rtc(room: string, g: string, to: string, payload: unknown) {
    const seat = this.seats.get(g)
    const p = readPayload(payload)
    if (seat?.room !== room || !p) return
    this.deps.servers.voice.signalMember(room, seat.ch, g, to, p)
  }

  private announce(g: string, seat: Seat) {
    this.deps.servers.voice.announceGuest({
      room: seat.room,
      ch: seat.ch,
      g,
      on: true,
      ...(seat.hushed ? { h: true as const } : {}),
    })
  }

  // Every guest seated here is announced again while it stays, and what ended by the clock (a
  // mute or a moderator's keeping out) is told.
  private refresh() {
    for (const [g, seat] of this.seats) {
      this.announce(g, seat)
      this.touch(seat.room)
    }
    this.refreshTimer = this.deps.clock.set(
      () => this.refresh(),
      this.deps.servers.voice.limits.refreshMs
    )
  }

  private settle() {
    this.settleTimer = null
    const rooms = [...this.dirty]
    this.dirty.clear()
    for (const room of rooms) {
      // The instance hears whom the moderators keep out before their seats end, so it still
      // knows their addresses.
      this.tellModeration(room)
      for (const [g, seat] of this.inRoom(room))
        if (!this.rule(room, seat.ch, g)) {
          this.seats.delete(g)
          this.deps.servers.voice.announceGuest({ room, ch: seat.ch, g, on: false })
          this.deps.tell.out(room, g)
        }
      this.tellChannels(room)
    }
  }

  private inRoom(room: string) {
    return [...this.seats].filter(([, s]) => s.room === room)
  }

  private tellModeration(room: string) {
    if (!this.deps.published(room)) return void this.moderated.delete(room)
    const now = this.deps.clock.now()
    const guests = voiceModded(this.deps.servers.sumOf(room).guestMods, now)
      .map(({ g, out, muted }) => ({
        g,
        ...(out ? { out: seconds(out) } : {}),
        ...(muted ? { muted: seconds(muted) } : {}),
      }))
      .sort((a, b) => (a.g < b.g ? -1 : 1))
      .slice(0, 100)
    const text = JSON.stringify(guests)
    if (text === (this.moderated.get(room) ?? '[]')) return
    this.moderated.set(room, text)
    this.deps.tell.voiced(room, guests)
  }

  // Who is in each channel of the room with guests seated here, when it differs from what the
  // instance was last told.
  private tellChannels(room: string) {
    const { servers } = this.deps
    const chans = new Set(this.inRoom(room).map(([, s]) => s.ch))
    for (const key of [...this.told.keys()]) {
      const [r, ch] = key.split('\n')
      if (r === room && !chans.has(ch)) this.told.delete(key)
    }
    for (const ch of chans) {
      const members: VoiceSeatFact[] = this.members(room, ch).map(u => ({
        id: u.ik,
        name: servers.nameOf(u.ik, room),
        ...(u.muted ? { muted: true as const } : {}),
        ...(u.deafened ? { deafened: true as const } : {}),
        ...(u.silenced ? { silenced: true as const } : {}),
      }))
      const guests: VoiceSeatFact[] = this.inChannel(room, ch).map(([g, seat]) => {
        const name = guestVoiceName(g)
        const speak = this.rule(room, ch, g)?.speak === true && !seat.hushed
        return {
          id: name,
          name: guestLabel(name),
          guest: true,
          ...(speak ? {} : { silenced: true }),
        }
      })
      const users = [...members, ...guests]
      const key = `${room}\n${ch}`
      const text = JSON.stringify(users)
      if (text === this.told.get(key)) continue
      this.told.set(key, text)
      this.deps.tell.state(room, ch, users)
    }
  }
}
