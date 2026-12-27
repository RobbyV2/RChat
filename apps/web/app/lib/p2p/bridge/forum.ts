// Forum frames read the same resolved, visible roots and replies as the local member.
// Keep voter identities, private choices, mentions, quotes and file references off the link.
import type { P2pMessage } from '../dm'
import { shownContent } from '../shown_message'
import type { VisitServers } from './visits'

const PAGE = 20
const seconds = (ms: number) => Math.floor(ms / 1000)

function visible(m: P2pMessage) {
  return !(
    m.archived ||
    m.system ||
    m.call ||
    m.unreadable ||
    m.unavailable ||
    m.removed ||
    m.slowHidden ||
    m.noThread ||
    m.failed
  )
}

const activity = (m: P2pMessage) => m.lastReply ?? m.ts
const order = (a: P2pMessage, b: P2pMessage) =>
  activity(b) - activity(a) || (a.id === b.id ? 0 : a.id < b.id ? 1 : -1)

export async function forumPage(
  servers: VisitServers,
  room: string,
  ch: string,
  post?: string,
  before?: string
) {
  const summary = (m: P2pMessage) => ({
    id: m.id,
    author: servers.nameOf(m.sender, room),
    title: m.forum!.post!.state.title,
    last_activity_at: seconds(activity(m)),
    reply_count: m.replies ?? 0,
    expires_at: m.expiresAt ?? null,
  })
  const isPost = (m: P2pMessage) => visible(m) && !m.thread && !!m.forum?.post && !m.forum.post.held
  if (post) {
    const thread = await servers.loadThread(room, post, { before, limit: PAGE })
    if (
      !thread ||
      thread.ch !== ch ||
      !thread.root ||
      thread.root.id !== post ||
      !isPost(thread.root)
    )
      return null
    const replies = thread.messages.filter(m => visible(m) && m.thread === post)
    return {
      posts: [summary(thread.root)],
      messages: [thread.root, ...replies].map(m => ({
        id: m.id,
        author: servers.nameOf(m.sender, room),
        content: shownContent(m).slice(0, 16_384),
        created_at: seconds(m.ts),
        expires_at: m.expiresAt ?? null,
      })),
      next_cursor: thread.more ? (thread.messages[0]?.sortKey ?? null) : null,
    }
  }

  const edge = before?.match(/^(\d+)\.([A-Za-z0-9_-]+)$/)
  if (before && !edge) return null
  const candidates = new Map<string, P2pMessage>()
  const consider = (m: P2pMessage) => {
    if (!isPost(m)) return
    if (
      edge &&
      (activity(m) > Number(edge[1]) || (activity(m) === Number(edge[1]) && m.id >= edge[2]))
    )
      return
    candidates.set(m.id, m)
  }
  // An old root can be the most active post. Include all visible threads first, then
  // walk newest openings only until no older opening can enter the page.
  for (const { root } of await servers.views.listThreads(room, ch)) consider(root)
  let cursor: string | undefined
  for (;;) {
    const page = await servers.loadChannel(room, ch, { before: cursor, limit: 50 })
    for (const m of page.messages) consider(m)
    const oldest = page.messages.find(m => !m.system && !m.archived)
    const best = [...candidates.values()].sort(order).slice(0, PAGE + 1)
    if (
      !page.more ||
      !oldest ||
      (cursor && oldest.sortKey >= cursor) ||
      (best.length > PAGE && oldest.ts < activity(best[PAGE]))
    ) {
      const last = best[PAGE - 1]
      return {
        posts: best.slice(0, PAGE).map(summary),
        messages: [],
        next_cursor: best.length > PAGE ? activity(last) + '.' + last.id : null,
      }
    }
    cursor = oldest.sortKey
    candidates.clear()
    for (const m of best) candidates.set(m.id, m)
  }
}
