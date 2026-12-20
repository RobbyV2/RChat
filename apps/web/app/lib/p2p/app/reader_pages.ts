import { isRecord } from '../../bytes'
import { time } from '../../platform/time'
import { b64u, bytesOf, randomBytes } from '../canonical'
import type { ChannelLike } from '../leader'
import {
  inboxQuery,
  previewsOf,
  snapshotOf,
  type inboxPublisher,
  type InboxQuery,
} from './reader_inbox'
import type { PageOpts } from '../jump'
import type { MissedCall, P2pMessage } from '../dm'
import { isEventId } from '../content'
import { linkQuery, originOf, type Linked, type LinkQuery, type Origin } from './reader_links'

// A reader chooses its own window. Only the rendered rows for that window
// travel back, even when the holder has a different conversation open.
export type ReaderQuery = {
  room: string
  ch?: string
  opts?: PageOpts
} & (
  | { kind: 'chat' | 'pins' | 'threads' }
  | { kind: 'thread'; root: string }
  | { kind: 'around'; id: string }
  | { kind: 'unread'; seq: number }
)

export interface ReaderPage {
  messages: P2pMessage[]
  more: boolean
  newer?: boolean
  thread?: string
  unread?: { id: string; ts: number }
  missed?: MissedCall[]
  root?: P2pMessage | null
  threads?: { root: P2pMessage; last: string; pinged: boolean }[]
}

type FileQuery = { kind: 'file'; h: string; size: number }
type StoredFile = { h: string; size: number; done: true; type: string | null; own: boolean }

function fileQuery(x: unknown): FileQuery | null {
  if (!isRecord(x) || x.kind !== 'file') return null
  const { h, size } = x
  return typeof h === 'string' &&
    h.length === 43 &&
    bytesOf(h, 32) &&
    typeof size === 'number' &&
    Number.isSafeInteger(size) &&
    size >= 0
    ? { kind: 'file', h, size }
    : null
}

const key = (x: unknown): x is string => typeof x === 'string' && x.length > 0 && x.length <= 512

function queryOf(raw: unknown): ReaderQuery | null {
  if (!isRecord(raw) || !key(raw.room) || (raw.ch !== undefined && !key(raw.ch))) return null
  const { room, ch, kind, root } = raw
  if (kind === 'threads') return { room, ch, kind }
  if (kind === 'around') return key(raw.id) ? { room, ch, kind, id: raw.id } : null
  if (kind === 'unread') {
    const seq = raw.seq
    return typeof seq === 'number' && Number.isSafeInteger(seq) && seq >= 0
      ? { room, ch, kind, seq }
      : null
  }
  if (kind !== 'chat' && kind !== 'pins' && kind !== 'thread') return null
  const opts = raw.opts ?? {}
  if (!isRecord(opts)) return null
  const { limit, before, after, from, newer } = opts
  if (
    (limit !== undefined &&
      (typeof limit !== 'number' || !Number.isSafeInteger(limit) || limit < 1 || limit > 10_000)) ||
    (before !== undefined && !key(before)) ||
    (after !== undefined && !key(after)) ||
    (from !== undefined && !key(from)) ||
    (newer !== undefined && typeof newer !== 'boolean')
  )
    return null
  const window = { room, ch, opts: { limit, before, after, from, newer } }
  if (kind === 'thread') return key(root) ? { ...window, kind, root } : null
  return { ...window, kind }
}

const message = (m: unknown): m is P2pMessage =>
  isRecord(m) &&
  key(m.id) &&
  typeof m.body === 'string' &&
  typeof m.sender === 'string' &&
  typeof m.sortKey === 'string' &&
  Number.isSafeInteger(m.seq) &&
  Array.isArray(m.att) &&
  Array.isArray(m.mentions) &&
  Array.isArray(m.reactions)

function pageOf(x: unknown): x is ReaderPage {
  return (
    isRecord(x) &&
    typeof x.more === 'boolean' &&
    (x.newer === undefined || typeof x.newer === 'boolean') &&
    (x.thread === undefined || key(x.thread)) &&
    (x.unread === undefined ||
      (isRecord(x.unread) && key(x.unread.id) && Number.isSafeInteger(x.unread.ts))) &&
    Array.isArray(x.messages) &&
    x.messages.every(message) &&
    (x.threads === undefined ||
      (Array.isArray(x.threads) &&
        x.threads.every(
          t =>
            isRecord(t) &&
            message(t.root) &&
            typeof t.last === 'string' &&
            typeof t.pinged === 'boolean'
        ))) &&
    (x.root == null || message(x.root)) &&
    (x.missed === undefined || Array.isArray(x.missed))
  )
}

export async function serveReaderPage(
  raw: unknown,
  me: string,
  stream: string,
  channel: ChannelLike,
  load: (q: ReaderQuery) => Promise<ReaderPage | null>,
  current: () => boolean,
  inbox?: ReturnType<typeof inboxPublisher>,
  links?: (q: LinkQuery) => Promise<Origin | Linked | null>,
  files?: (q: FileQuery) => Promise<StoredFile | null>
) {
  if (!isRecord(raw) || raw.me !== me || raw.stream !== stream || !key(raw.id)) return
  const query = queryOf(raw.query)
  if (!current()) return
  const pings = inbox && inboxQuery(raw.query)
  const link = links && linkQuery(raw.query)
  const file = files && fileQuery(raw.query)
  const result = query
    ? load(query)
    : pings
      ? inbox!(pings)
      : link
        ? links!(link)
        : file
          ? files!(file)
          : null
  if (!result) return
  const page = await result.catch(() => null)
  if (!current()) return
  try {
    channel.postMessage({ page: { me, stream, id: raw.id, page } })
  } catch {
    // The requesting tab can recover from the store if the channel fails.
  }
}

// A null reply means cancelled or refused. Only an unavailable channel
// (undefined) permits the old read path, including a frozen leader.
export function readerPages(
  me: string,
  channel: ChannelLike | null,
  visible: (room: string, ch: string) => boolean
) {
  let stream: string | null = null
  let inbox = false
  let links = false
  let details = false
  const pending = new Map<string, (page: unknown) => void>()
  function ask<T>(
    query: ReaderQuery | InboxQuery | LinkQuery | FileQuery,
    decode: (raw: unknown) => T | undefined,
    allowed = () => true
  ) {
    if (!channel || !stream) return
    if (!allowed()) return Promise.resolve(null)
    const id = b64u(randomBytes(12))
    return new Promise<T | null | undefined>(resolve => {
      const finish = (page: T | null | undefined) => {
        pending.delete(id)
        cancel()
        resolve(allowed() ? page : null)
      }
      const cancel = time().after(1500, () => finish(undefined))
      pending.set(id, raw => {
        if (raw === null) return finish(null)
        const page = decode(raw)
        if (page !== undefined) finish(page)
      })
      try {
        channel.postMessage({ ask: 'page', me, stream, id, query })
      } catch {
        finish(undefined)
      }
    })
  }
  return {
    get holder() {
      return stream
    },
    get active() {
      return stream !== null && !!channel
    },
    follow(
      next: string | null,
      supportsInbox = false,
      supportsLinks = false,
      supportsDetails = false
    ) {
      inbox = supportsInbox
      links = supportsLinks
      details = supportsDetails
      if (stream === next) return
      stream = next
      for (const finish of pending.values()) finish(null)
    },
    receive(raw: unknown) {
      if (!isRecord(raw) || raw.me !== me || raw.stream !== stream || !key(raw.id)) return
      pending.get(raw.id)?.(raw.page)
    },
    read(query: ReaderQuery) {
      if (query.kind === 'threads' && !details) return
      if (!queryOf(query)) return
      return ask(
        query,
        raw => (pageOf(raw) ? raw : undefined),
        () => !query.ch || visible(query.room, query.ch)
      )
    },
    file(h: string, size: number) {
      if (!details) return
      const q = fileQuery({ kind: 'file', h, size })
      if (!q) return Promise.resolve(null)
      return ask<StoredFile>(q, raw => {
        if (
          !isRecord(raw) ||
          raw.h !== h ||
          raw.size !== size ||
          raw.done !== true ||
          typeof raw.own !== 'boolean' ||
          (raw.type !== null && !key(raw.type))
        )
          return
        // Never retain a blob, block hashes, progress or device-local picture scopes.
        return { h, size, done: true, own: raw.own, type: raw.type }
      })
    },
    changed(raw: unknown) {
      if (!links || !stream || !isRecord(raw) || raw.me !== me || raw.stream !== stream) return
      const { changed } = raw
      if (Array.isArray(changed) && changed.length <= 128 && changed.every(isEventId))
        return changed
    },
    link(room: string | null, ch: string | null, id: string) {
      if (!links) return
      const q = linkQuery({ kind: 'link', room, ch, id })
      if (!q) return Promise.resolve(null)
      return ask<Linked>(
        q,
        raw => {
          if (
            isRecord(raw) &&
            key(raw.room) &&
            (room === null || raw.room === room) &&
            ch === raw.ch &&
            message(raw.row) &&
            raw.row.id === id &&
            !raw.row.unavailable &&
            !raw.row.unreadable &&
            !raw.row.removed &&
            !raw.row.slowHidden &&
            !raw.row.noThread &&
            raw.row.expiresAt === undefined
          )
            return { room: raw.room, ch, row: raw.row }
        },
        () => !ch || (!!room && visible(room, ch))
      )
    },
    origin(id: string, title: boolean) {
      if (!links) return
      const q = linkQuery({ kind: 'origin', id, title })
      return q ? ask(q, raw => originOf(raw, id, title)) : Promise.resolve(null)
    },
    inbox() {
      if (inbox) return ask({ kind: 'inbox' }, snapshotOf)
    },
    previews(ids: string[], text: boolean) {
      const query = inbox && inboxQuery({ kind: 'previews', ids, text })
      if (query) return ask(query, raw => previewsOf(raw, ids.length, text))
    },
  }
}
