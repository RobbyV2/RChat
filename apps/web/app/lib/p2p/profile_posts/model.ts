import { isRecord } from '../../bytes'
import { b64u, bytesOf, isInt, randomBytes } from '../canonical'
import { readImage, type PostImage } from './image'

export const POST_LENGTH = 500
export const PAGE_SIZE = 20
export type Audience = 'contacts' | 'only_me'

export interface PeerPost {
  author: string
  id: string
  body: string
  audience: Audience
  created: number
  edited: number | null
  image?: PostImage
}

export type ProfileWire =
  | { post: PeerPost; thumbnail?: string }
  | { following: string[]; updated: number }
  | { deleted: true }

// The fixed-width timestamp gives the object table a stable newest-first order.
// The random suffix distinguishes simultaneous publications, including across devices.
export const newPostId = (ms: number) => ms.toString(16).padStart(12, '0') + b64u(randomBytes(16))

// The first possible 16-byte base64url suffix in string order is 21 hyphens
// and A. An exclusive cursor here includes the author's whole last millisecond.
export function afterPublication(post: PeerPost) {
  if (post.created === 0xffffffffffff) return ''
  return (post.created + 1).toString(16).padStart(12, '0') + '-'.repeat(21) + 'A'
}

export const isPostId = (id: unknown): id is string =>
  typeof id === 'string' &&
  id.length === 34 &&
  /^[0-9a-f]{12}/.test(id) &&
  !!bytesOf(id.slice(12), 16)

export function readPost(value: unknown, author: string, own: boolean): PeerPost | null {
  if (!isRecord(value) || value.author !== author) return null
  const { id, body, audience, created, edited } = value
  if (
    !isPostId(id) ||
    !isInt(created) ||
    created !== parseInt(id.slice(0, 12), 16) ||
    (edited !== null && (!isInt(edited, created) || edited > 0xffffffffffff)) ||
    (audience !== 'contacts' && !(own && audience === 'only_me')) ||
    typeof body !== 'string' ||
    body.length > POST_LENGTH * 2 ||
    body.includes('\0') ||
    !body.trim() ||
    !body.isWellFormed() ||
    Array.from(body).length > POST_LENGTH
  )
    return null
  // Rebuild from the allowed fields. An imported record or a peer can carry extras.
  const image = readImage(value.image)
  return { author, id, body, audience, created, edited, ...(image ? { image } : {}) }
}

export function makePost(
  author: string,
  body: string,
  audience: Audience,
  now: number,
  old?: PeerPost
) {
  const value = readPost(
    {
      author,
      id: old?.id ?? newPostId(now),
      created: old?.created ?? now,
      edited: old ? Math.max((old.edited ?? old.created) + 1, now) : null,
      body: body.trim(),
      audience,
    },
    author,
    true
  )
  if (!value)
    throw new Error(`Choose an audience and write a post of up to ${POST_LENGTH} characters.`)
  return value
}
