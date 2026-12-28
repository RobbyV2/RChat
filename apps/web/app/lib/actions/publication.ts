// Feed shortcuts use the same per-account reader as Home. The palette's
// subscription owns its lifetime, so building rows never starts a request.
import {
  Bell,
  Bookmark,
  CalendarDays,
  CircleUserRound,
  Clapperboard,
  Globe,
  Hash,
  Heart,
  ListOrdered,
  Newspaper,
  PenLine,
  Search,
  UserRound,
  UsersRound,
  type LucideIcon,
} from 'lucide-react'
import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { feedAvailable } from '../feed_navigation'
import { profileEditBlock } from '../policy'
import { openFeed } from '../profile_posts/open_feed'
import { feedReaders, guestReader } from '../profile_posts/readers'
import { available, type Section } from '../profile_posts/timeline'
import type { Action, ActionCtx } from './types'

const readers = new WeakMap<AccountSession, ReturnType<typeof feedReaders>>()

function canChoose({ acct, s }: ActionCtx, section: Section) {
  if (!feedAvailable(s) || acct !== client.shown()) return false
  if (s.guest) {
    if (section !== 'local' && section !== 'media') return false
    const reader = guestReader(acct)
    return !!reader && available(reader, section)
  }
  if (section === 'write' && profileEditBlock(s)) return false
  let source = readers.get(acct)
  if (!source) {
    source = feedReaders([acct])
    readers.set(acct, source)
  }
  const hosted = source.get().find(reader => !reader.app)
  return !!hosted && available(hosted, section)
}

function timeline(section: Section, title: string, icon: LucideIcon, keywords: string[]): Action {
  return {
    id: 'feed_' + section,
    title,
    scope: 'global',
    group: section === 'write' ? 'commands' : 'navigation',
    icon,
    keywords: ['feed', ...keywords],
    available: ctx => canChoose(ctx, section),
    run: ctx => {
      if (canChoose({ ...ctx, s: ctx.acct.store.getState() }, section)) openFeed(ctx.acct, section)
    },
  }
}

function myProfile({ s, acct }: ActionCtx) {
  return (
    acct === client.shown() &&
    !!s.me &&
    !!s.token &&
    !s.guest &&
    !s.streamer &&
    s.settingsLoaded &&
    !s.policyPending &&
    !s.signedOut &&
    !s.authExpired
  )
}

export const publicationActions: Action[] = [
  timeline('write', 'New post', PenLine, ['compose', 'write', 'publish', 'share', 'create post']),
  timeline('following', 'Following feed', UsersRound, [
    'posts',
    'subscriptions',
    'chronological',
    'timeline',
  ]),
  timeline('channels', 'Channel updates', Hash, ['announcements', 'mirrors', 'followed channels']),
  timeline('events', 'Upcoming events', CalendarDays, ['schedule', 'meetings', 'calendar']),
  timeline('local', 'Local posts', Newspaper, ['public', 'timeline', 'community']),
  timeline('media', 'Media feed', Clapperboard, [
    'watch',
    'listen',
    'video',
    'audio',
    'photos',
    'images',
  ]),
  timeline('for_you', 'For you', ListOrdered, ['recommendations', 'discover posts', 'suggestions']),
  timeline('people', 'Discover people and posts', Search, [
    'find',
    'search',
    'tags',
    'hashtags',
    'profiles',
  ]),
  timeline('mine', 'My posts', UserRound, ['published', 'profile posts', 'author']),
  timeline('bookmarks', 'Post bookmarks', Bookmark, ['read later', 'saved', 'collection']),
  timeline('favourites', 'Favourite posts', Heart, ['likes', 'favorites', 'stars']),
  timeline('alerts', 'Post alerts', Bell, ['notices', 'notifications', 'mentions', 'replies']),
  timeline('federated', 'Federated feed', Globe, [
    'ActivityPub',
    'remote posts',
    'other instances',
  ]),
  {
    id: 'my_profile',
    title: 'Open my profile',
    scope: 'global',
    group: 'navigation',
    keywords: ['my account', 'profile card', 'view profile', 'about me'],
    icon: CircleUserRound,
    available: myProfile,
    run: ctx => {
      const s = ctx.acct.store.getState()
      if (!myProfile({ ...ctx, s }) || !s.me) return
      const { username, display_name, avatar_kind, avatar_color, avatar_image } = s.me
      s.openProfile(
        { username, display_name, avatar_kind, avatar_color, avatar_image },
        null,
        Math.round(window.innerWidth / 2),
        96
      )
    },
  },
]
