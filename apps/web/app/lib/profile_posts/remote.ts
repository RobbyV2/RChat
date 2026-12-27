import type { RemoteProfileAddress, RemoteProfilePosts } from '../api/gen'
import { statusOf } from '../api_errors'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { directoryHost, supportsLookup } from '../fed/lookup'
import { accountUsername, formatQualified, parseQualified } from '../qualified'
import type { FeedReader } from './readers'

export function remoteAddress(account: AccountSession, input: string): RemoteProfileAddress | null {
  const { name, host } = parseQualified(input.trim().replace(/^@/, ''))
  const username = accountUsername(name)
  const target = host && directoryHost(account, host)
  if (!username || !target || ['.', '..'].includes(username) || /[/\\\p{Cf}]/u.test(username))
    return null
  return { username, host: target }
}

export const addressOf = ({ username, host }: RemoteProfileAddress) =>
  formatQualified(username, host)

function current(reader: FeedReader) {
  return (
    !reader.app && reader.source.kind === 'hosted' && !!reader.source.viewer && reader.current()
  )
}

export function canReadRemote(reader: FeedReader) {
  return (
    current(reader) &&
    !!reader.policy?.profile_posts &&
    reader.policy.social_feed &&
    supportsLookup(reader.account.store.getState(), 'profiles')
  )
}

function readable(reader: FeedReader, address: RemoteProfileAddress) {
  const key = addressOf(address)
  const checked = remoteAddress(reader.account, key)
  return (
    canReadRemote(reader) &&
    checked?.host === address.host &&
    checked.username === address.username &&
    reader.visible(key)
  )
}

// List and removal are strictly local. Never contact a saved address just
// to render the list, including a blocked host or a deactivated account.
export async function remoteFollowing(reader: FeedReader, request: AbortSignal) {
  if (!current(reader) || request.aborted) return []
  const { account } = reader
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  const page = await sendTo(account, ask.call(ops.profile_posts_remote_following, { signal }))
  return signal.aborted || !current(reader) ? [] : page.accounts
}

const valid = (id: number) => Number.isSafeInteger(id) && id > 0

export async function remotePosts(
  reader: FeedReader,
  address: RemoteProfileAddress,
  before: number | null,
  request: AbortSignal,
  limit = 20
): Promise<RemoteProfilePosts | null> {
  if (request.aborted || !readable(reader, address) || (before !== null && !valid(before)))
    return null
  const signal = AbortSignal.any([request, reader.account.lifetime.sessionMark()])
  const { username, host } = address
  let page: RemoteProfilePosts
  try {
    page = await sendTo(
      reader.account,
      ask.call(ops.profile_posts_remote_read, {
        path: { host, username },
        query: { before, limit },
        signal,
      })
    )
  } catch (error) {
    const status = statusOf(error)
    if (signal.aborted || status === 401 || status === 403 || status === 404) return null
    throw error
  }
  if (
    signal.aborted ||
    !readable(reader, address) ||
    page.username !== username ||
    page.host !== host ||
    !/^[a-f0-9]{32}$/i.test(page.account) ||
    page.posts.length > limit
  )
    return null
  let previous = before
  for (const post of page.posts) {
    if (!valid(post.id) || (previous !== null && post.id >= previous)) return null
    previous = post.id
  }
  const next = page.next_before
  if (next !== null && (!valid(next) || (before !== null && next >= before))) return null
  return page
}

export async function followRemote(reader: FeedReader, page: RemoteProfilePosts) {
  if (!readable(reader, page) || !reader.policy?.post_follows || !page.can_follow)
    throw new Error('Following is unavailable for this profile.')
  const { username, host, account } = page
  const signal = reader.account.lifetime.sessionMark()
  await sendTo(
    reader.account,
    ask.call(ops.profile_posts_remote_follow, {
      path: { host, username },
      body: { account },
      signal,
    })
  )
  return !signal.aborted && readable(reader, page)
}

export async function unfollowRemote(reader: FeedReader, { username, host }: RemoteProfileAddress) {
  if (!current(reader)) throw new Error('The active account changed.')
  const signal = reader.account.lifetime.sessionMark()
  await sendTo(
    reader.account,
    ask.call(ops.profile_posts_remote_unfollow, { path: { host, username }, signal })
  )
  return !signal.aborted && current(reader)
}

// A deliberate refresh reads a small group at a time. Keep remote ids
// namespaced and only merge confirmed, still-active subscriptions.
export const REMOTE_GROUP = 4
export async function latestRemote(
  reader: FeedReader,
  addresses: RemoteProfileAddress[],
  signal: AbortSignal
) {
  const group = addresses.slice(0, REMOTE_GROUP)
  const pages = await Promise.all(
    group.map(async address => {
      if (!reader.policy?.post_follows) return null
      const page = await remotePosts(reader, address, null, signal, 5).catch(() => null)
      return page?.following && page.can_follow ? page : null
    })
  )
  if (signal.aborted || !canReadRemote(reader) || !reader.policy?.post_follows) return null
  const live = pages.filter((page): page is RemoteProfilePosts => !!page && readable(reader, page))
  const items = live
    .flatMap(page => page.posts.map(post => ({ page, post })))
    .sort((a, b) => b.post.created_at - a.post.created_at || b.post.id - a.post.id)
  return { items, missing: group.length - live.length }
}
