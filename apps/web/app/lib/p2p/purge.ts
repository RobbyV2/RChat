import { isRecord } from '../bytes'
import { isEventId } from './content'
import { isKeyId } from './keys'
import { RateWindow } from './rate'

// A purge deletes many messages of one channel (or one thread, or a direct conversation) at
// once: the ones it lists, or the ones a time range covers. Whether it may delete a message is
// decided where it is shown, message by message.

export const isRemoval = (type: string) => type === 'redact' || type === 'purge'

// Most messages a purge lists, and most it leaves out of a range.
export const PURGE_IDS = 200
// Purges one sender signs, and one link takes, in a minute.
export const PURGE_PER_MIN = 20
// Authors a moderation log line of one purge names.
export const PURGE_AUTHORS = 10

export interface PurgeRange {
  // Messages signed after `from` (absent: from the start), up to `to`.
  to: number
  from: number | null
  // Only this author's messages.
  by: string | null
}

export interface Purge {
  // The thread a range stays in; null: the messages outside threads.
  thread: string | null
  ids: ReadonlySet<string> | null
  range: PurgeRange | null
  except: ReadonlySet<string>
}

// What a purge asks for as it is signed.
export interface PurgeReq {
  thread?: string
  ids?: string[]
  range?: { to: number; from?: number; by?: string }
  except?: string[]
}

const NONE: ReadonlySet<string> = new Set()

const idList = (x: unknown, min: number): ReadonlySet<string> | null =>
  Array.isArray(x) && x.length >= min && x.length <= PURGE_IDS && x.every(isEventId)
    ? new Set(x as string[])
    : null

const time = (x: unknown): x is number => Number.isSafeInteger(x) && (x as number) >= 0

// The purge a content says, or null when it says none that can be read. Fields this version
// does not know are left alone.
export const readPurge = (c: unknown): Purge | null => {
  if (!isRecord(c)) return null
  const thread = c.thread === undefined ? null : isEventId(c.thread) ? c.thread : undefined
  if (thread === undefined) return null
  const hasIds = c.ids !== undefined
  const hasRange = c.range !== undefined
  if (hasIds === hasRange) return null
  if (hasIds) {
    const ids = idList(c.ids, 1)
    return ids && c.except === undefined ? { thread, ids, range: null, except: NONE } : null
  }
  const r = c.range
  if (!isRecord(r) || !time(r.to)) return null
  if (r.from !== undefined && !time(r.from)) return null
  if (r.by !== undefined && !isKeyId(r.by)) return null
  const except = c.except === undefined ? NONE : idList(c.except, 0)
  if (!except) return null
  return {
    thread,
    ids: null,
    range: { to: r.to, from: (r.from as number | undefined) ?? null, by: (r.by as string) ?? null },
    except,
  }
}

// The fields of a purge as they are signed, from a request. Throws on one that can't be read
// back.
export const purgeBody = (req: PurgeReq): Record<string, unknown> => {
  const c: Record<string, unknown> = {}
  if (req.thread !== undefined) c.thread = req.thread
  if (req.ids !== undefined) c.ids = req.ids
  if (req.range !== undefined) {
    const range: Record<string, unknown> = { to: req.range.to }
    if (req.range.from !== undefined) range.from = req.range.from
    if (req.range.by !== undefined) range.by = req.range.by
    c.range = range
  }
  if (req.except?.length) c.except = req.except
  if (!readPurge(c)) throw new Error('Choose messages to delete')
  return c
}

// The purge fields of a content, kept as they are when they read as a purge.
export const purgeFields = (c: Record<string, unknown>): Record<string, unknown> => {
  if (!readPurge(c)) return {}
  const out: Record<string, unknown> = {}
  for (const k of ['thread', 'ids', 'range', 'except']) if (c[k] !== undefined) out[k] = c[k]
  return out
}

export interface PurgeTarget {
  id: string
  // When it was signed, who wrote it, and the thread it is a reply in.
  ts: number
  author: string
  thread: string | null
}

// Whether a purge signed at `at` names `t`: listed, or inside its range and thread, by the
// author it asks for, and not left out. A range never reaches past the purge's own time.
export const purgeNames = (p: Purge, at: number, t: PurgeTarget): boolean => {
  if (p.ids) return p.ids.has(t.id)
  const r = p.range
  if (!r || p.except.has(t.id) || p.thread !== t.thread) return false
  if (r.by !== null && r.by !== t.author) return false
  return (r.from === null || r.from < t.ts) && t.ts <= Math.min(r.to, at)
}

// Requests that together delete `ids`, at most `PURGE_IDS` each.
export const purgeChunks = (ids: readonly string[], thread?: string): PurgeReq[] => {
  const out: PurgeReq[] = []
  for (let i = 0; i < ids.length; i += PURGE_IDS)
    out.push({ ...(thread === undefined ? {} : { thread }), ids: ids.slice(i, i + PURGE_IDS) })
  return out
}

export const PURGE_PACE_TEXT = 'You are deleting too fast. Try again in a minute.'

// Messages looked at for a count; past it the count is a lower bound.
export const PURGE_WALK = 5000

// What a purge would delete among the messages held here.
export interface PurgeCount {
  held: number
  // The walk stopped early, or older messages are not on this device.
  more: boolean
}

const paces = new WeakMap<object, RateWindow>()

// Whether `owner` may sign one more purge now; noting it when so.
export const purgePaced = (owner: object, now: number) => {
  let pace = paces.get(owner)
  if (!pace) paces.set(owner, (pace = new RateWindow(60_000, Infinity)))
  if (pace.count(now) >= PURGE_PER_MIN) return false
  pace.note(now)
  return true
}
