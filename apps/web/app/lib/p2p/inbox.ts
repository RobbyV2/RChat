import { answer, core } from './core_load'
import {
  DM_PLACE,
  P2P_INBOX,
  peerEntryKey,
  type InboxEntry,
  type InboxPlace,
  type InboxView,
} from '../inbox'
import type { GroupKind, InboxFilter } from '../types'
import { addressedGroups, readGroups, type PeerGroups } from './group_mentions'
import type { ChanCounts, RoomRecord } from './db'
import type { Membership } from './state'
import { LOCAL, RANGES, type Local } from './limits'
import { anything, arr, lit, obj } from '../schema'

// P2P keeps each ping beside its counter in a bounded list in the database's meta store.
// A ping is read once it is marked here (`seen`) or once its conversation
// or channel was read past it (`seq` at or below the read position): the counters stay the truth
// for badges, marking one ping takes one off them and never moves a read position.

export type P2pPingKind = 'mention' | 'reply' | 'reaction' | GroupKind

export interface PingRec {
  // The event that pinged: a message, or a reaction.
  id: string
  room: string
  // The server channel; null in a direct message.
  ch: string | null
  kind: P2pPingKind
  // Signed channel groups; role holdings are checked when the list is read.
  groups?: PeerGroups
  // This group is counted from the local inbox, so marking it must leave room counters alone.
  uncounted?: true
  actor: string
  // When it arrived here (ms) and its arrival number in the room.
  at: number
  seq: number
  emoji: string | null
  // A reaction: the message it is on.
  target: string | null
  seen: boolean
  // On a thread reply (or a reaction to one): the thread's root. Reading the channel leaves it;
  // reading the thread marks it.
  thread?: string | null
}

// What every stored ping row holds: ids, the sender, times and whether it was seen.
export type PingBase = Omit<PingRec, 'kind' | 'emoji' | 'groups' | 'uncounted'>

// The row of a ping of a room or DM that stores its events sealed (sealed_db.ts): what the ping
// is, its kind and emoji, is kept in `box`, a device record. The rest stays as it is, so the log
// is pruned and marked without opening it.
export interface SealedPing extends PingBase {
  box: Uint8Array
}

export type PingRow = PingRec | SealedPing

export const isSealedPing = (p: PingRow): p is SealedPing => 'box' in p

// What a sealed row keeps in its box.
export type PingWhat = Pick<PingRec, 'kind' | 'emoji' | 'groups' | 'uncounted'>

export const PING_LOG = 'inbox'
// limits.ts `inbox`: pings kept and for how long, the page, and how soon counts and reader tabs follow.
export type InboxLimits = Local['inbox']
export { P2P_INBOX, peerEntryKey, peerInboxId } from '../inbox'
export const P2P_DM_LABEL = 'P2P direct message'

const KINDS: readonly P2pPingKind[] = ['mention', 'reply', 'reaction', 'everyone', 'here', 'role']

const text = (x: unknown, max = 200) =>
  typeof x === 'string' && x.length > 0 && x.length <= max ? x : null
const num = (x: unknown) => (Number.isSafeInteger(x) && (x as number) >= 0 ? (x as number) : null)

// The kind and emoji of a ping, as a row or a box holds them; null when they are not well formed.
export const whatOf = (x: unknown): PingWhat | null => {
  if (typeof x !== 'object' || x === null) return null
  const o = x as Record<string, unknown>
  if (!KINDS.includes(o.kind as P2pPingKind)) return null
  const groups = readGroups(o.groups)
  if (o.groups !== undefined && !groups) return null
  return {
    kind: o.kind as P2pPingKind,
    emoji: o.emoji === null ? null : text(o.emoji, 64),
    ...(groups ? { groups, ...(o.uncounted === true ? { uncounted: true as const } : {}) } : {}),
  }
}

const recOf = (x: unknown): PingRow | null => {
  if (typeof x !== 'object' || x === null) return null
  const o = x as Record<string, unknown>
  const id = text(o.id)
  const room = text(o.room)
  const actor = text(o.actor)
  const at = num(o.at ?? o.ts)
  const seq = num(o.seq)
  if (!id || !room || !actor || at === null || seq === null) return null
  // An invalid channel or thread must not silently retarget a record to a DM or main chat.
  if (
    (o.ch != null && !text(o.ch)) ||
    (o.thread != null && !text(o.thread)) ||
    (o.target != null && !text(o.target))
  )
    return null
  const base: PingBase = {
    id,
    room,
    ch: o.ch === null ? null : text(o.ch),
    actor,
    at,
    seq,
    target: o.target === null ? null : text(o.target),
    seen: o.seen === true,
    thread: typeof o.thread === 'string' ? text(o.thread) : null,
  }
  if (o.box !== undefined)
    return o.box instanceof Uint8Array && o.box.byteLength <= 8192 ? { ...base, box: o.box } : null
  const what = whatOf(o)
  return what && { ...base, ...what }
}

// The stored list (`{v: 1, list}`), sealed rows as they are stored; anything unreadable is left
// out.
const logDoc = obj({ v: lit(1), list: arr(anything, { max: RANGES['inbox.pingsKept'][1] }) })

export const parseLog = (x: unknown): PingRow[] => {
  const read = logDoc.parse(x)
  if (!read.ok) return []
  const seen = new Set<string>()
  const out: PingRow[] = []
  for (const item of read.value.list) {
    const r = recOf(item)
    if (!r || seen.has(r.id)) continue
    seen.add(r.id)
    out.push(r)
  }
  return out
}

export const logValue = (list: PingRow[]) => ({ v: 1, list })

// Newest arrival first; ties by id, so the order is stable.
export const newerFirst = (a: PingBase, b: PingBase) =>
  b.at - a.at || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0)

// The list with new pings added: one per event, nothing older than `pingKeepMs`, at most
// `pingsKept` (the newest).
export const addPings = <T extends PingBase>(
  list: T[],
  add: T[],
  now: number,
  lim: Pick<InboxLimits, 'pingsKept' | 'pingKeepMs'> = LOCAL.inbox
): T[] => {
  const all = [...list, ...add]
  const rows = JSON.stringify(all.map(p => [p.id, p.at]))
  const order = answer<number[]>(
    core().pingRetention(rows, list.length, now, lim.pingKeepMs, lim.pingsKept)
  )
  return order.map(i => all[i])
}

export const markSeen = <T extends PingBase>(list: T[], ids: ReadonlySet<string>): T[] =>
  list.map(p => (ids.has(p.id) && !p.seen ? { ...p, seen: true } : p))

// Per-thread counts with `root` at `n` (dropped at 0).
export const withCount = (threads: Record<string, number>, root: string, n: number) => {
  const out = { ...threads }
  if (n > 0) out[root] = n
  else delete out[root]
  return out
}

// A channel's counters with `n` pings taken off (of `thread`'s, when given).
export const lessPings = (old: ChanCounts, n: number, thread: string | null): ChanCounts => {
  const next: ChanCounts = { ...old, pings: Math.max(0, old.pings - n) }
  if (thread && old.threads?.[thread]) {
    const threads = { ...old.threads }
    const left = threads[thread] - n
    if (left > 0) threads[thread] = left
    else delete threads[thread]
    if (Object.keys(threads).length) next.threads = threads
    else delete next.threads
  }
  return next
}

// A DM's thread pings are separate from its main counter.
export const lessDmPings = (room: RoomRecord, n: number, thread: string | null) => {
  if (!thread) return room.pings ? { ...room, pings: Math.max(0, room.pings - n) } : null
  const count = room.threads?.[thread]
  return count && room.threads
    ? { ...room, threads: withCount(room.threads, thread, count - n) }
    : null
}

export const lessChannelPings = (
  room: RoomRecord,
  ch: string,
  n: number,
  thread: string | null
) => {
  const old = room.chans?.[ch]
  if (!old?.pings || (thread && !old.threads?.[thread])) return null
  return { ...room, chans: { ...room.chans, [ch]: lessPings(old, n, thread) } }
}

// The counter a ping sits in: its conversation, or `{room}/{channel}`.
export const counterKey = (p: Pick<PingBase, 'room' | 'ch'>) =>
  p.ch === null ? p.room : `${p.room}/${p.ch}`

// Read positions by counter, from the stored rooms.
export const readSeqs = (rooms: readonly RoomRecord[]) => {
  const out = new Map<string, number>()
  for (const r of rooms) {
    if (r.kind !== 'server') out.set(r.id, r.readSeq)
    else for (const [ch, c] of Object.entries(r.chans ?? {})) out.set(`${r.id}/${ch}`, c.readSeq)
  }
  return out
}

export const pingUnread = (p: PingBase, readSeq: ReadonlyMap<string, number>) =>
  !p.seen && (!!p.thread || p.seq > (readSeq.get(counterKey(p)) ?? 0))

// What the inbox needs to know of P2P right now.
export interface PingWorld {
  readSeq: ReadonlyMap<string, number>
  // Conversations and the contact each is with.
  dms: ReadonlyMap<string, string>
  contacts: ReadonlySet<string>
  blocked: ReadonlySet<string>
  servers: Readonly<
    Record<
      string,
      {
        name: string
        me: Membership | null
        myRoles?: string[]
        roles?: readonly { id: string; name: string }[]
        channels: readonly { id: string; name: string }[]
      }
    >
  >
}

// The recipient's current roles decide which group remains addressed. Earlier clients stored
// single @everyone pings, which still address each joined member.
export const pingGroups = (p: PingRec, w: Pick<PingWorld, 'servers'>): GroupKind[] =>
  p.groups
    ? addressedGroups(p.groups, true, w.servers[p.room]?.myRoles ?? [])
    : p.kind === 'everyone' || p.kind === 'here' || p.kind === 'role'
      ? [p.kind]
      : []

// Pings of places still open to the user: a conversation with a contact who isn't blocked, or a
// channel of a server they are still in. Pings by blocked contacts never show.
export const pingVisible = (p: PingRec, w: PingWorld) => {
  if (w.blocked.has(p.actor)) return false
  if (p.ch === null) {
    const peer = w.dms.get(p.room)
    return peer === p.actor && w.contacts.has(peer) && !w.blocked.has(peer)
  }
  const v = w.servers[p.room]
  return !!v && v.me === 'join' && v.channels.some(c => c.id === p.ch)
}

const FILTER_KINDS: Record<InboxFilter, readonly P2pPingKind[]> = {
  mentions: ['mention', 'everyone', 'here', 'role'],
  replies: ['reply'],
  reactions: ['reaction'],
  friends: [],
}

// Whether a view lists a ping. P2P DMs are direct messages; a server place (the instance's) has
// no P2P pings.
export const pingInView = (p: PingRec, view: InboxView) =>
  (view.kind === null || FILTER_KINDS[view.kind].includes(p.kind)) &&
  (view.place === null || (view.place === DM_PLACE && p.ch === null))

const cursorOf = (p: PingRec) => `${p.at}:${p.id}`

const parseCursor = (c: string) => {
  const i = c.indexOf(':')
  const at = Number(c.slice(0, i))
  return i > 0 && Number.isSafeInteger(at) ? { at, id: c.slice(i + 1) } : null
}

// `b` comes after `a` in the list (arrived before it, or at the same time with a lower id).
const after = (a: Pick<PingRec, 'at' | 'id'>, b: Pick<PingRec, 'at' | 'id'>) =>
  b.at < a.at || (b.at === a.at && b.id < a.id)

// A page of a list sorted with `newerFirst`, after `cursor`.
export const pagePings = (sorted: PingRec[], cursor: string | null, size: number) => {
  const at = cursor === null ? null : parseCursor(cursor)
  const rest = at ? sorted.filter(p => after(at, p)) : cursor === null ? sorted : []
  const page = rest.slice(0, size)
  const last = page[page.length - 1]
  return { page, next: rest.length > size && last ? cursorOf(last) : null }
}

// "Mark all as read" goes down from the newest ping shown: pings that arrived after it stay
// unread, whatever time their message carries.
export const markAllTargets = (
  list: PingRec[],
  view: InboxView,
  shown: PingRec[],
  readSeq: ReadonlyMap<string, number>
): PingRec[] => {
  if (!shown.length) return []
  const top = [...shown].sort(newerFirst)[0]
  return list.filter(
    p => pingUnread(p, readSeq) && pingInView(p, view) && (p.id === top.id || after(top, p))
  )
}

// How many of the pings sit in each counter (a thread's count in its channel's).
export const byCounter = (list: readonly PingBase[]): Map<string, number> => {
  const out = new Map<string, number>()
  for (const p of list) out.set(counterKey(p), (out.get(counterKey(p)) ?? 0) + 1)
  return out
}

// The same per thread too (`{room}/{channel}#{root}`), for taking marked pings off the counters.
export const byThreadCounter = (list: readonly PingBase[]): Map<string, number> => {
  const out = new Map<string, number>()
  for (const p of list) {
    const k = p.thread ? `${counterKey(p)}#${p.thread}` : counterKey(p)
    out.set(k, (out.get(k) ?? 0) + 1)
  }
  return out
}

export const pingPlace = (p: PingRec, w: PingWorld): InboxPlace => {
  if (p.ch === null) return { kind: 'other', label: P2P_DM_LABEL }
  const v = w.servers[p.room]
  return {
    kind: 'channel',
    server: p.room,
    serverName: v?.name ?? 'P2P server',
    channel: v?.channels.find(c => c.id === p.ch)?.name ?? '',
    thread: !!p.thread,
  }
}

// A room's current display decision for exactly one notification. The event record
// itself does not establish visibility, the winning edit, or which reactions still show.
export type PingDisplay = ReadonlyMap<
  PingRec,
  {
    edit: string | null
    automated: boolean
  }
>

export interface PingText {
  edit?: string
  expiresAtMs?: number
  automated?: boolean
  content: string | null
  media: string | null
  mediaSpoiler: boolean
}

export const pingEntry = (
  p: PingRec,
  w: PingWorld,
  actorName: string,
  shown: PingText,
  adapter = P2P_INBOX
): InboxEntry => ({
  key: peerEntryKey(adapter, p.id),
  adapter,
  conversation: JSON.stringify([p.room, p.ch, p.thread ?? null]),
  message: p.kind === 'reaction' ? (p.target ?? p.id) : p.id,
  ...(shown.edit ? { edit: shown.edit } : {}),
  inThread: !!p.thread,
  id: p.seq,
  created_at: Math.floor(p.at / 1000),
  unread: pingUnread(p, w.readSeq),
  kind: p.groups ? (pingGroups(p, w)[0] ?? p.kind) : p.kind,
  actor: {
    username: p.actor,
    display_name: actorName,
    avatar_kind: 'identicon',
    avatar_color: null,
    avatar_image: null,
  },
  emoji: p.emoji,
  role:
    p.groups?.roles
      .map(id =>
        w.servers[p.room]?.myRoles?.includes(id)
          ? w.servers[p.room]?.roles?.find(r => r.id === id)?.name
          : null
      )
      .find(Boolean) ?? null,
  where: pingPlace(p, w),
  content: shown.content,
  media: shown.media,
  mediaSpoiler: shown.mediaSpoiler,
  ...(shown.automated ? { automated: true } : {}),
  ...(shown.expiresAtMs !== undefined ? { expiresAtMs: shown.expiresAtMs } : {}),
  order: p.at,
  raw: p,
})
