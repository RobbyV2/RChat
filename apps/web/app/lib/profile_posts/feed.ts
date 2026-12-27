import type { Post } from './model'
import type { FeedReader } from './readers'
import { available, feedVisible } from './timeline'

export interface FeedRow {
  reader: FeedReader
  post: Post
}

interface Position {
  key: string
  created: number
  id: string
  author: string
  peer: boolean
}

// Cursors stay inside this dialog. Each service receives only its own opaque
// continuation, never a second account's identity, cursor, or post data.
export interface FeedCursor {
  before: ReadonlyMap<string, string | null>
  after?: Position
}

export interface FeedPage {
  items: FeedRow[]
  next: FeedCursor | null
  failed: FeedReader[]
}

const position = ({ reader, post }: FeedRow): Position => ({
  key: reader.key,
  created: post.created,
  id: post.id,
  author: post.author,
  peer: !!reader.app,
})

// Hosted IDs are numeric. Peer IDs sort bytewise, then by author as in
// PeerProfilePosts.following. Publication time, never edit time, comes first.
function compare(a: Position, b: Position) {
  if (a.created !== b.created) return b.created - a.created
  if (a.key !== b.key) return a.key < b.key ? -1 : 1
  if (!a.peer) return Number(b.id) - Number(a.id)
  if (a.id !== b.id) return a.id < b.id ? 1 : -1
  return b.author.localeCompare(a.author)
}

function allowed({ reader, post }: FeedRow) {
  if (!feedVisible(reader, post) || post.author === reader.source.viewer) return false
  return reader.app
    ? !post.user && post.audience === 'contacts'
    : post.user?.username === post.author &&
        (post.audience === 'profile' || post.audience === 'public')
}

export async function readFeed(
  readers: readonly FeedReader[],
  cursor: FeedCursor | null,
  signal: AbortSignal
): Promise<FeedPage> {
  const active = readers.filter(
    reader => available(reader, 'following') && (!cursor || cursor.before.has(reader.key))
  )
  const results = await Promise.all(
    active.map(async reader => {
      const before = cursor?.before.get(reader.key) ?? null
      const revision = reader.source.revision.get()
      const page =
        !signal.aborted && reader.current()
          ? await reader.source.load(null, before, signal).catch(() => null)
          : null
      return { reader, before, page, revision }
    })
  )
  if (signal.aborted) return { items: [], next: null, failed: [] }

  const failed: FeedReader[] = []
  const batches = results.flatMap(({ reader, before, page, revision }) => {
    if (!available(reader, 'following')) return []
    if (!page || revision !== reader.source.revision.get()) {
      failed.push(reader)
      return []
    }
    const rows = page.items.map(post => ({ reader, post })).filter(allowed)
    return [{ key: reader.key, before, rows, next: page.next }]
  })

  // Do not show a row ahead of a potentially newer one on another reader's
  // next page. Partially consumed pages are re-read and re-authorized, never
  // taken from a cache, skipping the prefix already displayed.
  const edges = batches.flatMap(batch =>
    batch.next && batch.rows.length ? [position(batch.rows.at(-1)!)] : []
  )
  const edge = edges.sort(compare)[0]
  const pending = batches.some(b => b.next && !b.rows.length && b.next !== b.before)
  const items = pending
    ? []
    : batches
        .flatMap(b => b.rows)
        .filter(
          row =>
            (!cursor?.after || compare(position(row), cursor.after) > 0) &&
            (!edge || compare(position(row), edge) <= 0)
        )
        .sort((a, b) => compare(position(a), position(b)))
        .slice(0, 20)
  const after = items.length ? position(items.at(-1)!) : cursor?.after
  const before = new Map<string, string | null>()
  for (const b of batches) {
    if (b.rows.some(row => !after || compare(position(row), after) > 0)) before.set(b.key, b.before)
    else if (b.next && b.next !== b.before) before.set(b.key, b.next)
  }
  return { items, next: before.size ? { before, after } : null, failed }
}
