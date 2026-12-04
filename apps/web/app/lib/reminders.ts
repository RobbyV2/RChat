// Reminders, one module for both kinds: the times "Remind me" offers, the palette's
// `remind me in 2h stretch`, and the reminders this device holds for P2P and encrypted places,
// which fire while the app runs and say "Missed reminder" for the ones that came due while it
// was closed. Hosted reminders of readable messages and plain notes are held by the instance.

import { arr, bool, num, obj, opt, str } from './schema'
import { readLocal, versioned, writeLocal, type SettingPlace } from './settings'
import type { Time } from './clock'

export const NOTE_MAX = 500
// From a minute to a year ahead, as the instance takes them.
export const SOONEST_MS = 60_000
export const LATEST_MS = 366 * 86_400_000
// How often the device looks for held reminders that came due.
export const CHECK_MS = 15_000

export const REMIND_TIMES = [
  { value: '20m', label: 'In 20 minutes' },
  { value: '1h', label: 'In 1 hour' },
  { value: '3h', label: 'In 3 hours' },
  { value: 'tomorrow', label: 'Tomorrow at 9:00' },
  { value: 'monday', label: 'Next Monday at 9:00' },
] as const
export type RemindTime = (typeof REMIND_TIMES)[number]['value']

const MINUTE = 60_000
const HOUR = 60 * MINUTE

const at9 = (now: number, days: number) => {
  const d = new Date(now)
  d.setDate(d.getDate() + days)
  d.setHours(9, 0, 0, 0)
  return d.getTime()
}

// When choice `t` is due, in milliseconds, from `now` in the device's time zone.
export const dueOf = (t: RemindTime, now: number): number => {
  switch (t) {
    case '20m':
      return now + 20 * MINUTE
    case '1h':
      return now + HOUR
    case '3h':
      return now + 3 * HOUR
    case 'tomorrow':
      return at9(now, 1)
    case 'monday': {
      const day = new Date(now).getDay()
      return at9(now, (8 - day) % 7 || 7)
    }
  }
}

const UNITS: Record<string, number> = {
  m: MINUTE,
  min: MINUTE,
  mins: MINUTE,
  minute: MINUTE,
  minutes: MINUTE,
  h: HOUR,
  hr: HOUR,
  hrs: HOUR,
  hour: HOUR,
  hours: HOUR,
  d: 24 * HOUR,
  day: 24 * HOUR,
  days: 24 * HOUR,
}

// `remind me in 2h stretch`: how far ahead, and the note; null for text that isn't one or is
// outside a minute to a year.
export const parseRemind = (text: string): { inMs: number; note: string } | null => {
  const m = /^\s*remind me in\s+(\d{1,6})\s*([a-z]+)\b\s*(.*)$/i.exec(text)
  const unit = m ? UNITS[m[2].toLowerCase()] : undefined
  if (!m || unit === undefined) return null
  const inMs = Number(m[1]) * unit
  if (inMs < SOONEST_MS || inMs > LATEST_MS) return null
  return { inMs, note: m[3].trim().slice(0, NOTE_MAX) }
}

// How a time ahead reads after "I'll remind you": "in 20 minutes", "in 1 hour", "in 2 days".
export const aheadText = (ms: number) => {
  const plural = (n: number, word: string) => `in ${n} ${word}${n === 1 ? '' : 's'}`
  if (ms < HOUR) return plural(Math.max(1, Math.round(ms / MINUTE)), 'minute')
  if (ms < 48 * HOUR) return plural(Math.round(ms / HOUR), 'hour')
  return plural(Math.round(ms / (24 * HOUR)), 'day')
}

// A reminder this device holds: of a message of a P2P room or an encrypted place, or a note.
export interface HeldReminder {
  id: string
  // Milliseconds.
  dueAt: number
  note: string
  // Where its message is, to open: a P2P room's channel or the place key of an encrypted one.
  room: string | null
  channel: string | null
  message: string | null
  delivered: boolean
}

const held = obj({
  id: str({ min: 1, max: 64 }),
  dueAt: num(),
  note: str({ max: NOTE_MAX }),
  room: opt(str({ max: 200 })),
  channel: opt(str({ max: 200 })),
  message: opt(str({ max: 200 })),
  delivered: opt(bool),
})
const codec = versioned(
  1,
  obj({ list: arr(held, { max: 500 }) }).map(v =>
    v.list.map(r => ({
      id: r.id,
      dueAt: r.dueAt,
      note: r.note,
      room: r.room ?? null,
      channel: r.channel ?? null,
      message: r.message ?? null,
      delivered: r.delivered ?? false,
    }))
  ),
  list => ({ list }),
  [] as HeldReminder[]
)

export interface HeldReminders {
  list: () => HeldReminder[]
  add: (r: Omit<HeldReminder, 'delivered'>) => boolean
  snooze: (id: string, dueAt: number) => boolean
  remove: (id: string) => boolean
  delivered: (id: string) => boolean
}

// The reminders this device holds for account `owner` (and a P2P identity), in local storage.
export const heldReminders = (home: SettingPlace, owner: string): HeldReminders => {
  const key = home.scoped(`rchat_reminders:${owner}`)
  const list = () => codec.decode(readLocal(key))
  const save = (next: HeldReminder[]) => writeLocal(key, next.length ? codec.encode(next) : null)
  const change = (id: string, f: (r: HeldReminder) => HeldReminder) =>
    save(list().map(r => (r.id === id ? f(r) : r)))
  return {
    list,
    add: r => save([...list().filter(x => x.id !== r.id), { ...r, delivered: false }]),
    snooze: (id, dueAt) => change(id, r => ({ ...r, dueAt, delivered: false })),
    remove: id => save(list().filter(r => r.id !== id)),
    delivered: id => change(id, r => ({ ...r, delivered: true })),
  }
}

// Fires the held reminders of `book` as they come due, on `clock`: `tell` each once, with
// `missed` for the ones already past due when this starts. Answers the stop.
export const runHeld = (
  book: HeldReminders,
  clock: Pick<Time, 'now' | 'every'>,
  tell: (r: HeldReminder, missed: boolean) => void
): (() => void) => {
  const fire = (missed: boolean) => {
    const now = clock.now()
    for (const r of book.list())
      if (!r.delivered && r.dueAt <= now) {
        book.delivered(r.id)
        tell(r, missed)
      }
  }
  fire(true)
  return clock.every(CHECK_MS, () => fire(false))
}
