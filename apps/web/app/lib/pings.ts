import type { Ping, PingSummary, Unread } from './types'
import { pingToast, type Resolved } from './notify'

// Unseen pings under one key: the channel or DM scope for pings outside threads, `t<root id>` for
// pings on thread replies. `scope` is where the badge rolls up (the channel for a thread).
// `bulk` pings are known only by count (from /api/unreads or ping_count), all with ids up to
// `bulkUntil`; `ids` are pings that arrived live.
export interface PingCount {
  scope: string
  server: string | null
  bulk: number
  bulkUntil: number
  ids: number[]
  // Highest unseen direct mention in this bucket, from a typed ping or its server summary.
  lastMention?: number
}

export type Pings = Record<string, PingCount>

export const NO_PINGS: Pings = {}

export const pingKey = (ping: Ping) =>
  ping.thread_root_id !== null ? `t${ping.thread_root_id}` : ping.scope

export const pingCount = (p: PingCount | undefined) => (p ? p.bulk + p.ids.length : 0)

export const pingUntil = (p: PingCount | undefined) =>
  p ? p.ids.reduce((n, id) => Math.max(n, id), p.bulkUntil) : 0

const without = (pings: Pings, key: string): Pings => {
  if (!(key in pings)) return pings
  const out = { ...pings }
  delete out[key]
  return out
}

const put = (pings: Pings, key: string, p: PingCount): Pings =>
  pingCount(p) > 0 ? { ...pings, [key]: p } : without(pings, key)

export const addPing = (pings: Pings, ping: Ping): Pings => {
  const key = pingKey(ping)
  const cur = pings[key]
  if (cur && (ping.id <= cur.bulkUntil || cur.ids.includes(ping.id))) {
    if (ping.kind === 'mention' && ping.id === cur.bulkUntil && ping.id > (cur.lastMention ?? 0))
      return put(pings, key, { ...cur, lastMention: ping.id })
    return pings
  }
  return put(pings, key, {
    scope: ping.scope,
    server: ping.server,
    bulk: cur?.bulk ?? 0,
    bulkUntil: cur?.bulkUntil ?? 0,
    ids: [...(cur?.ids ?? []), ping.id],
    lastMention:
      ping.kind === 'mention' ? Math.max(ping.id, cur?.lastMention ?? 0) : cur?.lastMention,
  })
}

// Drops the pings under `key` with ids up to `until` (all of them by default). Counted pings
// newer than `until` stay.
export const clearPings = (pings: Pings, key: string, until = Infinity): Pings => {
  const cur = pings[key]
  if (!cur) return pings
  const bulkGone = cur.bulk > 0 && cur.bulkUntil <= until
  const ids = cur.ids.filter(id => id > until)
  const mentionGone = cur.lastMention !== undefined && cur.lastMention <= until
  if (!bulkGone && ids.length === cur.ids.length && !mentionGone) return pings
  return put(pings, key, {
    ...cur,
    bulk: bulkGone ? 0 : cur.bulk,
    bulkUntil: bulkGone ? 0 : cur.bulkUntil,
    ids,
    lastMention: (cur.lastMention ?? 0) > until ? cur.lastMention : undefined,
  })
}

// The keys and counts a scope summary (an /api/unreads item or a ping_count event) describes.
const summaryPings = (
  before: Pings,
  scope: string,
  server: string | null,
  sum: PingSummary
): [string, PingCount][] => {
  const threads = sum.thread_pings ?? []
  const top = (sum.pings ?? 0) - threads.reduce((n, t) => n + t.pings, 0)
  const out: [string, PingCount][] = []
  const add = (key: string, bulk: number, bulkUntil: number, mention: number | undefined) => {
    if (bulk <= 0) return
    // Older instances report just the newest unseen ID. An exact match preserves a known mention.
    const lastMention = mention ?? (before[key]?.lastMention === bulkUntil ? bulkUntil : 0)
    out.push([
      key,
      { scope, server, bulk, bulkUntil, ids: [], ...(lastMention ? { lastMention } : {}) },
    ])
  }
  add(scope, top, sum.pings_until ?? 0, sum.mention_until)
  for (const t of threads) add(`t${t.root_id}`, t.pings, t.pings_until, t.mention_until)
  return out
}

// Replaces everything under `scope` (its own key and its threads) with the summary.
export const setScopePings = (
  pings: Pings,
  scope: string,
  server: string | null,
  sum: PingSummary
): Pings => {
  const out: Pings = {}
  for (const [key, p] of Object.entries(pings)) if (p.scope !== scope) out[key] = p
  for (const [key, p] of summaryPings(pings, scope, server, sum)) out[key] = p
  return out
}

export const forgetPings = (
  pings: Pings,
  drop: (scope: string, p: PingCount) => boolean
): Pings => {
  const kept = Object.entries(pings).filter(([, p]) => !drop(p.scope, p))
  return kept.length === Object.keys(pings).length ? pings : Object.fromEntries(kept)
}

// Server counts from GET /api/unreads win, except for keys that changed locally while the
// request was in flight (a live ping or a read since `before`) and scopes it does not list.
export const mergePings = (before: Pings, current: Pings, items: Unread[]): Pings => {
  const out: Pings = {}
  for (const i of items)
    for (const [key, p] of summaryPings(before, i.scope, i.server, i))
      if (current[key] === before[key]) out[key] = p
  for (const [key, p] of Object.entries(current))
    if (p !== before[key] || !messageScope(p.scope)) out[key] = p
  return out
}

// Channel and DM scopes; others (`friends`) are not in /api/unreads.
const messageScope = (scope: string) => scope[0] === 'c' || scope[0] === 'd'

const sum = (pings: Pings, pick: (p: PingCount) => boolean) => {
  let n = 0
  for (const p of Object.values(pings)) if (pick(p)) n += pingCount(p)
  return n
}

// A channel or DM row's count, its threads included.
export const scopePings = (pings: Pings, scope: string) => sum(pings, p => p.scope === scope)

export const serverPings = (pings: Pings, server: string) => sum(pings, p => p.server === server)

export const dmPings = (pings: Pings) => sum(pings, p => p.scope[0] === 'd')

export const totalPings = (pings: Pings) => sum(pings, () => true)

// The pings that count toward badges.
export const shownPings = (
  pings: Pings,
  shown: (scope: string, server: string | null) => boolean
) => {
  const kept = Object.entries(pings).filter(([, p]) => shown(p.scope, p.server))
  return kept.length === Object.keys(pings).length ? pings : Object.fromEntries(kept)
}

export const badgeText = (n: number) => (n > 99 ? '99+' : String(n))

export interface Watching {
  view: string | null
  thread: number | null
  following: (key: string) => boolean
  visible: boolean
}

export interface PingAlert {
  toast: boolean
  badge: boolean
}

// What an incoming ping does. Seen in place (its message is on screen and the view follows the
// bottom) means no toast and no badge: the scope is marked seen instead. Otherwise it is counted
// (badges hide it under "Nothing", see `pingShown`) and toasts unless the scope is muted or set
// to "Nothing".
export const pingAlert = (
  ping: Pick<Ping, 'scope' | 'thread_root_id'>,
  w: Watching,
  rule?: Resolved
): PingAlert => {
  const seen =
    w.visible &&
    (ping.thread_root_id !== null
      ? w.thread === ping.thread_root_id && w.following(`t${ping.thread_root_id}`)
      : w.view === ping.scope && w.following(ping.scope))
  return { toast: pingToast(rule ?? { level: 'mentions', muted: false }, seen), badge: !seen }
}

const ACTION: Record<Ping['kind'], string> = {
  mention: 'mentioned you',
  reply: 'replied to you',
  reaction: 'reacted to your message',
  friend_request: 'sent you a friend request',
  friend_accept: 'accepted your friend request',
}

export const pingAction = (ping: Ping, channel: string | null) => {
  const what =
    ping.kind === 'reaction' && ping.emoji
      ? `reacted ${ping.emoji} to your message`
      : ACTION[ping.kind]
  return channel ? `${what} in #${channel}` : what
}
