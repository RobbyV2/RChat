import { decode, type Message, type PostSummary } from '../api/gen'
import { choice, int, obj, orNull, str, type Infer } from '../schema'
import type { Scope } from './copy_layout'

// The database is a separate trust boundary. Keep the post and personal fields
// beside their message page so removing a page removes every trace of them.
const entry = obj({
  id: int({ min: 1 }),
  post: orNull(decode.PostSummary),
  faq_question: orNull(str({ max: 300 })),
  vote: orNull(int({ min: -1, max: 1 })),
  follow: orNull(choice('all', 'mentions')),
})
export type SavedForumEntry = Infer<typeof entry>
export type SavedMessage = Message & { offlineForum?: SavedForumEntry }
export type SavedPost = SavedForumEntry & { post: PostSummary }

export function forumEntries(scope: Scope, rows: Message[], data: unknown) {
  const read = entry.array({ max: rows.length }).parse(data)
  if (!read.ok || !scope.startsWith('c:')) throw new Error('Invalid offline forum data')
  const messages = new Map(rows.map(m => [m.id, m]))
  const result = new Map<number, SavedForumEntry>()
  for (const row of read.value) {
    const found = messages.get(row.id)
    const post = row.post
    if (
      !found ||
      scope !== `c:${found.channel_id}` ||
      found.dm_id !== null ||
      row.vote === 0 ||
      result.has(row.id) ||
      (post &&
        (found.thread_root_id !== null ||
          post.id !== row.id ||
          post.channel_id !== found.channel_id ||
          post.tags.length > 5 ||
          post.solved !== (post.answer_id !== null) ||
          (post.answer_id !== null && (post.type !== 'question' || post.answer_id === post.id)))) ||
      (!post && (row.faq_question !== null || row.follow !== null))
    )
      throw new Error('Mismatched offline forum entry')
    result.set(row.id, row)
  }
  return result
}

export const forumText = (m: SavedMessage) =>
  [m.content, m.offlineForum?.post?.title, m.offlineForum?.faq_question].filter(Boolean).join('\n')

export const storedBytes = (value: unknown) =>
  value === undefined ? 0 : new TextEncoder().encode(JSON.stringify(value)).length

export function orderPosts(a: SavedPost, b: SavedPost, faq: boolean) {
  const x = a.post
  const y = b.post
  const position = faq ? 'faq' : 'pinned'
  return (
    (x[position] ?? Infinity) - (y[position] ?? Infinity) ||
    y.last_activity_at - x.last_activity_at ||
    y.id - x.id
  )
}

// Scan every page for FAQ entries. A pinned or answered post can be much older
// than the first page of messages. Only hold the requested number of results.
export async function savedPosts(
  pages: AsyncIterable<SavedMessage[]>,
  faq: boolean,
  tag: number | null,
  limit: number
) {
  const posts: SavedPost[] = []
  const compare = (a: SavedPost, b: SavedPost) => orderPosts(a, b, faq)
  for await (const page of pages) {
    for (const { offlineForum: row } of page) {
      const post = row?.post
      if (
        !post ||
        post.op_deleted ||
        (faq && post.faq === null) ||
        (tag !== null && !post.tags.includes(tag))
      )
        continue
      posts.push({ ...row, post })
    }
    if (posts.length > limit) {
      posts.sort(compare)
      posts.length = limit
    }
  }
  return posts.sort(compare)
}

// A post scan visits pages newest first, with messages inside each page oldest first.
// Seek to the opening message first so even an answer far outside the latest page
// can be shown without keeping the entire discussion in memory.
export async function savedThread(
  scan: (before?: number) => AsyncIterable<SavedMessage[]>,
  id: number,
  limit: number
) {
  const find = async (target: number) => {
    for await (const page of scan(target + 1)) return page.find(m => m.id === target)
  }
  const root = await find(id)
  const post = root?.offlineForum?.post
  if (!root || !post || post.id !== id || post.op_deleted) return null
  const replies: SavedMessage[] = []
  let more = false
  let answer: SavedMessage | undefined
  history: for await (const page of scan()) {
    for (let i = page.length - 1; i >= 0; i--) {
      const m = page[i]
      if (m.id === id) break history
      if (m.thread_root_id !== id) continue
      if (m.id === post.answer_id) answer = m
      else if (replies.length < limit) replies.push(m)
      else {
        more = true
        break history
      }
    }
  }
  if (!answer && post.answer_id !== null) {
    const selected = await find(post.answer_id)
    if (selected?.thread_root_id === id) answer = selected
  }
  const messages = answer ? [root, answer] : [root]
  return { messages: [...messages, ...replies.reverse()], more }
}
