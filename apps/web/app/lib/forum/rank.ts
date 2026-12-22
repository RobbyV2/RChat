// Forum ranking is shared by hosted list queries and P2P views. Values stay integer-compatible
// with the server's stored hot score, including negative scores and pre-epoch posts.
export const HOT_EPOCH = 1_134_028_003
export const LOG_SCALE = 10_000_000

export const hot = (score: number, createdSecs: number): number => {
  const sign = score > 0 ? 1 : score < 0 ? -1 : 0
  return (
    Math.trunc(LOG_SCALE * sign * Math.log10(Math.max(Math.abs(score), 1))) +
    Math.floor(((Math.floor(createdSecs) - HOT_EPOCH) * 2000) / 9)
  )
}

export type Sort = 'activity' | 'new' | 'hot' | 'top' | 'replies'
export type TopWindow = 'day' | 'week' | 'month' | 'year' | 'all'
export const WINDOW_SECS: Record<TopWindow, number> = {
  day: 86_400,
  week: 604_800,
  month: 2_592_000,
  year: 31_536_000,
  all: Number.POSITIVE_INFINITY,
}

export interface Ranked {
  id: number
  createdSecs: number
  lastActivitySecs: number
  replies: number
  score: number
  hot: number
  pin: number | null
}

const key = (post: Ranked, sort: Sort) => {
  switch (sort) {
    case 'activity':
      return post.lastActivitySecs
    case 'new':
      return post.createdSecs
    case 'hot':
      return post.hot
    case 'top':
      return post.score
    case 'replies':
      return post.replies
  }
}

export const compare = (sort: Sort) => (a: Ranked, b: Ranked) =>
  key(b, sort) - key(a, sort) || b.id - a.id

export const page = (
  posts: readonly Ranked[],
  sort: Sort,
  options: { window?: TopWindow; now?: number; limit?: number } = {}
) => {
  const pinned = posts
    .filter(post => post.pin !== null)
    .sort((a, b) => (a.pin as number) - (b.pin as number) || a.id - b.id)
    .map(post => post.id)
  const window = sort === 'top' ? WINDOW_SECS[options.window ?? 'week'] : Number.POSITIVE_INFINITY
  const now = options.now ?? 0
  const ids = posts
    .filter(post => post.pin === null && now - post.createdSecs <= window)
    .sort(compare(sort))
    .slice(0, options.limit ?? 50)
    .map(post => post.id)
  return { pinned, ids }
}

export const UNTITLED = 'Untitled post'
export const deriveTitle = (text: string, max = 150): string => {
  const line = text
    .split('\n')
    .map(value => value.trim())
    .find(value => value !== '')
  if (line === undefined) return UNTITLED
  const bare = line
    .replace(/^(#{1,6}|>|[-*+]|\d+\.)\s+/, '')
    .replace(/\s+/g, ' ')
    .trim()
  return bare ? Array.from(bare).slice(0, max).join('') : UNTITLED
}
