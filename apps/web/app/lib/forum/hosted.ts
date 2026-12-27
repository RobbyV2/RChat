import type { ForumConfig, PostPage, PostSummary } from '../api/gen'
import type { AccountSession } from '../client/session'
import { sortChoices, type Sort } from './rules'

// A refresh can remove a selected tag or type, or disable voting. The
// controls and the actual list request must use the same remaining choices.
export function hostedFilters(
  config: ForumConfig | null,
  sort: Sort | null,
  type: string,
  tag: number | null
) {
  const sorts = sortChoices(config?.votes ?? 'off')
  const order = sort ?? config?.sort ?? 'activity'
  return {
    sorts,
    order: sorts.includes(order) ? order : 'activity',
    type: config?.types?.some(t => t.type === type) ? type : '',
    tag: config?.tags?.some(t => t.id === tag) ? tag : null,
  } as const
}

// A reply can move an opening across a page boundary while the user is paging.
export function appendPosts(current: PostPage, next: PostPage): PostPage {
  const pinned = new Set(current.pinned.map(p => p.id))
  const posts = new Map(current.posts.map(p => [p.id, p]))
  for (const p of next.posts) if (!pinned.has(p.id)) posts.set(p.id, p)
  return { ...next, pinned: current.pinned, posts: [...posts.values()] }
}

export function postChoices(config: ForumConfig, page: PostPage) {
  const tags = (config.tags ?? []).filter(t => !t.moderated || page.moderator)
  const types = (config.types ?? []).filter(t => t.type !== 'announcement' || page.moderator)
  const canPost =
    page.can_post === true && types.length > 0 && (!config.require_tag || tags.length > 0)
  return { types, tags, canPost }
}

export function selectedType(
  types: NonNullable<ForumConfig['types']>,
  current: string,
  initial?: string
) {
  return types.find(t => t.type === current) ?? types.find(t => t.type === initial) ?? types[0]
}

// The hosted thread panel and list are siblings. Keep successful changes on this
// account, and let unmounted readers release their subscription.
type Changed = (post: PostSummary) => void
const readers = new WeakMap<AccountSession, Set<Changed>>()
export function onPostChange(account: AccountSession, listener: Changed) {
  let set = readers.get(account)
  if (!set) readers.set(account, (set = new Set()))
  set.add(listener)
  return () => {
    set.delete(listener)
  }
}
export function postChanged(account: AccountSession, post: PostSummary) {
  readers.get(account)?.forEach(listener => listener(post))
}
