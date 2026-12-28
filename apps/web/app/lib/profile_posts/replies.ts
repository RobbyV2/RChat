import type { ProfilePost, ProfilePostAudience, ProfilePostThread } from '../api/gen'
import { statusOf } from '../api_errors'
import { ask, ops, sendTo } from '../asks'
import type { AccountSession } from '../client/session'
import { profileEditBlock } from '../policy'
import { hostedPost } from './hosted'
import { postProblem, type Post, type PostSource } from './model'
import { mayAttach, mediaKind } from './photo'
import { warningProblem } from './polls'
import { socialAccess } from './social_access'

export interface ThreadPage {
  post: Post
  ancestors: Post[]
  replies: Post[]
  next: number | null
}

function current(account: AccountSession, source: PostSource) {
  const state = account.store.getState()
  const viewer = state.guest ? null : (state.me?.username ?? null)
  return (
    source.kind === 'hosted' &&
    source.viewer === viewer &&
    !state.authExpired &&
    !state.signedOut &&
    !state.streamer &&
    state.settings.profile_posts !== false &&
    state.settings.post_replies !== false &&
    (!!viewer || (state.settings.guests_enabled !== false && state.settings.guest_posts !== false))
  )
}

const validId = (id: number) => Number.isSafeInteger(id) && id > 0

// Recheck the live block list after a request. An unavailable ancestor breaks
// the chain, even if an earlier ancestor could be read independently.
function threadPage(
  account: AccountSession,
  source: PostSource,
  id: number,
  before: number | null,
  page: ProfilePostThread
): ThreadPage | null {
  const { blocked } = account.store.getState()
  const readable = (p: ProfilePost) =>
    validId(p.id) &&
    !blocked[p.author.username] &&
    (p.audience === 'public' ||
      (p.audience === 'profile' && !!source.viewer) ||
      (p.audience === 'private' && p.author.username === source.viewer))
  if (page.post.id !== id || !readable(page.post)) return null
  const post = hostedPost(page.post)
  const ancestors: Post[] = []
  let child = page.post
  for (let i = page.ancestors.length - 1; i >= 0; i--) {
    const parent = page.ancestors[i]
    if (parent.id !== child.reply_to || parent.id >= child.id || !readable(parent)) break
    ancestors.push(hostedPost(parent))
    child = parent
  }
  const replies = page.replies
    .filter(p => p.reply_to === id && p.id > id && (!before || p.id < before) && readable(p))
    .map(hostedPost)
  if (ancestors.length !== page.ancestors.length) {
    const gap = ancestors.at(-1) ?? post
    gap.reply_to = null
    gap.parent_unavailable = true
    for (const item of [post, ...ancestors, ...replies]) item.thread_root = null
  }
  const next = page.next_before
  return {
    post,
    ancestors: ancestors.reverse(),
    replies,
    next: next && validId(next) && next > id && (!before || next < before) ? next : null,
  }
}

export async function loadThread(
  account: AccountSession,
  source: PostSource,
  id: number,
  before: number | null,
  request: AbortSignal
): Promise<ThreadPage | null> {
  if (!current(account, source) || !validId(id) || (before !== null && !validId(before)))
    return null
  const signal = AbortSignal.any([request, account.lifetime.sessionMark()])
  const revision = source.revision.get()
  try {
    const page = await sendTo(
      account,
      ask.call(ops.profile_posts_context, {
        path: { id },
        query: { before, limit: 20 },
        signal,
      })
    )
    if (signal.aborted || !current(account, source) || source.revision.get() !== revision)
      return null
    return threadPage(account, source, id, before, page)
  } catch (error) {
    const status = statusOf(error)
    if (status === 401 || status === 403 || status === 404) return null
    throw error
  }
}

export function replyAudiences(post: Post, canPublish: boolean): ProfilePostAudience[] {
  if (post.audience === 'private') return ['private']
  if (post.audience === 'profile') return ['profile', 'private']
  if (post.audience === 'public')
    return canPublish ? ['profile', 'private', 'public'] : ['profile', 'private']
  return []
}

export async function publishReply(
  account: AccountSession,
  source: PostSource,
  parent: Post,
  text: string,
  audience: ProfilePostAudience,
  warning: string,
  recording?: File
) {
  const id = Number(parent.id)
  const state = account.store.getState()
  const policy = socialAccess(account).get()
  if (
    !current(account, source) ||
    !source.viewer ||
    !policy?.profile_posts ||
    !policy.post_replies ||
    !validId(id) ||
    String(id) !== parent.id ||
    parent.user?.username !== parent.author ||
    state.blocked[parent.author] ||
    (parent.audience === 'private' && source.viewer !== parent.author)
  )
    throw new Error('You can no longer reply to this post.')
  if (!replyAudiences(parent, policy.public_posts).includes(audience))
    throw new Error('Choose an audience no wider than the original post.')
  const problem = profileEditBlock(state) ?? warningProblem(warning) ?? postProblem(text)
  if (problem) throw new Error(problem)
  if (
    recording &&
    (mediaKind(recording.type) !== 'audio' ||
      !mayAttach(state, policy, 'audio') ||
      !source.imagesEnabled())
  )
    throw new Error('Voice messages are unavailable for this reply.')
  await source.save(text.trim(), audience, undefined, recording, {
    reply_to: id,
    ...(warning.trim() ? { content_warning: warning.trim() } : {}),
  })
}
