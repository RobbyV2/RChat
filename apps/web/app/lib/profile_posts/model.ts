import type {
  ProfilePostAudience,
  ProfilePostImage,
  ProfilePostMedia,
  ProfilePostStats,
  ProfilePoll,
  ProfilePollInput,
} from '../api/gen'
import type { Page } from '../load'
import type { Live } from '../place/live'
import type { Audience as PeerAudience, PeerPost } from '../p2p/profile_posts/model'
import type { UserRef } from '../types'
import type { PhotoChange } from './photo'

export type Audience = ProfilePostAudience | PeerAudience
export interface SocialDraft {
  reply_to?: number
  poll?: ProfilePollInput
  content_warning?: string
  sensitive?: boolean
  recommend?: boolean
  activitypub?: boolean
  remote?: boolean
}

export type Post = Omit<PeerPost, 'audience' | 'image'> & {
  stats?: ProfilePostStats
  media?: ProfilePostMedia
  tags?: string[]
  mentions?: string[]
  reply_to?: number | null
  thread_root?: number | null
  parent_unavailable?: boolean
  boostedBy?: UserRef
  boostedAt?: number
  content_warning?: string | null
  sensitive?: boolean
  activitypub?: boolean
  remote?: boolean
  recommend?: boolean
  recommendation?: string | null
  poll?: ProfilePoll
  user?: UserRef
  audience: Audience
  image?: ProfilePostImage | PeerPost['image']
}
export type PostPage = Page<Post> & { following?: boolean }

// A null author means the current identity's Following feed.
export type PostView = { author: string; id?: string } | null

export interface PostSource {
  kind: 'hosted' | 'peer'
  viewer: string | null
  server?: string | null
  react?(post: Post, kind: 'favourite' | 'boost' | 'bookmark', on: boolean): Promise<void>
  revision: Live<number>
  imagesEnabled(author?: string): boolean
  load(view: PostView, before: string | null, signal: AbortSignal): Promise<PostPage | null>
  preview(post: Post, signal: AbortSignal): Promise<Blob | null>
  save(
    body: string,
    audience: Audience,
    original?: Post,
    photo?: PhotoChange,
    social?: SocialDraft
  ): Promise<void>
  remove(post: Post): Promise<void>
  follow(author: string, on: boolean): Promise<void>
}

export const AUDIENCES: Record<Audience, string> = {
  profile: 'Signed-in profile readers',
  public: 'Public, including RSS',
  private: 'Only me',
  contacts: 'P2P contacts',
  only_me: 'Only me',
}

export const choices = (kind: PostSource['kind']): Audience[] =>
  kind === 'hosted' ? ['profile', 'private', 'public'] : ['contacts', 'only_me']

export function postProblem(body: string, kind: PostSource['kind'] = 'hosted') {
  const text = body.trim()
  if (!text) return 'Write something before publishing.'
  // Hosted posts can be made public later. Match the server's XML 1.0 text rules.
  if (
    !text.isWellFormed() ||
    text.includes('\0') ||
    (kind === 'hosted' && /[^\t\n\r\u0020-\ufffd\u{10000}-\u{10ffff}]/u.test(text))
  )
    return 'Remove invalid characters.'
  if (Array.from(text).length > 500) return 'Use up to 500 characters.'
  return null
}
