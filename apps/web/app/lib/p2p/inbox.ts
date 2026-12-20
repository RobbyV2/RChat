import { storedText } from './store_adapter'
import { answer, core } from './core_load'
import { P2P_INBOX, peerEntryKey, type InboxEntry, type InboxPlace, type InboxView } from '../inbox'
import type { GroupKind } from '../types'
import { addressedGroups, type PeerGroups } from './group_mentions'
import { channelCounts, dmCounts } from './counts'
import type { RoomRecord } from './db'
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

export const whatOf = (x: unknown): PingWhat | null => {
  if (!x || typeof x !== 'object') return null
  const raw = core().pingWhat(storedText(x))
  return raw ? answer<PingWhat>(raw) : null
}

// The stored list (`{v: 1, list}`), sealed rows as they are stored; anything unreadable is left
// out.
const logDoc = obj({ v: lit(1), list: arr(anything, { max: RANGES['inbox.pingsKept'][1] }) })

export const parseLog = (x: unknown): PingRow[] => {
  const read = logDoc.parse(x)
  if (!read.ok) return []
  // Boxes stay in IndexedDB format. Only their length crosses the boundary. Whitelist
  // the columns before decoding so a stored field cannot masquerade as a sealed box.
  const boxes = new Map<number, Uint8Array>()
  const rows = read.value.list.map((item, i) => {
    if (!item || typeof item !== 'object') return null
    const {
      id,
      room,
      actor,
      ch,
      thread,
      target,
      at,
      ts,
      seq,
      seen,
      kind,
      groups,
      emoji,
      uncounted,
      box,
    } = item as Record<string, unknown>
    const base = { id, room, actor, ch, thread, target, at, ts, seq, seen }
    if (box === undefined) return { ...base, kind, groups, emoji, uncounted }
    if (!(box instanceof Uint8Array)) return null
    boxes.set(i, box)
    return { ...base, boxLength: box.byteLength }
  })
  const valid = answer<[number, PingRec][]>(
    core().pingLog('[' + rows.map(storedText).join(',') + ']')
  )
  return valid.map(([i, row]) => {
    const box = boxes.get(i)
    return box ? { ...row, box } : row
  })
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

export const lessDmPings = (room: RoomRecord, n: number, thread: string | null) =>
  dmCounts(room, { op: 'subtract', thread, n })

export const lessChannelPings = (room: RoomRecord, ch: string, n: number, thread: string | null) =>
  channelCounts(room, ch, { op: 'subtract', thread, n })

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
  core().pingUnread(p.seen, !!p.thread, p.seq, readSeq.get(counterKey(p)) ?? 0)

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
  const peer = w.dms.get(p.room)
  const v = w.servers[p.room]
  return core().pingVisible(
    p.ch === null,
    w.blocked.has(p.actor),
    peer === p.actor,
    w.contacts.has(p.actor),
    v?.me === 'join',
    !!v?.channels.some(c => c.id === p.ch)
  )
}

export const pingInView = (p: PingRec, view: InboxView) =>
  core().pingInView(p.kind, view.kind ?? undefined, p.ch === null, view.place ?? undefined)

const orderedRows = (rows: PingRec[]) => JSON.stringify(rows.map(p => [p.at, p.id]))

export const pagePings = (sorted: PingRec[], cursor: string | null, size: number) => {
  const [indices, next] = answer<[number[], string | null]>(
    core().pingPage(orderedRows(sorted), cursor ?? undefined, size)
  )
  return { page: indices.map(i => sorted[i]), next }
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
  const rows = list.map(p => ({
    at: p.at,
    id: p.id,
    kind: p.kind,
    direct: p.ch === null,
    seen: p.seen,
    thread: !!p.thread,
    seq: p.seq,
    read: readSeq.get(counterKey(p)) ?? 0,
  }))
  const indices = answer<number[]>(
    core().pingTargets(
      JSON.stringify(rows),
      orderedRows(shown),
      view.kind ?? undefined,
      view.place ?? undefined
    )
  )
  return indices.map(i => list[i])
}

const counters = (keys: string[]) => {
  const counts = answer<Record<string, number>>(core().pingCounts(JSON.stringify(keys)))
  // Map iteration follows the first occurrence in the log, including thread counters.
  return new Map(keys.map(key => [key, counts[key]]))
}
export const byCounter = (list: readonly PingBase[]) => counters(list.map(counterKey))
export const byThreadCounter = (list: readonly PingBase[]) =>
  counters(list.map(p => (p.thread ? counterKey(p) + '#' + p.thread : counterKey(p))))

export function groupDeltas(unread: readonly PingRec[], addressed: ReadonlySet<string>) {
  const rows = unread
    .filter(p => p.groups || p.kind === 'everyone')
    .map(p => [counterKey(p), addressed.has(p.id), !!p.uncounted])
  return new Map(
    Object.entries(answer<Record<string, number>>(core().pingDeltas(JSON.stringify(rows))))
  )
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
