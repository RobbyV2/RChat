import { endsText } from '../durations'
import { answer, core, type ServerBanDeadlines } from './core_load'
import type { MemberView, ServerView } from './server/types'

// A timed ban ends with an ordinary signed unban, written by the device of an online member
// allowed to lift it: the banner's at once, any other after a random wait, so one of them writes
// it and the rest find the ban already lifted.

export const UNBAN_WAIT_MAX = 600_000
// Timers longer than this are set again when they fire (timer delays are 32-bit).
const TIMER_MAX = 86_400_000

type Banned = MemberView & { banUntil: number }

export const timedBan = (m: MemberView): m is Banned => m.m === 'ban' && m.banUntil !== undefined

// How long this device waits past a ban's end before lifting it.
export const unbanWait = (mine: boolean, random: () => number = Math.random) =>
  core().serverUnbanWait(mine, mine ? 0 : random())

// The bans of `v` that ended and that this device may lift.
export const dueUnbans = (v: Pick<ServerView, 'members'>, now: number): Banned[] =>
  v.members.filter(timedBan).filter(m => m.unban && m.banUntil <= now)

// What the member list says of a timed ban.
export const banStateText = (m: MemberView, now: number, locale?: string): string | null =>
  !timedBan(m)
    ? null
    : m.banUntil > now
      ? `Ban ends ${endsText(m.banUntil, now, locale)}`
      : "Waiting for a moderator's device"

export interface BanExpiryEnv {
  now: () => number
  random: () => number
  setTimer: (fn: () => void, ms: number) => unknown
  clearTimer: (t: unknown) => void
  // The current view of a room, or null when it is gone.
  view: (room: string) => Pick<ServerView, 'members'> | null
  unban: (room: string, ik: string, end: number) => void
}

// Lifts the timed bans this device may lift when they end, once per end.
export class BanExpiry {
  private timers = new Map<string, unknown>()
  private deadlines?: ServerBanDeadlines

  constructor(private env: BanExpiryEnv) {}

  // Sets a timer for each timed ban of the rooms this device may lift, and drops the timers of
  // bans that are gone or changed.
  sync(rooms: Record<string, Pick<ServerView, 'members'>>) {
    const bans: [string, string, number, boolean][] = []
    for (const [room, v] of Object.entries(rooms))
      for (const m of v.members)
        if (timedBan(m) && m.unban) bans.push([room, m.ik, m.banUntil, m.banMine === true])
    // Hosted startup creates the adapter before the optional P2P module has loaded.
    if (!bans.length) return this.stop()
    this.deadlines ??= new (core().ServerBanDeadlines)()
    const changes = answer<{ clear: string[]; arm: [string, string, string, number, boolean][] }>(
      this.deadlines.sync(JSON.stringify(bans))
    )
    for (const key of changes.clear) this.drop(key)
    for (const [key, room, ik, end, mine] of changes.arm)
      this.arm(key, room, ik, end, end + unbanWait(mine, this.env.random))
  }

  stop() {
    for (const key of [...this.timers.keys()]) this.drop(key)
    this.deadlines?.free()
    this.deadlines = undefined
  }

  get pending() {
    return this.timers.size
  }

  private arm(key: string, room: string, ik: string, until: number, at: number) {
    const ms = Math.min(Math.max(0, at - this.env.now()), TIMER_MAX)
    const timer = this.env.setTimer(() => {
      if (this.timers.get(key) !== timer) return
      this.timers.delete(key)
      if (this.env.now() < at) return this.arm(key, room, ik, until, at)
      const v = this.env.view(room)
      const due = v && dueUnbans(v, this.env.now()).some(m => m.ik === ik && m.banUntil === until)
      if (!due) return
      this.env.unban(room, ik, until)
    }, ms)
    this.timers.set(key, timer)
  }

  private drop(key: string) {
    if (!this.timers.has(key)) return
    this.env.clearTimer(this.timers.get(key))
    this.timers.delete(key)
  }
}
