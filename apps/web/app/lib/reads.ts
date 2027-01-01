import { backoffDelay } from './backoff'
import type { ReadMark } from './lists'
import { clearPings, pingCount, type Pings } from './pings'
import type { Unread } from './types'
import { time } from './platform/time'
import type { Cancel, Time } from './clock'

export interface ReadQueue {
  mark: (scope: string, id: number) => void
  seen: (scope: string, id: number) => void
  flush: (scope?: string) => Promise<void>
  clear: () => void
  queued: () => number
  pending: (scope: string) => number
  // The scope's position moved back to `id`: what waits past it is dropped.
  rewind: (scope: string, id: number) => void
}

const READ_DELAY = 2_000
const READ_MAX_WAIT = 5_000
const READ_RETRY_CAP = 60_000
// How many tries of one scope's mark fail in a row before the person is told.
export const READ_TROUBLE_AFTER = 3

const permanent = (err: unknown) => {
  const status = (err as { status?: unknown } | null)?.status
  return typeof status === 'number' && status >= 400 && status < 500 && status !== 429
}

export const createReadQueue = (opts: {
  send: (scope: string, id: number) => Promise<unknown>
  delay?: number
  maxWait?: number
  time?: Pick<Time, 'now' | 'after'>
  retryDelay?: (attempt: number) => number
  // Hears the failure once a mark has failed `READ_TROUBLE_AFTER` times running, and null once
  // no mark is failing.
  trouble?: (error: unknown) => void
}): ReadQueue => {
  const delay = opts.delay ?? READ_DELAY
  const maxWait = opts.maxWait ?? READ_MAX_WAIT
  const clock = opts.time ?? time()
  const now = () => clock.now()
  const retryDelay =
    opts.retryDelay ?? (attempt => backoffDelay(attempt, Math.random, 1_000, READ_RETRY_CAP))
  const sent = new Map<string, number>()
  const active = new Map<string, object>()
  const queue = new Map<string, { id: number; since: number; at?: number }>()
  const failures = new Map<string, number>()
  let timer: Cancel | null = null
  let troubled = false

  const settled = (scope?: string) => {
    if (scope === undefined) failures.clear()
    else failures.delete(scope)
    if (!troubled || failures.size > 0) return
    troubled = false
    opts.trouble?.(null)
  }

  const drop = (scope: string) => {
    queue.delete(scope)
    if (!queue.size) {
      timer?.()
      timer = null
    }
    settled(scope)
  }

  const send = (scope: string, id: number) => {
    sent.set(scope, id)
    // After a rewind even a read of the same message is a new request.
    const request = {}
    active.set(scope, request)
    const finish = () => active.get(scope) === request && active.delete(scope)
    return opts.send(scope, id).then(
      () => {
        if (finish() && (queue.get(scope)?.id ?? 0) <= id) settled(scope)
      },
      (err: unknown) => {
        if (!finish()) return
        if (sent.get(scope) === id) sent.delete(scope)
        if (permanent(err)) {
          settled(scope)
          return
        }
        const cur = queue.get(scope)
        if (cur && cur.id > id) return
        const attempt = (failures.get(scope) ?? 0) + 1
        failures.set(scope, attempt)
        if (attempt === READ_TROUBLE_AFTER) {
          troubled = true
          opts.trouble?.(err)
        }
        queue.set(scope, { id, since: cur?.since ?? now(), at: now() + retryDelay(attempt) })
        schedule()
      }
    )
  }

  const flush = (scope?: string) => {
    const scopes = scope === undefined ? [...queue.keys()] : [scope]
    const sending: Promise<void>[] = []
    for (const s of scopes) {
      const q = queue.get(s)
      if (!q) continue
      queue.delete(s)
      if (q.id > (sent.get(s) ?? 0)) sending.push(send(s, q.id))
    }
    if (timer !== null && queue.size === 0) {
      timer()
      timer = null
    }
    return Promise.all(sending).then(() => {})
  }

  const flushDue = () => {
    const t = now()
    for (const [s, q] of [...queue]) if (q.at === undefined || q.at <= t) flush(s)
    if (queue.size) schedule()
  }

  const schedule = () => {
    timer?.()
    timer = null
    if (!queue.size) return
    let next = Infinity
    for (const q of queue.values())
      next = Math.min(next, q.at ?? Math.min(now() + delay, q.since + maxWait))
    timer = clock.after(Math.max(0, next - now()), () => {
      timer = null
      flushDue()
    })
  }

  return {
    mark: (scope, id) => {
      const cur = queue.get(scope)
      if (id <= Math.max(sent.get(scope) ?? 0, cur?.id ?? 0)) return
      queue.set(scope, { id, since: cur?.since ?? now(), at: cur?.at })
      schedule()
    },
    seen: (scope, id) => {
      if (id < (sent.get(scope) ?? 0)) return
      sent.set(scope, id)
      active.delete(scope)
      if (id >= (queue.get(scope)?.id ?? 0)) drop(scope)
    },
    flush,
    clear: () => {
      active.clear()
      timer?.()
      timer = null
      queue.clear()
      sent.clear()
      settled()
    },
    queued: () => queue.size,
    pending: scope => Math.max(queue.get(scope)?.id ?? 0, sent.get(scope) ?? 0),
    rewind: (scope, id) => {
      active.delete(scope)
      if ((sent.get(scope) ?? 0) > id) sent.set(scope, id)
      drop(scope)
    },
  }
}

export const mergeReads = (
  before: Record<string, ReadMark>,
  current: Record<string, ReadMark>,
  items: Unread[],
  pending: (scope: string) => number
): Record<string, ReadMark> => {
  const out: Record<string, ReadMark> = {}
  for (const [scope, mark] of Object.entries(current)) if (mark !== before[scope]) out[scope] = mark
  for (const i of items) {
    const local = current[i.scope]
    const lastRead = Math.max(i.last_read, local?.lastRead ?? 0, pending(i.scope))
    out[i.scope] = {
      lastRead,
      latest: Math.max(i.latest, local?.latest ?? 0, lastRead),
      server: i.server ?? local?.server,
    }
  }
  return out
}

// A scope's mark once an own message `id` is in it, off the view the user watches: the message is
// no sign that anything before it was seen, so the mark stays as it is and only reads move it.
// `latest` counts messages from someone else, as on the server, so an own message makes no dot.
export const ownRead = (mark: ReadMark | undefined, id: number): ReadMark =>
  mark ?? { lastRead: id, latest: id }

// Most scopes one POST /api/read/batch takes.
export const READ_BATCH_MAX = 200

export const chunked = <T>(list: readonly T[], size = READ_BATCH_MAX): T[][] => {
  const out: T[][] = []
  for (let i = 0; i < list.length; i += size) out.push(list.slice(i, i + size))
  return out
}

// The keys "Mark as read" sends for the channel and DM scopes `pick` accepts: unread scopes,
// scopes with pings, and the threads (`t<root id>`) with pings in them. Mutes do not matter.
export const markTargets = (
  reads: Record<string, ReadMark>,
  pings: Pings,
  pick: (scope: string, server: string | null) => boolean
): string[] => {
  const out = new Set<string>()
  for (const [scope, r] of Object.entries(reads))
    if (r.latest > r.lastRead && scope[0] !== 't' && pick(scope, r.server ?? null)) out.add(scope)
  for (const [key, p] of Object.entries(pings))
    if (pingCount(p) > 0 && pick(p.scope, p.server)) out.add(key)
  return [...out]
}

// Adds the thread keys with pings under the given channel scopes.
export const withThreads = (keys: readonly string[], pings: Pings): string[] => {
  const out = new Set(keys)
  for (const [key, p] of Object.entries(pings)) if (out.has(p.scope)) out.add(key)
  return [...out]
}

// Local state once `keys` are read: positions move to the newest known message and every ping
// under the keys is gone.
export const markedRead = (
  reads: Record<string, ReadMark>,
  pings: Pings,
  keys: readonly string[]
): { reads: Record<string, ReadMark>; pings: Pings } => {
  let nextReads = reads
  let nextPings = pings
  for (const key of keys) {
    nextPings = clearPings(nextPings, key)
    const r = nextReads[key]
    if (key[0] !== 't' && r && r.latest > r.lastRead) {
      if (nextReads === reads) nextReads = { ...reads }
      nextReads[key] = { ...r, lastRead: r.latest }
    }
  }
  return { reads: nextReads, pings: nextPings }
}
