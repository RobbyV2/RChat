import { isRecord } from '../../bytes'
import { time } from '../../platform/time'
import { b64u, randomBytes } from '../canonical'
import type { ChannelLike } from '../leader'
import type { PageOpts } from '../jump'
import type { MissedCall, P2pMessage } from '../dm'

// A reader chooses its own window. Only the rendered rows for that window
// travel back, even when the holder has a different conversation open.
export type ReaderQuery = {
  room: string
  ch?: string
  opts?: PageOpts
} & ({ kind: 'chat' | 'pins' } | { kind: 'thread'; root: string })

export interface ReaderPage {
  messages: P2pMessage[]
  more: boolean
  missed?: MissedCall[]
  root?: P2pMessage | null
}

const key = (x: unknown): x is string => typeof x === 'string' && x.length > 0 && x.length <= 512

function queryOf(raw: unknown): ReaderQuery | null {
  if (!isRecord(raw) || !key(raw.room) || (raw.ch !== undefined && !key(raw.ch))) return null
  const { room, ch, kind, root } = raw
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

const message = (m: unknown) =>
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
    Array.isArray(x.messages) &&
    x.messages.every(message) &&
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
  current: () => boolean
) {
  if (!isRecord(raw) || raw.me !== me || raw.stream !== stream || !key(raw.id)) return
  const query = queryOf(raw.query)
  if (!query || !current()) return
  const page = await load(query).catch(() => null)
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
  type Result = ReaderPage | null | undefined
  let stream: string | null = null
  const pending = new Map<string, (page: Result) => void>()
  return {
    get holder() {
      return stream
    },
    get active() {
      return stream !== null && !!channel
    },
    follow(next: string | null) {
      if (stream === next) return
      stream = next
      for (const finish of pending.values()) finish(null)
    },
    receive(raw: unknown) {
      if (!isRecord(raw) || raw.me !== me || raw.stream !== stream || !key(raw.id)) return
      const finish = pending.get(raw.id)
      if (finish && (raw.page === null || pageOf(raw.page))) finish(raw.page)
    },
    read(query: ReaderQuery) {
      if (!channel || !stream || !queryOf(query)) return undefined
      const allowed = () => !query.ch || visible(query.room, query.ch)
      if (!allowed()) return Promise.resolve(null)
      const id = b64u(randomBytes(12))
      return new Promise<Result>(resolve => {
        const finish = (page: Result) => {
          pending.delete(id)
          cancel()
          resolve(allowed() ? page : null)
        }
        const cancel = time().after(1500, () => finish(undefined))
        pending.set(id, finish)
        try {
          channel.postMessage({ ask: 'page', me, stream, id, query })
        } catch {
          finish(undefined)
        }
      })
    },
  }
}
