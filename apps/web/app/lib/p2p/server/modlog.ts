import type { LogEvent } from '../../audit_format'
import { timeouts } from '../acl/rules'
import { serverWire, type EventRecord } from '../db'
import type { ServerCtx } from './context'
import { purgeLog } from './purges'

// The moderation log of a server: its admitted ACL events that moderate or change the server,
// and the purges of messages that took effect between them, newest first, a page at a time.
// Every member reads it.

export const LOG_PAGE = 50

// What the log lists: invites, removals and bans, roles and who holds them, channels and their
// rules, categories, settings, invite codes and moves to a new copy, and timeouts in rooms whose
// rules read them. A member's own joining, leaving, profile and devices are left out.
const LOGGED = new Set([
  'add',
  'uninvite',
  'kick',
  'ban',
  'unban',
  'role_create',
  'role_move',
  'role_bits',
  'role_del',
  'role_meta',
  'assign',
  'revoke',
  'admin',
  'channel',
  'chperm',
  'category',
  'chcat',
  'settings',
  'code',
  'code_revoke',
  'upgrade',
  'migrate',
])

export interface LogPage {
  events: LogEvent[]
  // Where the next page starts (pass it as `before`), or null at the oldest.
  next: number | null
  // The last name of every role the room made, deleted ones included.
  roleNames: Record<string, string>
}

const contentOf = (r: EventRecord) => {
  const c = serverWire(r).c
  return c && typeof c === 'object' ? c : {}
}

// The room's role events in admission order: where each role stood after each of them, and
// each role's last name.
async function roleHistory(cx: ServerCtx, room: string) {
  const of = (type: string) =>
    cx.db.getAllFromIndex(
      'events',
      'room_type_sort',
      IDBKeyRange.bound([room, type, ''], [room, type, '￿'])
    )
  const recs = (await Promise.all(['role_create', 'role_move', 'role_del', 'role_meta'].map(of)))
    .flat()
    .filter((r): r is EventRecord & { aseq: number } => r.aseq !== undefined)
    .sort((x, y) => x.aseq - y.aseq)
  const pos = new Map<string, number>()
  const names: Record<string, string> = {}
  const orders = new Map<string, { before: string[]; after: string[] }>()
  const order = () =>
    [...pos].sort((x, y) => y[1] - x[1] || (x[0] < y[0] ? 1 : -1)).map(([id]) => id)
  for (const r of recs) {
    const c = contentOf(r)
    const role = typeof c.role === 'string' ? c.role : null
    const at = typeof c.pos === 'number' ? c.pos : null
    if (r.type === 'role_create') {
      if (at !== null) pos.set(r.id, at)
      if (typeof c.name === 'string') names[r.id] = c.name
    } else if (r.type === 'role_meta') {
      if (role && typeof c.name === 'string') names[role] = c.name
    } else if (r.type === 'role_del') {
      if (role) pos.delete(role)
    } else if (role && at !== null && pos.has(role)) {
      const before = order()
      pos.set(role, at)
      orders.set(r.id, { before, after: order() })
    }
  }
  return { names, orders }
}

// A page of the log: the events admitted before admission number `before` (null: the newest).
export async function moderationLog(
  cx: ServerCtx,
  room: string,
  before: number | null,
  limit = LOG_PAGE
): Promise<LogPage> {
  const range = IDBKeyRange.bound(
    [room, -Infinity],
    [room, before ?? Infinity],
    false,
    before !== null
  )
  const events: LogEvent[] = []
  const timed = timeouts(cx.sumOf(room).rules)
  let next: number | null = null
  let cursor = await cx.db.transaction('events').store.index('room_aseq').openCursor(range, 'prev')
  while (cursor) {
    const r = cursor.value
    if ((LOGGED.has(r.type) || (timed && r.type === 'timeout')) && r.aseq !== undefined) {
      if (events.length === limit) {
        next = events[events.length - 1].aseq
        break
      }
      events.push({ id: r.id, t: r.type, a: r.sender, at: r.effTs, c: contentOf(r), aseq: r.aseq })
    }
    cursor = await cursor.continue()
  }
  // The purges of the page's stretch of time: from its oldest event (the start of the room on
  // the last page) up to the oldest event of the page before it.
  const upper =
    before === null ? undefined : await cx.db.getFromIndex('events', 'room_aseq', [room, before])
  const hi = upper?.effTs ?? Infinity
  const lo = next === null ? -Infinity : events[events.length - 1].at
  for (const p of await purgeLog(cx, room, lo, hi, limit)) {
    const at = events.findIndex(e => e.at <= p.at)
    events.splice(at < 0 ? events.length : at, 0, p)
  }
  const { names, orders } = await roleHistory(cx, room)
  const acl = events.filter(e => e.t !== 'purge')
  const counts = acl.length
    ? await cx.host.counted(
        room,
        acl.map(e => e.id)
      )
    : []
  const undone = new Set(acl.filter((_, i) => counts[i] === false).map(e => e.id))
  return {
    events: events.map(e => {
      const order = orders.get(e.id)
      return { ...e, ...(order ? { order } : {}), ...(undone.has(e.id) ? { undone: true } : {}) }
    }),
    next,
    roleNames: names,
  }
}
