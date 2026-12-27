import type { SocialPolicy } from './profile_posts/social_access'
import type { RChatState } from './store_types'

export type SocialPreferences = SocialPolicy['preferences']
export type Preference = keyof SocialPreferences
export type SocialSwitch = Exclude<Preference, 'chronological'>

export const socialAccount = (
  s: Pick<RChatState, 'me' | 'token' | 'guest' | 'signedOut' | 'authExpired'>
) => !!s.me?.username && !!s.token && !s.guest && !s.signedOut && !s.authExpired

// Search, navigation and the page use the same list. These are personal
// choices only. No control here can extend a post's audience.
export const socialChoices = {
  social_feed: ['Show feeds', 'Read timelines of posts you have access to.'],
  social_ranking: [
    'Allow personalized ranking',
    'Let this site order posts by relevance. Turning this off restores newest first.',
  ],
  chronological: ['Default feed order', 'Newest first always works when your feed is available.'],
  recommendations: ['Show me recommendations', 'Include suggested posts in my personalized feed.'],
  public_posts: [
    'Public posts',
    'Let me make individual posts public. Turning this off pauses guest viewing and RSS, and clears consent to ActivityPub publishing and recommendations of my posts.',
  ],
  guest_posts: [
    'Guest viewing',
    'Guests and signed-out visitors can only read eligible public posts. Turning this off stops public RSS access and clears consent to ActivityPub publishing and recommendations of my posts.',
  ],
  recommend_posts: [
    'Recommend my public posts',
    'Allow posts I select to appear as suggestions for other people.',
  ],
  post_rss: [
    'Public RSS feed',
    'Include eligible public posts in my profile feed for RSS readers.',
  ],
  activitypub: [
    'Use ActivityPub',
    'Connect with other sites. Turning this off also turns off publishing and receiving.',
  ],
  activitypub_publish: [
    'Publish through ActivityPub',
    'Allow sharing posts I explicitly select with other sites.',
  ],
  activitypub_receive: [
    'Receive ActivityPub posts',
    'Allow posts from accounts I follow on other sites.',
  ],
  post_media: ['Media attachments', 'Use images and other supported media in posts.'],
  post_video: ['Video', 'Allow video attachments on posts.'],
  post_audio: ['Audio', 'Allow audio attachments on posts.'],
  post_polls: ['Polls', 'Create and vote in polls on posts.'],
  post_tags: ['Hashtags and topics', 'Use tags to organize posts by topic.'],
  post_search: [
    'Post search',
    'Search posts I can already see. Searching topics also requires hashtags.',
  ],
  post_follows: ['Follows', 'Follow profiles to keep up with posts.'],
  post_replies: ['Replies', 'Reply to posts that allow replies.'],
  post_boosts: ['Boosts', 'Share eligible posts with others.'],
  post_favorites: ['Favorites', 'Mark posts as favorites.'],
  post_bookmarks: ['Private bookmarks', 'Save posts for myself while I have access to them.'],
  post_notices: ['Post notifications', 'Receive notices about activity on posts.'],
} as const satisfies Record<Preference, readonly [string, string]>

export const socialGroups = [
  {
    id: 'user_social_feed',
    label: 'My feed',
    keys: ['social_feed', 'social_ranking', 'chronological', 'recommendations'],
    keywords: ['chronological', 'newest first', 'timeline', 'ranking', 'suggestions'],
  },
  {
    id: 'user_social_audience',
    label: 'Audience and discovery',
    keys: ['public_posts', 'guest_posts', 'recommend_posts', 'post_rss'],
    keywords: [
      'profile posts',
      'visibility',
      'signed out',
      'guest viewing',
      'recommendations',
      'RSS',
    ],
  },
  {
    id: 'user_social_activitypub',
    label: 'ActivityPub',
    keys: ['activitypub', 'activitypub_publish', 'activitypub_receive'],
    keywords: [
      'federation',
      'fediverse',
      'remote posts',
      'Mastodon',
      'syndication',
      'manage connections',
      'withdraw',
      'unfollow',
    ],
  },
  {
    id: 'user_social_content',
    label: 'Media, polls and topics',
    keys: ['post_media', 'post_video', 'post_audio', 'post_polls', 'post_tags', 'post_search'],
    keywords: ['attachments', 'images', 'tags', 'hashtags', 'search'],
  },
  {
    id: 'user_social_interactions',
    label: 'Interactions and notices',
    keys: [
      'post_follows',
      'post_replies',
      'post_boosts',
      'post_favorites',
      'post_bookmarks',
      'post_notices',
    ],
    keywords: ['likes', 'repost', 'notifications', 'saved posts'],
  },
] as const satisfies readonly {
  id: string
  label: string
  keys: readonly Preference[]
  keywords: readonly string[]
}[]

export const socialRows = socialGroups.map(({ id, label, keys, keywords }) => ({
  id,
  label,
  account: true,
  keywords: [...keywords, ...keys.map(k => socialChoices[k][0])],
}))

// Positive grants are independent. The account switch grants neither
// direction of ActivityPub, and receiving suggestions never promotes the author.
export const reviews = {
  activitypub: {
    title: 'Enable ActivityPub?',
    detail:
      'ActivityPub lets your account interact with people on other sites. Your public profile may be discoverable there. Choose publishing and receiving separately.',
    accept: 'Enable ActivityPub',
  },
  activitypub_publish: {
    title: 'Allow publishing to other sites?',
    detail:
      'You still choose which public posts to share. Other servers may keep or redistribute copies, even after you delete a post or turn publishing off. Interactions such as replies, follows and favorites can also reach other sites.',
    accept: 'Allow publishing',
  },
  activitypub_receive: {
    title: 'Allow posts from other sites?',
    detail:
      'Your instance can request posts and profile information from other servers. Those servers can learn about requests and follows. Their moderation rules may differ from yours.',
    accept: 'Allow receiving',
  },
  recommend_posts: {
    title: 'Recommend my public posts?',
    detail:
      'People who do not follow you may see eligible public posts you select for recommendations. Your other posts keep their current audience.',
    accept: 'Allow recommendations',
  },
} as const
export type Review = keyof typeof reviews
export const needsReview = (key: Preference): key is Review => Object.hasOwn(reviews, key)

const prerequisites: Partial<Record<Preference, readonly SocialSwitch[]>> = {
  guest_posts: ['public_posts'],
  post_rss: ['public_posts', 'guest_posts'],
  recommend_posts: ['public_posts', 'guest_posts'],
  post_video: ['post_media'],
  post_audio: ['post_media'],
  social_ranking: ['social_feed'],
  recommendations: ['social_feed', 'social_ranking'],
  chronological: ['social_feed', 'social_ranking'],
  activitypub_publish: ['activitypub', 'public_posts', 'guest_posts'],
  activitypub_receive: ['activitypub'],
}

export function unavailableReason(policy: SocialPolicy, key: Preference): string | null {
  if (!policy.profile_posts) return 'Profile posts are unavailable for this account.'
  if (!policy.allowed[key]) return 'Unavailable under site or account restrictions.'
  const missing = prerequisites[key]?.find(
    k => !policy[k] || !policy.allowed[k] || !policy.preferences[k]
  )
  if (missing) return `Turn on “${socialChoices[missing][0]}” first.`
  return null
}

export function newestFirst(policy: SocialPolicy) {
  return (
    !!unavailableReason(policy, 'chronological') ||
    policy.chronological ||
    policy.preferences.chronological
  )
}

// Send one field, never a copy of the effective policy. A suspended
// preference can still be revoked, including when the site disables posts.
export function socialPatch(
  policy: SocialPolicy,
  key: Preference,
  enabled: boolean,
  confirmed?: Review
): Partial<SocialPreferences> | null {
  if (
    !Object.hasOwn(socialChoices, key) ||
    typeof enabled !== 'boolean' ||
    policy.preferences[key] === enabled
  )
    return null
  if (key === 'chronological' ? !enabled : enabled) {
    if (unavailableReason(policy, key)) return null
    if (needsReview(key) && confirmed !== key) return null
  }
  return { [key]: enabled }
}
