import { readEntry } from './redact'
import type { RecordStore, RecordTable } from '../platform/records'
import type { LogEntry, LogPrefs } from './types'
import { bool, jsonOr, lit, num, obj, orElse } from '../schema'

export const TABLE = 'rchat_cmdlog'
export const PREFS = 'rchat_cmdlog_prefs'
export const DAY_CHOICES: readonly number[] = [7, 30, 90, 365]
export const MAX_MIN = 100
export const MAX_MAX = 5000
export const PRUNE_EVERY = 50

const DAY_MS = 86_400_000
const MOVE_PAGE = 200

export const DEFAULT_PREFS: LogPrefs = {
  v: 1,
  on: true,
  days: 30,
  max: 1000,
  keep_after_sign_out: false,
}

export const tableName = (account: string) => `${TABLE}:${account}`
export const prefsKey = (account: string) => `${PREFS}:${account}`

export const logPrefs = obj({
  v: lit(1),
  on: orElse(bool, DEFAULT_PREFS.on),
  days: orElse(
    num().refine(days => DAY_CHOICES.includes(days), 'a day choice'),
    DEFAULT_PREFS.days
  ),
  max: orElse(
    num().map(max => Math.min(MAX_MAX, Math.max(MAX_MIN, Math.floor(max)))),
    DEFAULT_PREFS.max
  ),
  keep_after_sign_out: orElse(bool, DEFAULT_PREFS.keep_after_sign_out),
})

export const parsePrefs = (raw: string | null): LogPrefs => jsonOr(raw, logPrefs, DEFAULT_PREFS)

export const pruneOpts = (prefs: LogPrefs, now: number) => ({
  olderThan: now - prefs.days * DAY_MS,
  keep: prefs.max,
})

export const prune = (table: RecordTable<LogEntry>, prefs: LogPrefs, now: number) =>
  table.prune(pruneOpts(prefs, now))

export const forget = (store: RecordStore, account: string) => store.remove(tableName(account))

export const signedOut = async (store: RecordStore, account: string, prefs: LogPrefs) => {
  if (!prefs.keep_after_sign_out) await forget(store, account)
}

// Moves the entries of a P2P identity to the table of the account it moved to; resolves to how
// many moved.
export const moveIdentity = async (
  from: RecordTable<LogEntry>,
  to: RecordTable<LogEntry>,
  identity: string,
  account: string,
  source: string,
  current: () => boolean = () => true
) => {
  if (from === to || !identity) return 0
  let moved = 0
  let before: LogEntry | undefined
  let left = MAX_MAX
  while (left > 0 && current()) {
    const page = await from.list({ before, limit: MOVE_PAGE })
    if (!page.length || !current()) break
    left -= page.length
    before = page[page.length - 1]
    const mine = page.flatMap(value => {
      const entry = readEntry(value, source)
      if (entry?.actor.identity !== identity) return []
      return [
        {
          ...entry,
          actor: { account, identity },
          ...(entry.undo === 'available' ? { undo: 'expired' as const } : {}),
        },
      ]
    })
    if (!mine.length) continue
    await to.put(mine)
    await from.delete(mine.map(e => e.id))
    moved += mine.length
  }
  return moved
}
