import type { ApAccount, ApPost } from '../api/gen'
import type { Page } from '../load'
import type { SocialPolicy } from '../profile_posts/social_access'
import { privateHost } from '../qualified'
import { serverHost } from '../remote/servers'
import type { RChatState } from '../store_types'

export const pageSize = 20

export const viewer = (s: RChatState) =>
  s.guest || s.signedOut || s.authExpired || s.policyPending || s.streamer
    ? null
    : (s.me?.username ?? null)

type Policy = Pick<
  SocialPolicy,
  | 'profile_posts'
  | 'social_feed'
  | 'public_posts'
  | 'post_follows'
  | 'post_favorites'
  | 'post_boosts'
  | 'post_replies'
  | 'activitypub'
  | 'activitypub_receive'
  | 'activitypub_publish'
>

// Turning off publication leaves local moderation and undo actions available.
export function permissions(policy: Policy) {
  const enabled = policy.profile_posts && policy.activitypub
  const receive = enabled && policy.activitypub_receive
  const publish = receive && policy.activitypub_publish && policy.public_posts
  const feed = receive && policy.social_feed && policy.post_follows
  return {
    enabled,
    receive,
    feed,
    publish,
    follow: publish && policy.post_follows,
    like: feed && publish && policy.post_favorites,
    announce: feed && publish && policy.post_boosts,
    reply: feed && publish && policy.post_replies,
  }
}

export type Permissions = ReturnType<typeof permissions>

// Only the submitted handle goes to the signed-in account's own server.
// Actor and object IDs subsequently returned by it stay opaque.
export function parseHandle(raw: string) {
  const match = /^@?([\p{L}\p{N}_.+-]+)@([^@\s]+)$/u.exec(raw.trim())
  if (
    !match ||
    match[1] === '.' ||
    match[1] === '..' ||
    new TextEncoder().encode(match[1]).length > 128
  )
    return null
  const host = serverHost(match[2])
  if (!host || !host.includes('.') || privateHost(host.split(':')[0])) return null
  return match[1] + '@' + host
}

export const handleOf = (actor: ApAccount) => actor.username + '@' + actor.host

export function originalLink(post: ApPost) {
  try {
    const url = new URL(post.url)
    if (
      url.protocol === 'https:' &&
      !url.username &&
      !url.password &&
      url.host === serverHost(post.author.host) &&
      !privateHost(url.hostname)
    )
      return url.href
  } catch {
    // A bad link must not prevent reading or reporting the text.
  }
  return null
}

export function checkedPage<T>(
  items: T[],
  next: string | null | undefined,
  cursor: string | null,
  key: (item: T) => string
): Page<T> {
  const keys = new Set(items.map(key))
  if (
    items.length > pageSize ||
    keys.size !== items.length ||
    keys.has('') ||
    (next != null && (!next || next === cursor))
  )
    throw new Error('The server returned an invalid ActivityPub page.')
  return { items, next: next ?? null }
}

const visible = (actor: ApAccount) => !actor.blocked && !actor.muted
export const readable = (post: ApPost) =>
  visible(post.author) &&
  (!post.announced_by || visible(post.announced_by)) &&
  (post.announced_by ?? post.author).following === 'accepted'

// A post can occur several times, once per boost. A local decision about a
// person applies to every appearance, including their boosts of other people.
export function changedAccount(posts: ApPost[], actor: ApAccount) {
  return posts
    .map(post => ({
      ...post,
      author: post.author.id === actor.id ? actor : post.author,
      announced_by: post.announced_by?.id === actor.id ? actor : post.announced_by,
    }))
    .filter(readable)
}

export function textIssue(text: string) {
  const body = text.trim()
  if (!body) return 'Enter some text.'
  if (!body.isWellFormed() || /(?![\t\n\r])\p{Cc}/u.test(body)) return 'Remove invalid characters.'
  if (Array.from(body).length > 500) return 'Use up to 500 characters.'
  return null
}
