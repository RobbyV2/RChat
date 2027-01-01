// Reminders, one module for both kinds: the times "Remind me" offers, the palette's
// `remind me in 2h stretch`, and the reminders this device holds for P2P and encrypted places,
// which fire while the app runs and say "Missed reminder" for the ones that came due while it
// was closed. Hosted reminders of readable messages and plain notes are held by the instance.

import { arr, bool, nullable, num, obj, opt, str } from './schema'
import { readLocal, versioned, writeLocal } from './settings'
import type { Notifier } from './platform/notifications'
import type { KeyScope } from './client/keys'
import type { RecordStore, Stored } from './platform/records'
import { webRecords } from './platform/web_records'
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

const LIMIT = 500
const pointer = opt(nullable(str({ max: 200 })))
const held = obj({
  id: str({ min: 1, max: 64 }),
  dueAt: num(),
  note: str({ max: NOTE_MAX }),
  room: pointer,
  channel: pointer,
  message: pointer,
  delivered: opt(bool),
}).map((r): HeldReminder => ({
  ...r,
  room: r.room ?? null,
  channel: r.channel ?? null,
  message: r.message ?? null,
  delivered: r.delivered ?? false,
}))
const codec = versioned(
  1,
  obj({ list: arr(held, { max: LIMIT }) }).map(v => v.list),
  list => ({ list }),
  [] as HeldReminder[]
)

type ReminderRecord = HeldReminder & Stored
const recordOf = (r: HeldReminder): ReminderRecord => ({ ...r, at: r.dueAt })
const valid = (rows: readonly ReminderRecord[]) =>
  rows.flatMap(row => {
    const parsed = held.parse(row)
    return parsed.ok ? [parsed.value] : []
  })

export const reminderTable = (scope: string) => 'rchat_reminders:' + scope

export async function forgetReminders(
  scope: string,
  alarm?: Notifier['reminder'],
  records: RecordStore = webRecords
) {
  const name = reminderTable(scope)
  const local = codec.decode(readLocal(name))
  writeLocal(name, null)
  const pending = new Set(local.filter(r => !r.delivered).map(r => r.id))
  try {
    if (alarm) {
      const book = records.open<ReminderRecord>(name)
      for (const row of valid(await book.list({ limit: LIMIT })))
        if (!row.delivered) pending.add(row.id)
    }
  } finally {
    if (alarm) await Promise.allSettled([...pending].map(id => alarm(scope, id, null)))
    await records.remove(name)
  }
}

export const heldReminders = (
  keys: Pick<KeyScope, 'local' | 'exactAccount'>,
  records: RecordStore = webRecords,
  alarm?: Notifier['reminder']
) => {
  const scope = keys.exactAccount()
  const key = reminderTable(scope)
  const legacy = keys.local('rchat_reminders')
  const table = records.open<ReminderRecord>(key)
  const local = () => codec.decode(readLocal(key) ?? readLocal(legacy))
  const save = (rows: HeldReminder[]) => {
    if (rows.length > LIMIT) throw new Error('You can keep up to 500 reminders on this device')
    if (!writeLocal(key, rows.length ? codec.encode(rows) : null))
      throw new Error('Could not save reminders on this device')
    writeLocal(legacy, null)
  }

  // Keep the old list until every write commits. A second tab or an interrupted
  // move must leave newer snoozes and already delivered reminders alone.
  const open = async () => {
    if (!(await table.durable())) {
      if (readLocal(key) === null && readLocal(legacy) !== null) save(local())
      return false
    }
    for (const source of [key, legacy]) {
      const raw = readLocal(source)
      if (raw === null) continue
      for (const r of codec.decode(raw))
        await table.revise(LIMIT, rows =>
          readLocal(source) === raw && !rows.some(row => row.id === r.id) ? recordOf(r) : null
        )
      if (readLocal(source) === raw) writeLocal(source, null)
    }
    return true
  }

  const change = async (id: string, edit: (r?: HeldReminder) => HeldReminder | null) => {
    let changed = false
    if (await open()) {
      await table.revise(LIMIT, rows => {
        const next = edit(valid(rows).find(r => r.id === id))
        changed = next !== null
        return next && recordOf(next)
      })
    } else {
      const rows = local()
      const next = edit(rows.find(r => r.id === id))
      if (next) {
        save([...rows.filter(r => r.id !== id), next])
        changed = true
      }
    }
    return changed
  }
  const list = async () => ((await open()) ? valid(await table.list({ limit: LIMIT })) : local())
  const schedule = async (id: string, at: number, stored: Promise<boolean>) => {
    const changed = await stored
    if (changed) await alarm?.(scope, id, at)
    return changed
  }
  const mark = ({ id, dueAt }: HeldReminder, delivered: boolean) =>
    change(id, r =>
      r && r.dueAt === dueAt && r.delivered !== delivered ? { ...r, delivered } : null
    )
  return {
    list,
    sync: async (now: number) => {
      if (!alarm) return
      for (const row of await list())
        if (!row.delivered && row.dueAt > now) await alarm(scope, row.id, row.dueAt)
    },
    add: (r: Omit<HeldReminder, 'delivered'>) =>
      schedule(
        r.id,
        r.dueAt,
        change(r.id, () => ({ ...r, delivered: false }))
      ),
    snooze: (id: string, dueAt: number) =>
      schedule(
        id,
        dueAt,
        change(id, r => (r ? { ...r, dueAt, delivered: false } : null))
      ),
    remove: async (id: string) => {
      if (await open()) await table.delete([id])
      else save(local().filter(r => r.id !== id))
      await alarm?.(scope, id, null)
    },
    delivered: (r: HeldReminder) => mark(r, true),
    release: (r: HeldReminder) => mark(r, false),
  }
}

export type HeldReminders = ReturnType<typeof heldReminders>

// Mark a reminder delivered before telling the user. Only one open window can
// claim it, and a reminder snoozed or dismissed during the check stays quiet.
export const runHeld = (
  book: HeldReminders,
  clock: Pick<Time, 'now' | 'every'>,
  tell: (r: HeldReminder, missed: boolean) => void,
  failed: (error: unknown) => void
) => {
  let active = true
  let checking = false
  let first = true
  let reported = false
  const fire = async () => {
    if (!active || checking) return
    checking = true
    try {
      const now = clock.now()
      for (const r of await book.list()) {
        if (!active) return
        if (r.delivered || r.dueAt > now || !(await book.delivered(r))) continue
        if (!active) {
          await book.release(r)
          return
        }
        tell(r, first)
      }
      first = false
      reported = false
    } catch (error) {
      if (active && !reported) failed(error)
      reported = true
    } finally {
      checking = false
    }
  }
  const ready = fire()
  const cancel = clock.every(CHECK_MS, fire)
  return {
    ready,
    stop: () => {
      active = false
      cancel()
    },
  }
}
