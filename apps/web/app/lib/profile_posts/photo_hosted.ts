import { cleanAlt } from '../alt_text'
import { readStart } from '../api/read_start'
import { apiBaseOf, ask, sendTo, signedInTo } from '../asks'
import type { AccountSession } from '../client/session'
import { cleanFile } from '../photo_details'
import { staticImage } from '../p2p/profile_posts/image'
import { accountUsername } from '../qualified'
import { imageSize, safeType, SNIFF_BYTES } from '../sniff'
import type { Post } from './model'
import {
  attachmentDetails,
  CAPTIONS_MAX,
  detailsProblem,
  HOSTED_MAX,
  matchesMedia,
  mayAttach,
  mayPreview,
  mediaKind,
  photoLimit,
  photoProblem,
  photoTypes,
  type PhotoChange,
} from './photo'
import { socialAccess } from './social_access'

const invalidPhoto =
  'Choose a static JPEG, PNG or WebP up to 24 megapixels and 8192 pixels per side.'

// Remove camera metadata and the local filename from both photos and posters.
async function still(file: File) {
  const bytes = new Uint8Array(await file.arrayBuffer())
  const size = imageSize(bytes)
  if (
    !size ||
    !size.w ||
    !size.h ||
    size.w > 8192 ||
    size.h > 8192 ||
    size.w * size.h > 24_000_000 ||
    safeType(bytes) !== file.type
  )
    throw new Error(invalidPhoto)
  if (file.type === 'image/webp') {
    // VP8X bit 1 announces an animated WebP.
    if (String.fromCharCode(...bytes.subarray(12, 16)) === 'VP8X' && bytes[20] & 2)
      throw new Error(invalidPhoto)
  } else if (!staticImage(bytes, 8192)) throw new Error(invalidPhoto)
  const ext = file.type === 'image/jpeg' ? 'jpg' : file.type.slice(6)
  return cleanFile(new File([bytes], 'photo.' + ext, { type: file.type }), false)
}

async function recording(file: File) {
  const head = new Uint8Array(await file.slice(0, SNIFF_BYTES).arrayBuffer())
  if (!matchesMedia(head, file.type)) throw new Error('Choose a valid MP4, WebM or MP3 file.')
  const ext = file.type === 'audio/mpeg' ? 'mp3' : file.type.split('/')[1]
  return cleanFile(new File([file], 'media.' + ext, { type: file.type }), false)
}

const invalidCaptions = 'Choose a plain WebVTT file with ordered captions up to 64 KiB.'

function cueTime(value: string) {
  const parts = /^(?:(\d{2,5}):)?([0-5]\d):([0-5]\d)\.(\d{3})$/.exec(value)
  if (!parts) throw new Error(invalidCaptions)
  return (
    ((Number(parts[1] ?? 0) * 60 + Number(parts[2])) * 60 + Number(parts[3])) * 1000 +
    Number(parts[4])
  )
}

// Match the server's plain WebVTT subset. The final duration check belongs
// to the server, which inspects the tracks without trusting client metadata.
async function readCaptions(file: File) {
  let text: string
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer())
  } catch {
    throw new Error(invalidCaptions)
  }
  text = text.replace(/\r\n?/g, '\n')
  if (/\p{Cc}/u.test(text.replace(/[\n\t]/g, ''))) throw new Error(invalidCaptions)
  const [header, ...blocks] = text.trim().split('\n\n')
  if (header !== 'WEBVTT') throw new Error(invalidCaptions)
  let last = 0
  const cues: string[] = []
  for (const block of blocks) {
    if (!block.trim()) continue
    const lines = block.trim().split('\n')
    if (/^\d+$/.test(lines[0])) lines.shift()
    const timing = lines.shift()
    const times = timing?.split(' --> ')
    if (times?.length !== 2 || cues.length >= 2048) throw new Error(invalidCaptions)
    const start = cueTime(times[0])
    if (
      start < last ||
      cueTime(times[1]) <= start ||
      !lines.length ||
      lines.some(line => !line.trim() || /[<>]/.test(line))
    )
      throw new Error(invalidCaptions)
    cues.push(timing + '\n' + lines.join('\n'))
    last = start
  }
  const normalized = 'WEBVTT\n\n' + cues.join('\n\n') + '\n'
  if (!cues.length || new TextEncoder().encode(normalized).length > CAPTIONS_MAX)
    throw new Error(invalidCaptions)
  return normalized
}

type Attachment = {
  image_upload?: string
  media_upload?: string
  media_alt?: string
  media_captions?: string
  poster_upload?: string
  remove_image?: boolean
}

export async function prepareAttachment(
  account: AccountSession,
  change: PhotoChange,
  session: AbortSignal
): Promise<Attachment> {
  if (change === undefined) return {}
  if (change === null) return { remove_image: true }
  const { me, token } = account.store.getState()
  const base = apiBaseOf(account)
  const access = socialAccess(account)
  const policy = access.get()
  const draft = attachmentDetails(change)
  const details = draft.get()
  const { poster, captions } = details
  const kind = mediaKind(change.type)
  const check = () => {
    const state = account.store.getState()
    if (
      session.aborted ||
      session !== account.lifetime.sessionMark() ||
      (details.session && details.session !== session) ||
      base !== apiBaseOf(account) ||
      signedInTo(account) !== !!token ||
      token !== state.token ||
      me?.username !== state.me?.username
    )
      throw new Error('The active account changed.')
    // A live editor requires the same effective permissions before and after
    // every upload. Only a standalone legacy photo can lack a social scope.
    if (
      draft.get() !== details ||
      access.get() !== policy ||
      ((kind || details.session || token || policy) && !mayAttach(state, policy, kind))
    )
      throw new Error('This attachment is unavailable.')
    const max = photoLimit(state, 'hosted')
    const problem = photoProblem(change, 'hosted', max) ?? detailsProblem(details, kind, max)
    if (problem) throw new Error(problem)
  }
  check()
  const alt = cleanAlt(details.alt ?? '')
  const result: Attachment = alt ? { media_alt: alt } : {}
  // Validate all local files before creating even the first private upload.
  if (captions) result.media_captions = await readCaptions(captions)
  const main = await (kind ? recording(change) : still(change))
  const cover = poster && (await still(poster))
  const upload = async (file: File) => {
    check()
    const media = await sendTo(
      account,
      ask.uploadMedia(file, null, { keep: false, signal: session })
    )
    check()
    return media.id
  }
  if (kind) result.media_upload = await upload(main)
  else result.image_upload = await upload(main)
  if (cover) result.poster_upload = await upload(cover)
  check()
  return result
}

export async function uploadPhoto(account: AccountSession, file: File, session: AbortSignal) {
  if (!photoTypes('hosted').includes(file.type)) throw new Error(invalidPhoto)
  const { image_upload } = await prepareAttachment(account, file, session)
  if (!image_upload) throw new Error(invalidPhoto)
  return image_upload
}

// A home connection normally sends same-origin cookies when it has no token.
// A guest must never borrow the media cookie of another account in that browser.
async function guestPhoto(
  account: AccountSession,
  path: string,
  server: string | null,
  signal: AbortSignal,
  mime: string
) {
  const response = await sendTo(
    account,
    ask.send('GET', path, undefined, {
      as: { file: server ?? undefined },
      trust: { media: true },
      cookies: 'omit',
      redirect: 'error',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
      signal,
    })
  )
  const length = response.headers.get('content-length')
  if (
    response.status !== 200 ||
    response.redirected ||
    !response.body ||
    response.headers.get('content-type') !== mime ||
    (length !== null && (!/^\d+$/.test(length) || Number(length) > HOSTED_MAX))
  ) {
    void response.body?.cancel().catch(() => {})
    return null
  }
  const max = length === null ? HOSTED_MAX : Number(length)
  const { bytes, cut } = await readStart(response.body, max)
  if (cut || (length !== null && bytes.length !== max)) return null
  return new Blob([bytes], { type: mime })
}

export async function hostedPhoto(
  account: AccountSession,
  server: string | null,
  viewer: string | null,
  post: Post,
  signal: AbortSignal,
  route: string,
  current: () => boolean
): Promise<Blob | null> {
  const image = post.image
  const base = apiBaseOf(account)
  const { token, guest, guestGrants } = account.store.getState()
  const access = viewer ? socialAccess(account) : null
  const policy = access?.get()
  const allowed = () => {
    const state = account.store.getState()
    return (
      !signal.aborted &&
      current() &&
      base === apiBaseOf(account) &&
      state.token === token &&
      state.guest === guest &&
      signedInTo(account) === !!token &&
      (viewer ? !!token || !account.conn.isHome : !token) &&
      (!server || !!viewer || state.guestGrants[server] === guestGrants[server]) &&
      access?.get() === policy &&
      (!viewer || (!token && !policy) || (policy?.profile_posts && policy.post_media)) &&
      mayPreview(state, 'hosted', viewer, post, account.time.now())
    )
  }
  if (
    !image ||
    !('revision' in image) ||
    !allowed() ||
    !/^[1-9]\d*$/.test(post.id) ||
    !Number.isSafeInteger(Number(post.id)) ||
    !accountUsername(post.author) ||
    !post.author.isWellFormed() ||
    /[\\/]/.test(post.author) ||
    post.author === '.' ||
    post.author === '..'
  )
    return null
  // Only the generated profile media route, with this account's credentials.
  // authedBlob refuses redirects and caps the stream even without Content-Length.
  const path = route.replace('{username}', encodeURIComponent(post.author)).replace('{id}', post.id)
  const query = new URLSearchParams({ revision: image.revision })
  if (server) query.set('server', server)
  const target = path + '?' + query
  const blob =
    !viewer && account.conn.isHome
      ? await guestPhoto(account, target, server, signal, image.mime)
      : await sendTo(
          account,
          ask.authedBlob(base + target, server ?? undefined, signal, HOSTED_MAX)
        )
  if (!blob || !allowed() || blob.size > HOSTED_MAX || blob.type !== image.mime) return null
  const actual = staticImage(new Uint8Array(await blob.arrayBuffer()), 1024)
  return actual &&
    actual.type === image.mime &&
    actual.width === image.width &&
    actual.height === image.height &&
    allowed()
    ? blob
    : null
}
