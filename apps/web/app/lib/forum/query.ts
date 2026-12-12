import {
  FORUM_LIMIT,
  isPostType,
  SORTS,
  sortChoices,
  type ForumOptions,
  type PostState,
  type PostType,
  type Sort,
} from './rules'

const durations = { day: 86400, week: 604800, month: 2592000, year: 31536000, all: Infinity }
export const WINDOWS = ['day', 'week', 'month', 'year', 'all'] as const
export const STATUSES = [
  'active',
  'all',
  'open',
  'closed',
  'locked',
  'solved',
  'unsolved',
  'no_replies',
  'archived',
] as const
export type Status = (typeof STATUSES)[number]
export type Window = keyof typeof durations
export interface Query {
  q: string
  type: PostType | null
  status: Status
  tags: string[]
  match: 'any' | 'all'
  sort: Sort
  window: Window
  faq: boolean
}

// A peer can remove tags or turn voting off while a filtered view is open.
export function currentQuery(query: Query, options: ForumOptions): Query {
  const tags = options.tags
    .filter(t => query.tags.includes(t.id))
    .map(t => t.id)
    .sort()
  const sort = sortChoices(options.votes).includes(query.sort) ? query.sort : 'activity'
  return { ...query, tags, sort }
}

export function readQuery(params: URLSearchParams, options: ForumOptions): Query {
  const sort = SORTS.find(s => s === params.get('sort')) ?? options.sort
  const ids = (params.get('tags') ?? '').slice(0, 2048).split(',').slice(0, FORUM_LIMIT.tags)
  const type = params.get('type')
  return currentQuery(
    {
      q: (params.get('q') ?? '').slice(0, 256),
      type: isPostType(type) ? type : null,
      status: STATUSES.find(s => s === params.get('status')) ?? 'active',
      tags: ids,
      match: params.get('match') === 'all' ? 'all' : 'any',
      sort,
      window: WINDOWS.find(w => w === params.get('window')) ?? 'week',
      faq: params.get('view') === 'faq',
    },
    options
  )
}

export function queryKey(query: Query) {
  const params = new URLSearchParams()
  params.set('sort', query.sort)
  if (query.sort === 'top') params.set('window', query.window)
  if (query.tags.length) {
    params.set('tags', [...new Set(query.tags)].sort().join(','))
    params.set('match', query.match)
  }
  if (query.type) params.set('type', query.type)
  if (query.q.trim()) params.set('q', query.q.trim())
  if (query.faq) params.set('view', 'faq')
  else params.set('status', query.status)
  return params.toString()
}

export interface Card<T = unknown> {
  id: string
  state: PostState
  created: number
  activity: number
  replies: number
  score: number
  excerpt: string
  row: T
}

export const hot = (score: number, seconds: number) =>
  Math.trunc(10000000 * Math.sign(score) * Math.log10(Math.max(Math.abs(score), 1))) +
  Math.floor(((Math.floor(seconds) - 1134028003) * 2000) / 9)

function rank(card: Card, sort: Sort) {
  switch (sort) {
    case 'new':
      return card.created
    case 'activity':
      return card.activity
    case 'replies':
      return card.replies
    case 'top':
      return card.score
    case 'hot':
      return hot(card.score, card.created)
  }
}

function statusOf(card: Card, status: Status) {
  const s = card.state
  switch (status) {
    case 'active':
      return !s.archived || s.pin !== null
    case 'all':
      return true
    case 'open':
      return !s.closed && !s.locked
    case 'closed':
      return !!s.closed
    case 'locked':
      return s.locked
    case 'solved':
      return s.ptype === 'question' && !!s.answer
    case 'unsolved':
      return s.ptype === 'question' && !s.answer
    case 'no_replies':
      return card.replies === 0
    case 'archived':
      return s.archived
  }
}

const normalize = (s: string) => s.normalize('NFC').toLowerCase()

export function listed<T>(cards: readonly Card<T>[], query: Query, now: number) {
  const term = normalize(query.q.trim())
  const seen = new Set<string>()
  const matches = []
  for (const card of cards) {
    if (seen.has(card.id)) continue
    seen.add(card.id)
    const s = card.state
    if (query.faq ? s.faq === null : !statusOf(card, query.status)) continue
    if (query.type && s.ptype !== query.type) continue
    if (term && !normalize(s.title).includes(term) && !normalize(card.excerpt).includes(term))
      continue
    if (query.tags.length) {
      const match = (id: string) => s.tags.includes(id)
      if (query.match === 'all' ? !query.tags.every(match) : !query.tags.some(match)) continue
    }
    if (
      query.sort === 'top' &&
      !query.faq &&
      s.pin === null &&
      card.created < now - durations[query.window]
    )
      continue
    matches.push(card)
  }
  matches.sort((a, b) => {
    const position = query.faq ? 'faq' : 'pin'
    const x = a.state[position]
    const y = b.state[position]
    if (x !== y) return x === null ? 1 : y === null ? -1 : x - y
    if (x === null) {
      const difference = rank(b, query.sort) - rank(a, query.sort)
      if (difference) return difference
    }
    return a.id === b.id ? 0 : a.id < b.id ? 1 : -1
  })
  return query.faq ? matches.slice(0, FORUM_LIMIT.faq) : matches
}

const words = (s: string) => new Set(normalize(s).match(/[\p{L}\p{N}]+/gu) ?? [])

export function similar<T>(cards: readonly Card<T>[], title: string) {
  if (Array.from(title.trim()).length < 3) return []
  const search = words(title)
  const hits = []
  for (const card of cards) {
    let count = 0
    for (const word of words(card.state.title)) if (search.has(word)) count++
    if (count) hits.push({ card, count })
  }
  return hits
    .sort(
      (a, b) =>
        Number(b.card.state.faq !== null) - Number(a.card.state.faq !== null) ||
        b.count - a.count ||
        b.card.activity - a.card.activity
    )
    .slice(0, 5)
    .map(h => h.card)
}
