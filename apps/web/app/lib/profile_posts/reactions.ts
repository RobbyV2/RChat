import type { FollowingPosts } from '../api/gen'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import type { Post } from './model'

export type SavedKind = 'bookmark' | 'favourite'
export type ReactionKind = SavedKind | 'boost'

function positiveId(value: string) {
  const id = Number(value)
  if (!Number.isSafeInteger(id) || id < 1 || String(id) !== value)
    throw new Error('Refresh the post list and try again.')
  return id
}

function viewer(account: AccountSession, signal: AbortSignal) {
  signal.throwIfAborted()
  const state = account.store.getState()
  if (state.guest || state.signedOut || state.authExpired || !state.me)
    throw new Error('Sign in to save or react to posts.')
  return state.me.username
}

// A boost is attached to the original post on its own host. Links, display
// names and the account that boosted it are never used as a write target.
export async function reactToPost(
  account: AccountSession,
  server: string | null,
  post: Post,
  kind: ReactionKind,
  on: boolean,
  request: AbortSignal
): Promise<void> {
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  const me = viewer(account, signal)
  const id = positiveId(post.id)
  if (
    post.user?.username !== post.author ||
    (on &&
      (account.store.getState().blocked[post.author] ||
        (post.audience !== 'public' &&
          post.audience !== 'profile' &&
          !(post.audience === 'private' && post.author === me))))
  )
    throw new Error('This post is unavailable.')
  if (on && kind === 'boost' && post.audience !== 'public')
    throw new Error('Only public posts can be boosted.')
  const path = { id, kind }
  await sendTo(
    account,
    on
      ? ask.call(ops.profile_posts_put_reaction, { path, query: { server }, signal })
      : ask.call(ops.profile_posts_delete_reaction, { path, signal })
  )
  if (viewer(account, signal) !== me) throw new Error('The active account changed.')
}

export async function savedPosts(
  account: AccountSession,
  server: string | null,
  kind: SavedKind,
  before: string | null,
  request: AbortSignal
): Promise<FollowingPosts> {
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  const me = viewer(account, signal)
  const page = await sendTo(
    account,
    ask.call(ops.profile_posts_saved, {
      path: { kind },
      query: { before: before === null ? null : positiveId(before), limit: 20, server },
      signal,
    })
  )
  if (viewer(account, signal) !== me) throw new Error('The active account changed.')
  const { blocked } = account.store.getState()
  return {
    ...page,
    posts: page.posts.filter(post => {
      const author = post.author.username
      if (blocked[author]) return false
      if (kind === 'bookmark' ? !post.stats?.bookmarked : !post.stats?.favourited) return false
      return (
        post.audience === 'public' ||
        post.audience === 'profile' ||
        (post.audience === 'private' && author === me)
      )
    }),
  }
}
