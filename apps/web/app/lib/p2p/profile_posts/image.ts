import { isRecord } from '../../bytes'
import { sha256 } from '../../crypto/hash'
import { imageSize, safeType } from '../../sniff'
import { b64u, bytesOf, concat, isInt, utf8 } from '../canonical'
import { LIMITS } from '../content'
import { RANGES, type Local } from '../limits'
import type { PeerPost } from './model'

export const PEER_PHOTO_MAX = 25 * 1024 * 1024

// A page can advertise an image, never a URL, file name or the image itself.
export interface PostImage {
  id: string
  type: 'image/jpeg' | 'image/png'
  size: number
  width: number
  height: number
}

export type ImageTarget = Pick<PeerPost, 'author' | 'id' | 'image'>
export interface Thumbnail {
  bytes: Uint8Array
  type: PostImage['type']
  width: number
  height: number
}

export const isImageId = (id: unknown): id is string =>
  typeof id === 'string' && id.length === 43 && !!bytesOf(id, 32)

// Durable records and imports need the wire ceiling even when no account
// is running. Live previews also respect the receiving device's tighter limit.
const wireSide = RANGES['files.side'][1]

export function readImage(x: unknown, files?: Local['files']): PostImage | null {
  if (!isRecord(x)) return null
  const { id, type, size, width, height } = x
  if (
    !isImageId(id) ||
    (type !== 'image/jpeg' && type !== 'image/png') ||
    !isInt(size, 1) ||
    size > LIMITS.thumb ||
    !isInt(width, 1) ||
    width > wireSide ||
    !isInt(height, 1) ||
    height > wireSide ||
    (files && (width > files.side || height > files.side || width * height > files.previewPixels))
  )
    return null
  return { id, type, size, width, height }
}

// Metadata stripping keeps animation chunks. Walk the PNG chunks, including
// the end marker, before handing the image to a decoder.
function staticPng(bytes: Uint8Array) {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength)
  for (let at = 8; at + 12 <= bytes.length;) {
    const length = view.getUint32(at)
    const type = String.fromCharCode(...bytes.subarray(at + 4, at + 8))
    if (type === 'acTL' || type === 'fcTL' || type === 'fdAT') return false
    if (type === 'IHDR' && (at !== 8 || length !== 13)) return false
    at += length + 12
    if (type === 'IEND') return length === 0 && at === bytes.length
  }
  return false
}

export function staticImage(bytes: Uint8Array, side: number): Thumbnail | null {
  const type = safeType(bytes)
  if (type !== 'image/jpeg' && type !== 'image/png') return null
  const size = imageSize(bytes)
  if (!size || !size.w || !size.h || size.w > side || size.h > side) return null
  if (type === 'image/png' ? !staticPng(bytes) : bytes.at(-2) !== 0xff || bytes.at(-1) !== 0xd9)
    return null
  return { bytes, type, width: size.w, height: size.h }
}

// Different posts and even a text-only edit of the same post have different
// image references. A saved reference never grants permission to fetch a file.
export function imageFor(post: PeerPost, thumb: Thumbnail): PostImage {
  const { bytes, type, width, height } = thumb
  const context = utf8(`rchat-profile-image1\0${post.author}\0${post.id}\0${post.edited ?? 0}\0`)
  return { id: b64u(sha256(concat(context, bytes))), type, width, height, size: bytes.length }
}

export function checkedImage(
  post: PeerPost,
  data: unknown,
  files?: Local['files']
): Thumbnail | null {
  const image = readImage(post.image, files)
  if (!image || typeof data !== 'string' || data.length !== Math.ceil((image.size * 4) / 3))
    return null
  const bytes = bytesOf(data, image.size)
  const thumb = bytes && staticImage(bytes, Math.max(image.width, image.height))
  return thumb &&
    thumb.type === image.type &&
    thumb.width === image.width &&
    thumb.height === image.height &&
    imageFor(post, thumb).id === image.id
    ? thumb
    : null
}
