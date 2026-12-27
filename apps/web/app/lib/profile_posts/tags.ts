import type { ProfilePost, ProfileTag } from '../api/gen'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { Page } from '../load'
import { accountUsername } from '../qualified'
import { hostedPost } from './hosted'
import type { Post, PostPage } from './model'
import { mutedAuthors } from './mutes'
import { socialAccess } from './social_access'
import { timelineCursor } from './timeline'

export function hashtag(value: string): string | null {
  const name = value.replace(/^#/, '').toLowerCase().normalize('NFC')
  return /^[\p{L}\p{N}_][\p{L}\p{N}\p{M}_]*$/u.test(name) &&
    /[\p{L}\p{N}]/u.test(name) &&
    [...name].length <= 64
    ? name
    : null
}

// Use only references the host chose to expose. Re-parsing the body to fill
// absent fields could override an author's choice to disable hashtags.
export function postReferences(post: Post) {
  const tags = new Set<string>()
  const mentions = new Set<string>()
  for (const raw of post.tags ?? []) {
    const name = hashtag(raw)
    if (name) tags.add(name)
    if (tags.size === 20) break
  }
  for (const raw of post.mentions ?? []) {
    const name = accountUsername(raw)
    if (name && name !== '.' && name !== '..' && !/[\\/]/.test(name)) mentions.add(name)
    if (mentions.size === 20) break
  }
  return { tags: [...tags], mentions: [...mentions] }
}

function checkedTag(value: string) {
  const tag = hashtag(value)
  if (!tag) throw new Error('Enter a hashtag of up to 64 characters.')
  return tag
}

// Search terms, continuations and subscriptions belong to the opening session.
// Never retry with a different account or as an anonymous reader.
function session(account: AccountSession, request?: AbortSignal) {
  const mark = account.lifetime.sessionMark()
  const signal = request ? AbortSignal.any([mark, request]) : mark
  const origin = account.conn.origin
  const access = socialAccess(account)
  const policy = access.get()
  const viewer = account.store.getState().me?.username
  function check() {
    signal.throwIfAborted()
    const s = account.store.getState()
    if (
      !viewer ||
      s.guest ||
      s.signedOut ||
      s.authExpired ||
      s.policyPending ||
      s.streamer ||
      access.get() !== policy ||
      s.me?.username !== viewer ||
      mark !== account.lifetime.sessionMark() ||
      origin !== account.conn.origin
    )
      throw new Error('Choose a signed-in account.')
    return s
  }
  check()
  return { signal, check }
}

async function posts(
  account: AccountSession,
  filter: { q: string } | { tag: string } | { followed: true },
  before: string | null,
  request: AbortSignal
): Promise<PostPage> {
  const { signal, check } = session(account, request)
  const cursor = timelineCursor(before)
  const page = await sendTo(
    account,
    ask.call(ops.profile_posts_search, {
      query: { ...filter, before: cursor, limit: 20 },
      signal,
    })
  )
  const { blocked } = check()
  const muted = mutedAuthors(account).get()
  const visible = (name: string) => blocked[name] !== true && !muted.has(name)
  const next = page.next_before
  return {
    items: page.posts
      .filter(
        (p: ProfilePost) =>
          p.audience === 'public' &&
          visible(p.author.username) &&
          (!p.boosted_by || visible(p.boosted_by.username))
      )
      .map(hostedPost),
    next:
      next !== null && Number.isSafeInteger(next) && next > 0 && (cursor === null || next < cursor)
        ? String(next)
        : null,
  }
}

export async function searchPosts(
  account: AccountSession,
  query: string,
  before: string | null,
  signal: AbortSignal
): Promise<PostPage> {
  const q = query.trim()
  if (!q || [...q].length > 200) throw new Error('Enter 1 to 200 characters to search.')
  return posts(account, { q }, before, signal)
}

export async function tagPosts(
  account: AccountSession,
  tag: string | null,
  before: string | null,
  signal: AbortSignal
): Promise<PostPage> {
  return posts(
    account,
    tag === null ? { followed: true } : { tag: checkedTag(tag) },
    before,
    signal
  )
}

export async function listTags(
  account: AccountSession,
  query: string,
  followed: boolean,
  before: string | null,
  request: AbortSignal
): Promise<Page<ProfileTag>> {
  const q = query.trim() ? checkedTag(query.trim()) : null
  const { signal, check } = session(account, request)
  const page = await sendTo(
    account,
    ask.call(ops.profile_posts_tags, { query: { q, followed, before, limit: 20 }, signal })
  )
  check()
  return {
    items: page.tags.filter(
      (tag: ProfileTag) =>
        hashtag(tag.name) === tag.name &&
        (!q || tag.name.startsWith(q)) &&
        (!followed || tag.following)
    ),
    next: page.next_before === before ? null : page.next_before,
  }
}

export async function followTag(
  account: AccountSession,
  value: string,
  on: boolean
): Promise<void> {
  const tag = checkedTag(value)
  const { signal, check } = session(account)
  const op = on ? ops.profile_posts_follow_tag : ops.profile_posts_unfollow_tag
  await sendTo(account, ask.call(op, { path: { tag }, signal }))
  check()
}
