import type { P2pName } from './names'
import type { InboxFilter, InboxItem, InboxKind, UserRef } from './types'
import type { ViewingTarget } from './viewing'
import { previewParts } from './invite'
import { plainStamps } from './timestamps'

// What the inbox shows: the tab and the filters.
export interface InboxView {
  unread: boolean
  kind: InboxFilter | null
  // a server name, 'dms' for direct messages, or null for everywhere
  place: string | null
}

// Adapter IDs and event keys also identify live arrivals. Deriving them here keeps
// account setup independent of source registration and of the active client.
export const INSTANCE_INBOX = 'instance'
export const P2P_INBOX = 'p2p'
export const peerInboxId = (local: string) => `${P2P_INBOX}:${encodeURIComponent(local)}`
export const peerEntryKey = (adapter: string, id: string) => `${adapter}:${id}`

export const DM_PLACE = 'dms'

export const DEFAULT_VIEW: InboxView = { unread: true, kind: null, place: null }

// One row, whatever source it came from. `adapter` names the source that loaded it and handles
// opening and marking it read; `raw` is that source's own record.
export interface InboxEntry {
  key: string
  adapter: string
  // Stable within this adapter, including the thread. Never used as a display name.
  conversation?: string
  message?: string
  edit?: string
  // A local opaque reference to a sender on one specific peer identity.
  peerSender?: string
  expiresAtMs?: number
  automated?: boolean
  inThread?: boolean
  id: number
  created_at: number
  unread: boolean
  kind: InboxKind
  actor: UserRef
  emoji: string | null
  role: string | null
  where: InboxPlace
  content: string | null
  media: string | null
  mediaSpoiler: boolean
  // Order within the same second, higher first, as the source pages them (0 when it has none).
  order?: number
  raw: unknown
}

export type InboxPlace =
  | { kind: 'channel'; server: string; serverName: string; channel: string; thread: boolean }
  | { kind: 'dm' }
  | { kind: 'friends' }
  | { kind: 'other'; label: string }

export interface SourcePage {
  entries: InboxEntry[]
  next: string | null
}

export interface InboxPost {
  protection: string
  send(text: string, signal: AbortSignal, current: () => boolean): Promise<void>
}

// Only a freshly loaded row can provide a post to its own place. A consumer cannot supply
// a channel, recipient, local identity or thread separately.
export interface InboxOrigin {
  identity: string
  label: string
  post: InboxPost | null
  verify?: () => Promise<boolean>
}

// Hosted and P2P sources both load newest first. The panel merges their pages by time.
export interface InboxAdapter {
  id: string
  load: (view: InboxView, cursor: string | null, purpose?: 'automation') => Promise<SourcePage>
  origin?: (entry: InboxEntry) => InboxOrigin | null
  prepare?: (entries: InboxEntry[]) => Promise<void>
  identityLabel?: () => string
  // A listed channel can still need a local viewing choice before showing its preview.
  canList?: (entry: InboxEntry) => boolean
  canPreview?: (entry: InboxEntry) => boolean
  // How an entry names who it is from, where that isn't an account (a P2P key's name).
  actorName?: (entry: InboxEntry) => P2pName
  // The room whose local viewing choice reveals a closed entry's preview.
  previewTarget?: (entry: InboxEntry) => ViewingTarget | null
  markRead: (entry: InboxEntry) => Promise<void>
  markSome?: (entries: InboxEntry[]) => Promise<void>
  // Marks what `view` lists, up to the newest entries this source has shown (`shown`, newest
  // first), so notifications that arrive meanwhile stay unread.
  markAll: (view: InboxView, shown: InboxEntry[]) => Promise<void>
  open: (entry: InboxEntry) => void | Promise<void>
  // Its notifications that badge, when the store doesn't count them, and how to hear that the
  // count may have changed: the bell counts them and the list reloads when the count moves.
  // A suspended source can still be registered while its local counters reload.
  countReady?: () => boolean
  count?: () => number
  subscribe?: (onChange: () => void) => () => void
  // A loss of access invalidates even a closed panel's queued permissions.
  subscribeAccess?: (onChange: () => void) => () => void
  // Project local changes immediately. Invalidate also drops cursors and older cached pages.
  subscribeRows?: (
    onChange: (
      mode?: 'project' | 'refresh' | 'invalidate',
      affected?: (entry: InboxEntry) => boolean
    ) => void
  ) => () => void
}

// Paging state of one source.
export interface SourceState {
  entries: InboxEntry[]
  next: string | null
  done: boolean
  loading: boolean
  failed: boolean
}

export const freshSource = (): SourceState => ({
  entries: [],
  next: null,
  done: false,
  loading: false,
  failed: false,
})

// Newest first; ties by adapter, then the source's own order, then key, so the order is stable
// and matches how each source pages.
export const compareEntries = (a: InboxEntry, b: InboxEntry) =>
  b.created_at - a.created_at ||
  (a.adapter < b.adapter ? -1 : a.adapter > b.adapter ? 1 : 0) ||
  (b.order ?? 0) - (a.order ?? 0) ||
  (a.key < b.key ? 1 : a.key > b.key ? -1 : 0)

// The oldest entry a source has loaded while it has more: entries older than it may still be
// preceded by entries this source has not loaded yet. `null` for a finished source, and for an
// unfinished one with nothing loaded (it blocks everything).
const edge = (s: SourceState): InboxEntry | null | 'none' =>
  s.done ? null : s.entries.length ? s.entries[s.entries.length - 1] : 'none'

// The merged list: every source's entries in order, cut where an unfinished source might still
// have entries to fill in, so paging never shows an entry out of order.
export const mergeEntries = (sources: Record<string, SourceState>): InboxEntry[] => {
  const all = Object.values(sources)
    .flatMap(s => s.entries)
    .sort(compareEntries)
  let cut: InboxEntry | null = null
  for (const s of Object.values(sources)) {
    if (s.failed) continue
    const e = edge(s)
    if (e === 'none') return []
    if (e && (!cut || compareEntries(e, cut) < 0)) cut = e
  }
  if (!cut) return all
  const at = cut
  return all.filter(e => compareEntries(e, at) <= 0)
}

// The sources to load next: the ones whose edge is where the merged list stops.
export const sourcesToLoad = (sources: Record<string, SourceState>): string[] => {
  let cut: InboxEntry | null = null
  const out: string[] = []
  for (const [id, s] of Object.entries(sources)) {
    if (s.loading || s.failed) continue
    const e = edge(s)
    if (e === null) continue
    if (e === 'none') return [id]
    if (!cut || compareEntries(e, cut) < 0) {
      cut = e
      out.length = 0
      out.push(id)
    } else if (compareEntries(e, cut) === 0) out.push(id)
  }
  return out
}

export const hasMore = (sources: Record<string, SourceState>) =>
  Object.values(sources).some(s => !s.done)

// Marks exact rows read in place. They leave the Unread tab.
export const markedRead = (
  sources: Record<string, SourceState>,
  key: string | ReadonlySet<string>,
  unreadTab: boolean
): Record<string, SourceState> => {
  const out: Record<string, SourceState> = {}
  const matches = (e: InboxEntry) => (typeof key === 'string' ? e.key === key : key.has(e.key))
  for (const [id, s] of Object.entries(sources)) {
    const entries = unreadTab
      ? s.entries.filter(e => !matches(e))
      : s.entries.map(e => (matches(e) && e.unread ? { ...e, unread: false } : e))
    out[id] =
      entries.length === s.entries.length && entries.every((e, i) => e === s.entries[i])
        ? s
        : { ...s, entries }
  }
  return out
}

// Marks everything read in place. The Unread tab empties and stops paging (an old cursor would
// bring back rows that are being marked); the reload after the request fills it again.
export const allRead = (
  sources: Record<string, SourceState>,
  unreadTab: boolean
): Record<string, SourceState> => {
  const out: Record<string, SourceState> = {}
  for (const [id, s] of Object.entries(sources))
    out[id] = unreadTab
      ? { ...s, entries: [], next: null, done: true }
      : { ...s, entries: s.entries.map(e => (e.unread ? { ...e, unread: false } : e)) }
  return out
}

// A source's first page fetched again, merged into what is loaded: the page replaces the rows
// in its range (new ones appear, changed ones update, missing ones go), and the older rows of
// deeper pages stay with their cursor.
export const refreshHead = (prev: SourceState, page: SourcePage): SourceState => {
  const fresh: SourceState = {
    entries: page.entries,
    next: page.next,
    done: page.next === null,
    loading: false,
    failed: false,
  }
  const last = page.entries[page.entries.length - 1]
  if (page.next === null || !last) return fresh
  const keys = new Set(page.entries.map(e => e.key))
  // A burst replaced the entire head. Reusing the deeper cursor would skip the gap.
  if (!prev.entries.some(e => keys.has(e.key))) return fresh
  const older = prev.entries.filter(e => !keys.has(e.key) && compareEntries(e, last) > 0)
  if (!older.length) return fresh
  return { ...fresh, entries: [...page.entries, ...older], next: prev.next, done: prev.done }
}

// How long after this panel marks something read a lower badge count is taken as that mark
// (already shown) rather than a change elsewhere.
export const OWN_MARK_MS = 3000

// Whether a change of the badge count reloads the list: always when it went up, and when it
// went down unless this panel just marked something read.
export const refreshOnCount = (before: number, after: number, ownUntil: number, now: number) =>
  after !== before && (after > before || now >= ownUntil)

const KIND_TEXT: Record<InboxKind, string> = {
  mention: 'mentioned you',
  reply: 'replied to you',
  reaction: 'reacted to your message',
  everyone: 'mentioned @everyone',
  here: 'mentioned @here',
  role: 'mentioned your role',
  friend_request: 'sent you a friend request',
  friend_accept: 'accepted your friend request',
}

// The words after the actor's name.
export const inboxAction = (e: Pick<InboxEntry, 'kind' | 'emoji' | 'role'>) => {
  if (e.kind === 'reaction' && e.emoji) return `reacted ${e.emoji} to your message`
  if (e.kind === 'role' && e.role) return `mentioned @${e.role}`
  return KIND_TEXT[e.kind]
}

// The preview is absent in Streamer mode. A file stands in for empty message text.
export const inboxPreview = (
  e: Pick<InboxEntry, 'content' | 'media' | 'mediaSpoiler'>,
  streamer: boolean
) => {
  if (streamer) return null
  const parts = e.content && previewParts(plainStamps(e.content), true)
  if (parts && parts.some(p => p.text.trim())) return { kind: 'text' as const, parts }
  return e.media ? { kind: 'file' as const, name: e.media, spoiler: e.mediaSpoiler } : null
}

export const KIND_FILTERS: { value: InboxFilter | null; label: string }[] = [
  { value: null, label: 'All' },
  { value: 'mentions', label: 'Mentions' },
  { value: 'replies', label: 'Replies' },
  { value: 'reactions', label: 'Reactions' },
  { value: 'friends', label: 'Friends' },
]

// The server pages one second's items by source (friend, group, ping), then id, newest first.
const SOURCE_RANK: Record<InboxItem['source'], number> = { ping: 0, group: 1, friend: 2 }
const RANK_STEP = 2 ** 50

export const hostedEntryKey = (adapter: string, source: InboxItem['source'], id: number) =>
  `${adapter}:${source}:${id}`

// The instance's own notifications (`GET /api/inbox`) as an entry.
export const entryOf = (adapter: string, item: InboxItem): InboxEntry => ({
  key: hostedEntryKey(adapter, item.source, item.id),
  adapter,
  conversation: JSON.stringify([item.server, item.scope, item.thread_root_id]),
  ...(item.message_id !== null ? { message: String(item.message_id) } : {}),
  inThread: item.thread_root_id !== null,
  id: item.id,
  created_at: item.created_at,
  ...(item.expires_at != null ? { expiresAtMs: item.expires_at * 1000 } : {}),
  unread: item.unread,
  kind: item.kind,
  actor: item.actor,
  emoji: item.emoji,
  role: item.role,
  where:
    item.scope?.[0] === 'd'
      ? { kind: 'dm' }
      : item.source === 'friend'
        ? { kind: 'friends' }
        : {
            kind: 'channel',
            server: item.server ?? '',
            serverName: item.server_name ?? item.server ?? '',
            channel: item.channel_name ?? '',
            thread: item.thread_root_id !== null,
          },
  content: item.expires_at == null ? item.content : null,
  media: item.expires_at == null ? item.media_filename : null,
  mediaSpoiler: item.media_spoiler ?? false,
  order: SOURCE_RANK[item.source] * RANK_STEP + item.id,
  raw: item,
})
