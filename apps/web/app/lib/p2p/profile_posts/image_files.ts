import { cleanFile } from '../../photo_details'
import { placeholderOf, type PictureModule } from '../../picture_files'
import { IMAGE_PIXELS, imageSize, safeType } from '../../sniff'
import { fromB64u } from '../canonical'
import { LIMITS } from '../content'
import { previewOf } from '../files'
import { LOCAL, type Local } from '../limits'
import { checkedImage, PEER_PHOTO_MAX, staticImage, type Thumbnail } from './image'
import type { PeerPost } from './model'

export interface ImageOptions {
  enabled?: () => boolean
  files?: Local['files']
  loadPicture?: () => Promise<PictureModule>
}

const invalid = () => new Error('Choose a static JPEG or PNG up to 25 MiB and 40 megapixels.')

// A large source goes through the normal peer thumbnail encoder. A file that
// already fits can retain transparency and aspect ratio. Never store originals,
// camera details, file names, reusable blob handles or a URL for a peer.
export async function prepareImage(source: Blob, options: ImageOptions): Promise<Thumbnail> {
  if (
    !source.size ||
    source.size > PEER_PHOTO_MAX ||
    (source.type !== 'image/png' && source.type !== 'image/jpeg')
  )
    throw invalid()
  const limits = options.files ?? LOCAL.files
  const head = new Uint8Array(await source.slice(0, limits.headBytes).arrayBuffer())
  const size = imageSize(head)
  if (
    safeType(head) !== source.type ||
    !size ||
    !size.w ||
    !size.h ||
    size.w * size.h > Math.min(IMAGE_PIXELS, limits.previewPixels)
  )
    throw invalid()
  const file = await cleanFile(new File([source], 'image', { type: source.type }), false)
  const bytes = new Uint8Array(await file.arrayBuffer())
  const original = staticImage(bytes, IMAGE_PIXELS)
  if (
    !original ||
    original.type !== file.type ||
    original.width !== size.w ||
    original.height !== size.h
  )
    throw invalid()
  let thumb: Thumbnail | null = original
  if (file.size > LIMITS.thumb || Math.max(size.w, size.h) > limits.side) {
    const made = await previewOf(file, limits)
    thumb = made.thumb ? staticImage(fromB64u(made.thumb), limits.side) : null
  }
  if (!thumb || thumb.bytes.length > LIMITS.thumb || !(await decoded(thumb, options)))
    throw new Error('Could not make a small preview of this image.')
  return thumb
}

// Decode the bounded bytes using the app's picture module before displaying.
// It never queries a URL supplied by a peer. The placeholder itself is not kept.
async function decoded(thumb: Thumbnail, options: ImageOptions) {
  const blob = new Blob([new Uint8Array(thumb.bytes)], { type: thumb.type })
  return (await placeholderOf(blob, options.loadPicture)) ? blob : null
}

export async function previewBlob(post: PeerPost, data: unknown, options: ImageOptions) {
  const thumb = checkedImage(post, data, options.files ?? LOCAL.files)
  return thumb && decoded(thumb, options)
}
