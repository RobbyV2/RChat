import type { FeatureItem } from '../features/item'
import { FEATURES, type FeatureKey } from '../features/registry.gen'

// Site switches and profile caps share these keys. Publishing, receiving,
// author recommendations and chronological order remain personal choices.
export const SOCIAL_KEYS = [
  'profile_posts',
  'guest_posts',
  'public_posts',
  'post_media',
  'post_rss',
  'post_follows',
  'post_replies',
  'post_boosts',
  'post_favorites',
  'social_feed',
  'social_ranking',
  'recommendations',
  'activitypub',
  'post_video',
  'post_audio',
  'post_tags',
  'post_search',
  'post_polls',
  'post_notices',
  'post_bookmarks',
] as const satisfies readonly FeatureKey[]

const keys = new Set<string>(SOCIAL_KEYS)
export const isSocialControl = (key: string) => keys.has(key)

// Keep the names and descriptions in the profile editor aligned with Features.
const controls = new Map<string, FeatureItem>(
  FEATURES.filter(f => isSocialControl(f.key)).map(f => [f.key, f])
)
export const socialControl = (key: string) => controls.get(key)

const aliases: Record<string, string[]> = {
  guest_posts: ['read only'],
  post_rss: ['subscribe'],
  social_ranking: ['newest first', 'for you'],
  activitypub: ['activity pub'],
}

export function socialKeywords(key: string, existing?: string[]) {
  if (!isSocialControl(key)) return existing
  const words = existing ?? socialControl(key)?.keywords ?? []
  return ['social', 'posts and feeds', ...words, ...(aliases[key] ?? [])]
}

export function socialNote(key: string) {
  switch (key) {
    case 'activitypub':
    case 'guest_posts':
    case 'public_posts':
    case 'recommendations':
    case 'post_rss':
    case 'profile_posts':
      return socialControl(key)?.line
    case 'social_ranking':
      return 'Chronological order is the default. Turning this off keeps feeds newest first.'
    case 'post_video':
    case 'post_audio':
      return 'Requires media in profile posts.'
    case 'post_search':
      return 'Finding topics also requires hashtags.'
  }
}
