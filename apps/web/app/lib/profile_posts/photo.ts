import { ALT_MAX, cleanAlt } from '../alt_text'
import { limitsOf } from '../instance_limits'
import { PEER_PHOTO_MAX } from '../p2p/profile_posts/image'
import { cell, type Cell } from '../place/live'
import { policyOf, profileEditBlock, siteDefaults, uploadLimit } from '../policy'
import { safeType } from '../sniff'
import type { RChatState } from '../store_types'
import type { Post, PostSource } from './model'
import type { SocialPolicy } from './social_access'

export const MIB = 1024 * 1024
export const HOSTED_MAX = 5 * MIB
export const MEDIA_MAX = 64 * MIB
export const CAPTIONS_MAX = 64 * 1024
const TYPES = ['image/jpeg', 'image/png']
const VIDEO = ['video/mp4', 'video/webm']
const AUDIO = ['audio/mp4', 'audio/webm', 'audio/mpeg']
const positive = (n: number) => Number.isSafeInteger(n) && n > 0
const validSide = (side: number, max: number) => positive(side) && side <= max
export const photoTypes = (kind: PostSource['kind']) =>
  kind === 'hosted' ? [...TYPES, 'image/webp'] : TYPES
export const mediaTypes = (kind: 'audio' | 'video'): readonly string[] =>
  kind === 'audio' ? AUDIO : VIDEO
export const mediaKind = (mime: string) =>
  AUDIO.includes(mime) ? 'audio' : VIDEO.includes(mime) ? 'video' : null

// Only a container check. The server verifies the actual tracks and duration
// before accepting a post, including audio-only MP4 and WebM.
export function matchesMedia(head: Uint8Array, mime: string) {
  const kind = mediaKind(mime)
  if (!kind || head.length < 12) return false
  const type = safeType(head, kind === 'audio')
  if (mime === 'audio/mp4' || mime === 'video/mp4') {
    const brand = String.fromCharCode(...head.subarray(8, 12))
    return type === mime && !['qt  ', 'dash', 'mmp4'].includes(brand)
  }
  if (type !== mime) return false
  if (mime !== 'audio/mpeg') return true
  // The generic sniffer recognizes all MPEG layers and any ID3 prefix.
  // Match only a Layer III frame or an ID3v2 tag with a sync-safe length.
  if (head[0] === 0xff)
    return (
      (head[1] & 0xe6) === 0xe2 &&
      (head[1] & 0x18) !== 8 &&
      (head[2] & 0x0c) !== 0x0c &&
      ![0, 15].includes(head[2] >> 4)
    )
  return [2, 3, 4].includes(head[3]) && head[4] !== 0xff && head.subarray(6, 10).every(b => b < 128)
}

// A file is a replacement. An omitted change retains the existing photo, while
// null explicitly removes it. The file stays local until the user submits.
export type PhotoChange = File | null | undefined

export type PostDraft = { body: string; photo?: PhotoChange; suggestedCaption?: boolean }

// The server requires text even for an audio-only post. A writer's own text
// survives attachment changes. The initial suggestion belongs to its recording.
export function withPostAttachment(
  draft: PostDraft,
  photo: PhotoChange,
  recorded = false
): PostDraft {
  if (draft.photo === photo) return draft
  const body = draft.suggestedCaption ? '' : draft.body
  return recorded && photo && !body.trim()
    ? { body: 'Voice message', photo, suggestedCaption: true }
    : { body, photo }
}

// Keep the composer and peer adapter's three-way change contract. Removing or
// replacing the selected File also releases its description and companion files.
type Details = {
  alt?: string
  poster?: File
  captions?: File
  // A selected file must still belong to this composer's active session.
  session?: AbortSignal
}
const drafts = new WeakMap<File, Cell<Details>>()
export function attachmentDetails(file: File) {
  let draft = drafts.get(file)
  if (!draft) {
    draft = cell<Details>({})
    drafts.set(file, draft)
  }
  return draft
}

const peerFiles = (s: RChatState) =>
  s.settings.p2p && (s.settings.asset_uploads || s.settings.p2p_attachments)

type PostSwitch =
  'profile_posts' | 'post_media' | 'post_video' | 'post_audio' | 'guest_posts' | 'public_posts'

function enabled(s: RChatState, key: PostSwitch) {
  const site = siteDefaults(s)
  // Older instances already supported stills, but cannot take a recording.
  const on = key === 'post_audio' || key === 'post_video' ? site[key] === true : site[key] !== false
  return on && s.settings[key] !== false && policyOf(s)?.values[key] !== false
}

export function mayAttach(
  s: RChatState,
  policy: SocialPolicy | null,
  kind: ReturnType<typeof mediaKind>
) {
  if (!policy?.profile_posts || !policy.post_media || !photoLimit(s, 'hosted')) return false
  if (!kind) return true
  const feature = kind === 'audio' ? 'post_audio' : 'post_video'
  return policy[feature] && enabled(s, feature)
}

export function photoLimit(s: RChatState, kind: PostSource['kind']) {
  if (!s.me || s.guest || s.authExpired || s.signedOut || s.policyPending) return 0
  if (kind === 'peer') return peerFiles(s) ? PEER_PHOTO_MAX : 0
  if (
    !s.settings.asset_uploads ||
    !enabled(s, 'profile_posts') ||
    !enabled(s, 'post_media') ||
    profileEditBlock(s)
  )
    return 0
  const max = enabled(s, 'post_video') || enabled(s, 'post_audio') ? MEDIA_MAX : HOSTED_MAX
  return Math.min(max, uploadLimit(s, limitsOf(s.instance).upload_bytes))
}

export function photoProblem(file: File, kind: PostSource['kind'], max: number) {
  if (!max)
    return kind === 'peer'
      ? 'Adding photos is unavailable for this identity.'
      : 'Adding attachments is unavailable for this identity.'
  if (kind === 'hosted' && mediaKind(file.type)) {
    const limit = Math.min(MEDIA_MAX, max)
    return positive(file.size) && file.size <= limit
      ? null
      : 'Choose an audio or video file up to ' + limit / MIB + ' MiB.'
  }
  if (!positive(file.size) || !photoTypes(kind).includes(file.type))
    return kind === 'peer'
      ? 'Choose a static JPEG or PNG.'
      : 'Choose a JPEG, PNG, WebP, MP4, WebM or MP3 file.'
  const limit = kind === 'hosted' ? Math.min(HOSTED_MAX, max) : max
  if (file.size > limit) return 'Choose a photo up to ' + limit / MIB + ' MiB.'
  return null
}

export function detailsProblem(details: Details, kind: ReturnType<typeof mediaKind>, max: number) {
  const { poster, captions } = details
  const alt = cleanAlt(details.alt ?? '')
  if (!alt.isWellFormed() || Array.from(alt).length > ALT_MAX)
    return 'Use a description of up to 1000 characters.'
  if (poster && kind !== 'video') return 'Only videos can have a poster.'
  if (
    poster &&
    (!photoTypes('hosted').includes(poster.type) || photoProblem(poster, 'hosted', max))
  )
    return 'Choose a static JPEG, PNG or WebP poster within the photo limit.'
  if (!kind && captions) return 'Only audio and video can have captions.'
  if (captions && (!positive(captions.size) || captions.size > CAPTIONS_MAX))
    return 'Choose a WebVTT file up to 64 KiB.'
  return null
}

export function photoExpiry(post: Post) {
  const attachment = post.media ?? post.image
  return attachment && 'expires_at' in attachment ? attachment.expires_at * 1000 : null
}

// Never infer access from an image identifier. These are local vetoes in addition
// to the current profile, audience and block checks on each individual byte read.
export function mayPreview(
  s: RChatState,
  kind: PostSource['kind'],
  viewer: string | null,
  post: Post,
  now: number
) {
  const { image, media } = post
  if (
    (!image && !media) ||
    (image && media) ||
    s.streamer ||
    s.policyPending ||
    s.authExpired ||
    s.signedOut ||
    !s.settings.asset_previews ||
    (!s.settings.asset_uploads && !s.settings.p2p_attachments)
  )
    return false
  if (viewer ? s.guest || !s.me : !s.settings.guests_enabled) return false
  if (kind === 'peer')
    return (
      !post.user &&
      !!image &&
      'id' in image &&
      !!viewer &&
      peerFiles(s) &&
      (post.audience === 'contacts' || (post.audience === 'only_me' && viewer === post.author))
    )
  const attachment = media ?? image
  if (
    !attachment ||
    !('revision' in attachment) ||
    !attachment.revision ||
    !positive(attachment.expires_at) ||
    !Number.isFinite(now) ||
    attachment.expires_at * 1000 <= now ||
    !enabled(s, 'profile_posts') ||
    !enabled(s, 'post_media') ||
    (!viewer && (!enabled(s, 'guest_posts') || !enabled(s, 'public_posts'))) ||
    post.user?.username !== post.author ||
    (s.guest ? null : (s.me?.username ?? null)) !== viewer ||
    s.blocked[post.author] === true ||
    !(
      post.audience === 'public' ||
      (post.audience === 'profile' && viewer !== null) ||
      (post.audience === 'private' && viewer === post.author)
    )
  )
    return false
  const { width, height, mime } = attachment
  if (!media) return TYPES.includes(mime) && validSide(width, 1024) && validSide(height, 1024)
  if (
    !positive(media.size) ||
    media.size > MEDIA_MAX ||
    !positive(media.duration_ms) ||
    media.duration_ms > 86_400_000 ||
    !media.kind ||
    mediaKind(mime) !== media.kind
  )
    return false
  return media.kind === 'audio'
    ? enabled(s, 'post_audio') && width === 0 && height === 0
    : enabled(s, 'post_video') &&
        validSide(width, 8192) &&
        validSide(height, 8192) &&
        width * height <= 40_000_000
}
