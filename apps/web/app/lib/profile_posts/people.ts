import { ask, ops, sendTo } from '../asks'
import type { Page } from '../load'
import { displayName } from '../p2p/contacts'
import { isContact } from '../p2p/letters/store'
import type { UserRef } from '../types'
import type { FeedReader } from './readers'

export interface FollowedPerson {
  author: string
  user?: UserRef
}

// An empty query lists the viewer's follows, including people with no posts.
// Find people is deliberately scoped to one identity. A peer's search terms
// never leave this device.
export async function feedPeople(
  reader: FeedReader,
  query: string,
  before: string | null,
  signal: AbortSignal
): Promise<Page<FollowedPerson>> {
  const { app, account, source } = reader
  const empty = { items: [], next: null }
  const viewer = source.viewer
  if (!viewer || signal.aborted || !reader.current()) return empty
  const version = source.revision.get()
  let items: FollowedPerson[]
  let next: string | null = null
  if (app) {
    const peer = app.p2p.profilePosts()
    if (!peer) return empty
    const following = query ? null : new Set(await peer.follows(viewer))
    const term = query.toLowerCase()
    const contacts = app.useP2p
      .getState()
      .contacts.filter(
        c =>
          isContact(c) &&
          (following
            ? following.has(c.ik)
            : displayName(c).toLowerCase().includes(term) || c.name.toLowerCase().includes(term))
      )
      .sort((a, b) => displayName(a).localeCompare(displayName(b)))
    const start = Number(before ?? 0)
    items = contacts.slice(start, start + 20).map(c => ({ author: c.ik }))
    if (start + 20 < contacts.length) next = String(start + 20)
  } else {
    const stop = AbortSignal.any([signal, account.lifetime.sessionMark()])
    const page = query
      ? {
          accounts: await sendTo(
            account,
            ask.call(ops.search_users, { query: { q: query, limit: 10 }, signal: stop })
          ),
          next_before: null,
        }
      : await sendTo(
          account,
          ask.call(ops.profile_posts_followed_accounts, {
            query: { before, limit: 20 },
            signal: stop,
          })
        )
    items = page.accounts.map((user: UserRef) => ({ author: user.username, user }))
    next = page.next_before
  }
  if (signal.aborted || !reader.current() || version !== source.revision.get()) return empty
  return {
    items: items.filter(item => item.author !== viewer && reader.visible(item.author)),
    next,
  }
}
