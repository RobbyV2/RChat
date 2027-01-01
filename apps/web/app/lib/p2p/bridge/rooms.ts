import { arr, int, obj, opt, bool, str } from '../../schema'
import type { Summary } from '../acl/summary'
import type { RoomRecord } from '../db'
import { parseCode } from '../server/types'
import type { Clock } from '../session'
import { can, P } from '../state'
import { parseVisitors } from '../visitors'
import { roomFrames, type RoomFrame } from '../room_frames'
import { pausedGuests } from '../guest_mod'
import type { JoinReply, RoomFact } from './link'

// The rooms a bridge is published in. It joins a room only with an invite code made by a member
// who holds Manage server there, stays only while the room's `visitors` register lists it, and
// otherwise leaves and forgets the room. A room it was removed from is forgotten too.

// What the bridge needs of the P2P servers of its node.
export interface RoomServers {
  readonly me: string
  readonly codes: { redeem: (code: string) => Promise<string> }
  readonly roles: {
    leave: (room: string) => Promise<unknown>
    forget: (room: string) => Promise<unknown>
  }
  myMembership: (room: string) => string | null
  sumOf: (room: string) => Summary
  serverRooms: () => RoomRecord[]
  onChange: (fn: (room: string) => void) => () => void
}

// Where the list of published rooms is kept between starts.
export interface RoomsKept {
  load: () => Promise<unknown>
  save: (value: unknown) => Promise<unknown>
}

export interface RoomsDeps {
  servers: RoomServers
  clock: Clock
  kept: RoomsKept
  // The most rooms the instance lets the bridge be in.
  max: () => number
  report: (rooms: RoomFact[]) => void
  // The frames of one room we are published in, as its members configured them.
  reportFrames?: (room: string, frames: RoomFrame[]) => void
  // The guests of one room whose text is paused now, until when (Unix seconds).
  reportPaused?: (room: string, guests: { g: string; until: number }[]) => void
  // How long a join may take, how long a room has to list the bridge after it joined, and how
  // often the rooms are looked over.
  joinMs?: number
  graceMs?: number
  tickMs?: number
}

const KEPT = arr(obj({ room: str(), since: int(), listed: opt(bool) }))

interface Published {
  since: number
  // The room's register listed us at some point: from then on, not being listed means we leave.
  listed: boolean
}

export const JOIN_MS = 60_000
export const GRACE_MS = 60_000
const TICK_MS = 30_000

export class BridgeRooms {
  private published = new Map<string, Published>()
  private joining = new Set<string>()
  private reported = ''
  private framesTold = new Map<string, string>()
  private pausesTold = new Map<string, string>()
  private stops: (() => void)[] = []
  private waiters = new Set<() => void>()
  private timer: unknown = null
  private busy: Promise<unknown> = Promise.resolve()

  constructor(private deps: RoomsDeps) {}

  private get joinMs() {
    return this.deps.joinMs ?? JOIN_MS
  }

  private get graceMs() {
    return this.deps.graceMs ?? GRACE_MS
  }

  // Loads the published rooms, forgets every other room the node holds, and starts watching.
  async start() {
    const kept = await this.deps.kept.load()
    const read = KEPT.parse(kept === undefined ? [] : kept)
    if (!read.ok) throw new Error('Cannot read the published bridge rooms')
    for (const r of read.value)
      this.published.set(r.room, { since: r.since, listed: r.listed === true })
    for (const r of this.deps.servers.serverRooms())
      if (!this.published.has(r.id)) await this.drop(r.id)
    this.stops.push(
      this.deps.servers.onChange(() => {
        for (const wake of [...this.waiters]) wake()
        this.look()
      })
    )
    const tick = () => {
      this.timer = this.deps.clock.set(tick, this.deps.tickMs ?? TICK_MS)
      this.look()
    }
    this.timer = this.deps.clock.set(tick, this.deps.tickMs ?? TICK_MS)
    await this.check()
  }

  stop() {
    for (const stop of this.stops.splice(0)) stop()
    this.deps.clock.clear(this.timer)
    this.timer = null
  }

  count() {
    return this.published.size
  }

  has(room: string) {
    return this.published.has(room)
  }

  // One check at a time, each after the one before.
  private look() {
    this.busy = this.busy.then(() => this.check()).catch(() => {})
    return this.busy
  }

  // Every look that was asked for has run.
  settled() {
    return this.busy
  }

  private save() {
    return this.deps.kept
      .save([...this.published].map(([room, p]) => ({ room, since: p.since, listed: p.listed })))
      .catch(() => {})
  }

  private listed(room: string) {
    return parseVisitors(this.deps.servers.sumOf(room).visitors).bridges.includes(
      this.deps.servers.me
    )
  }

  // Leaves a room and forgets what the node held of it.
  private async drop(room: string) {
    const { servers } = this.deps
    if (servers.myMembership(room) === 'join') await servers.roles.leave(room).catch(() => {})
    await servers.roles.forget(room).catch(() => {})
    if (this.published.delete(room)) await this.save()
  }

  // The instance ended the publication of `room`.
  async leave(room: string) {
    await this.drop(room)
    this.tell()
  }

  private async check() {
    const { servers, clock } = this.deps
    let changed = false
    for (const [room, p] of [...this.published]) {
      if (this.joining.has(room)) continue
      if (servers.myMembership(room) !== 'join') {
        await this.drop(room)
        continue
      }
      const listed = this.listed(room)
      if (listed && !p.listed) {
        p.listed = true
        changed = true
      } else if (!listed && (p.listed || clock.now() - p.since > this.graceMs)) {
        await this.drop(room)
      }
    }
    if (changed) await this.save()
    this.tell()
  }

  facts(): RoomFact[] {
    const names = new Map(this.deps.servers.serverRooms().map(r => [r.id, r.name ?? '']))
    return [...this.published.keys()]
      .filter(room => !this.joining.has(room))
      .sort()
      .map(room => {
        const v = parseVisitors(this.deps.servers.sumOf(room).visitors)
        const on = v.bridges.includes(this.deps.servers.me)
        return {
          room,
          name: names.get(room) ?? '',
          read: on && v.read,
          chat: on && v.chat,
          voice: on && v.voice,
        }
      })
  }

  // Reports the rooms when they differ from what was last reported; `again` reports them anyway
  // (the link came up).
  tell(again = false) {
    const rooms = this.facts()
    const text = JSON.stringify(rooms)
    if (again || text !== this.reported) {
      this.reported = text
      this.deps.report(rooms)
    }
    this.tellFrames(rooms, again)
    this.tellPaused(rooms, again)
  }

  // Reports the guests each reported room paused when they differ from what was last reported.
  private tellPaused(rooms: RoomFact[], again: boolean) {
    const report = this.deps.reportPaused
    if (!report) return
    const live = new Set(rooms.map(r => r.room))
    for (const room of [...this.pausesTold.keys()])
      if (!live.has(room)) this.pausesTold.delete(room)
    const now = this.deps.clock.now()
    for (const { room } of rooms) {
      const guests = pausedGuests(this.deps.servers.sumOf(room).guestMods, now)
        .map(({ g, until }) => ({ g, until: Math.ceil(until / 1000) }))
        .sort((a, b) => (a.g < b.g ? -1 : 1))
      const text = JSON.stringify(guests)
      if (!again && text === (this.pausesTold.get(room) ?? '[]')) continue
      this.pausesTold.set(room, text)
      report(room, guests)
    }
  }

  // Reports the frames of each reported room when they differ from what was last reported for
  // it. A room is reported before its frames, so the instance knows the room by then.
  private tellFrames(rooms: RoomFact[], again: boolean) {
    const report = this.deps.reportFrames
    if (!report) return
    const live = new Set(rooms.map(r => r.room))
    for (const room of [...this.framesTold.keys()])
      if (!live.has(room)) this.framesTold.delete(room)
    for (const { room } of rooms) {
      const frames = roomFrames(this.deps.servers.sumOf(room).frames)
      const text = JSON.stringify(frames)
      if (!again && text === (this.framesTold.get(room) ?? '[]')) continue
      this.framesTold.set(room, text)
      report(room, frames)
    }
  }

  // Waits for the join made from `since` on: an earlier membership of ours, read again while
  // the room syncs, is not it.
  private joined(room: string, since: number) {
    return new Promise<boolean>(resolve => {
      const { servers, clock } = this.deps
      const done = (ok: boolean) => {
        this.waiters.delete(wake)
        clock.clear(timer)
        resolve(ok)
      }
      const wake = () => {
        const mine = servers.sumOf(room).members[servers.me]
        if (mine?.m === 'join' && (mine.joinTs ?? 0) >= since) done(true)
      }
      const timer = clock.set(() => done(false), this.joinMs)
      this.waiters.add(wake)
      wake()
    })
  }

  // The instance heard that we joined `room`: from now on the room is among those we report.
  replied(room: string) {
    if (this.joining.delete(room)) this.tell()
  }

  // Joins with `code`, and stays only when a member who holds Manage server made it. The room is
  // reported only after `replied`, so the instance hears of the join before it hears of the room.
  async join(code: string): Promise<JoinReply> {
    const { servers, clock } = this.deps
    const parsed = parseCode(code)
    if (!parsed) return { ok: false, why: 'refused' }
    const room = parsed.room
    const name = () => servers.serverRooms().find(r => r.id === room)?.name ?? parsed.name
    if (
      this.published.has(room) &&
      !this.joining.has(room) &&
      servers.myMembership(room) === 'join'
    )
      return { ok: true, room, name: name() }
    if (this.joining.has(room)) return { ok: false, why: 'refused' }
    if (this.published.size + this.joining.size >= this.deps.max())
      return { ok: false, why: 'full' }
    this.joining.add(room)
    const since = clock.now()
    try {
      await servers.codes.redeem(code)
      if (!(await this.joined(room, since))) throw new Error('not let in')
      const sum = servers.sumOf(room)
      const issuer = sum.members[servers.me]?.code
      if (!issuer || !can(sum, issuer, P.ManageServer)) throw new Error('not a manager')
      this.published.set(room, { since: clock.now(), listed: this.listed(room) })
      await this.save()
      return { ok: true, room, name: name() }
    } catch {
      await this.drop(room)
      this.joining.delete(room)
      this.tell()
      return { ok: false, why: 'refused' }
    }
  }
}
