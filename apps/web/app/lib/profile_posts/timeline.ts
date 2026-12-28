import type { Post, PostPage } from './model'
import type { FeedReader } from './readers'
import type { SocialPolicy } from './social_access'
import { ask, ops, sendTo } from '../asks'
import { hostedPage } from './hosted'
import { canReadRemote } from './remote'
import { mutedAuthors } from './mutes'

export type Timeline = 'local' | 'for_you' | 'media' | 'bookmarks' | 'favourites'
export type PublicTimeline = 'local' | 'for_you' | 'media'
export type Section =
  | Timeline
  | 'following'
  | 'channels'
  | 'events'
  | 'federated'
  | 'alerts'
  | 'people'
  | 'mine'
  | 'write'

// Guests and signed-in readers have different sources of permission. Only the
// two public timelines can use site settings alone. Peer identities have no
// access to hosted suggestions, bookmarks or search through a linked account.
export type FeedPermissions = Pick<
  SocialPolicy,
  | 'profile_posts'
  | 'social_feed'
  | 'post_media'
  | 'post_video'
  | 'post_audio'
  | 'public_posts'
  | 'guest_posts'
  | 'post_search'
  | 'post_bookmarks'
  | 'post_favorites'
  | 'post_notices'
  | 'post_follows'
  | 'social_ranking'
  | 'recommendations'
  | 'chronological'
  | 'activitypub'
  | 'activitypub_receive'
>

export function available(reader: FeedReader, section: Section | 'search') {
  if (!reader.current()) return false
  if (reader.app) return ['following', 'people', 'mine', 'write'].includes(section)
  const p = reader.policy
  if (!p?.profile_posts || !p.social_feed) return false
  if (reader.source.viewer === null)
    return (
      p.guest_posts &&
      p.public_posts &&
      (section === 'local' || (section === 'media' && p.post_media))
    )
  switch (section) {
    case 'events':
      return (
        reader.account.mode === 'shown' &&
        reader.account.store.getState().settings.room_events === true
      )
    case 'channels':
      // A channel selection belongs to the foreground login. A combined
      // following view never reads other accounts' private channel history.
      return reader.account.mode === 'shown' && reader.source.kind === 'hosted'
    case 'following':
      return p.post_follows
    case 'for_you':
      return p.social_ranking && p.recommendations
    case 'search':
      return p.post_search
    case 'people':
      return p.post_search || p.post_follows
    case 'media':
      return p.post_media
    case 'bookmarks':
      return p.post_bookmarks
    case 'favourites':
      return p.post_favorites
    case 'federated':
      return (p.activitypub && p.activitypub_receive) || canReadRemote(reader)
    case 'alerts':
      return p.post_notices
    default:
      return true
  }
}

export function defaultSection(reader: FeedReader): Section {
  if (reader.policy?.chronological === false && available(reader, 'for_you')) return 'for_you'
  return available(reader, 'following') ? 'following' : 'local'
}

export function publicPage(
  reader: FeedReader,
  mode: PublicTimeline,
  before: string | null,
  signal: AbortSignal
) {
  return readTimeline(reader, mode, before, signal, async (cursor, stop) => {
    const page = await sendTo(
      reader.account,
      ask.call(ops.social_feed, {
        query: { kind: mode, before: cursor, limit: 20 },
        signal: stop,
      })
    )
    return hostedPage(page)
  })
}

export const timelineCursor = (value: string | null) => {
  if (value === null) return null
  const n = Number(value)
  if (!Number.isSafeInteger(n) || n < 1 || String(n) !== value)
    throw new Error('Refresh the feed to continue.')
  return n
}

export function feedVisible(reader: FeedReader, post: Post) {
  if (!reader.visible(post.author)) return false
  if (reader.app || !reader.source.viewer) return true
  const muted = mutedAuthors(reader.account).get()
  return !muted.has(post.author) && !(post.boostedBy && muted.has(post.boostedBy.username))
}

function visible(reader: FeedReader, mode: Timeline, post: Post) {
  if (post.user?.username !== post.author) return false
  if ((mode === 'bookmarks' || mode === 'favourites') && reader.source.viewer)
    return (
      reader.visible(post.author) &&
      (post.audience === 'profile' ||
        post.audience === 'public' ||
        (post.author === reader.source.viewer && post.audience === 'private'))
    )
  if (post.audience !== 'public' || !feedVisible(reader, post)) return false
  if (mode === 'for_you' && !post.recommend) return false
  if (mode === 'media')
    return (
      !!post.image ||
      (post.media?.kind === 'video' && !!reader.policy?.post_video) ||
      (post.media?.kind === 'audio' && !!reader.policy?.post_audio)
    )
  return true
}

// A ranked page's continuation is the server's chronological boundary. Its
// last displayed item may come from the middle of the candidate window.
export async function readTimeline(
  reader: FeedReader,
  mode: Timeline,
  before: string | null,
  signal: AbortSignal,
  load: (before: number | null, signal: AbortSignal) => Promise<PostPage>
): Promise<PostPage> {
  const empty: PostPage = { items: [], next: null }
  if (signal.aborted || !available(reader, mode)) return empty
  const cursor = timelineCursor(before)
  const rev = reader.source.revision.get()
  const stop = AbortSignal.any([signal, reader.account.lifetime.sessionMark()])
  const page = await load(cursor, stop)
  if (stop.aborted || !available(reader, mode) || reader.source.revision.get() !== rev) return empty
  const next = timelineCursor(page.next)
  return {
    items: page.items.filter(post => visible(reader, mode, post)),
    next: next !== null && (cursor === null || next < cursor) ? page.next : null,
  }
}
