import { apiBaseOf, ask, ops, sendTo, signedInTo } from '../asks'
import type { AccountSession } from '../client/session'
import { staticImage } from '../p2p/profile_posts/image'
import { accountUsername } from '../qualified'
import { SNIFF_BYTES } from '../sniff'
import type { Post } from './model'
import { HOSTED_MAX, matchesMedia, mayPreview, MEDIA_MAX } from './photo'
import { socialAccess } from './social_access'

type Media = NonNullable<Post['media']>

// Seek within a complete local Blob. Count the incoming bytes and check the
// container as soon as its header arrives, without a second file-sized buffer.
async function verified(
  response: Response,
  media: Media,
  image: Media['poster'] | null,
  signal: AbortSignal
) {
  const mime = image?.mime ?? media.mime
  const limit = image ? HOSTED_MAX : Math.min(media.size, MEDIA_MAX)
  const length = response.headers.get('content-length')
  if (
    signal.aborted ||
    response.status !== 200 ||
    response.redirected ||
    !response.body ||
    response.headers.get('content-type') !== mime ||
    (length !== null && (!/^\d+$/.test(length) || Number(length) > limit))
  ) {
    void response.body?.cancel().catch(() => {})
    return null
  }
  const max = length === null ? limit : Number(length)
  const head = image ? null : new Uint8Array(Math.min(SNIFF_BYTES, media.size))
  let received = 0
  const bounded = new TransformStream<Uint8Array, Uint8Array>({
    transform(chunk, controller) {
      const start = received
      received += chunk.byteLength
      if (received > max) return controller.terminate()
      if (head && start < head.length) {
        head.set(chunk.subarray(0, head.length - start), start)
        if (received >= head.length && !matchesMedia(head, mime)) return controller.terminate()
      }
      controller.enqueue(chunk)
    },
  })
  const blob = await new Response(response.body.pipeThrough(bounded, { signal })).blob()
  // Terminating the stream discards the offending chunk. Never keep a prefix,
  // even when the preceding chunks alone matched the expected size.
  if (received !== blob.size || (length !== null && received !== max)) return null
  if (image) {
    const still = staticImage(new Uint8Array(await blob.arrayBuffer()), 1024)
    if (still?.type !== mime || still.width !== image.width || still.height !== image.height)
      return null
  } else if (received !== media.size) return null
  return blob.slice(0, received, mime)
}

// A post revision selects bytes at the author's profile. Nothing from the
// attachment is an address, and no object URL or bytes are shared across reads.
async function load(
  account: AccountSession,
  post: Post,
  request: AbortSignal,
  server: string | null | undefined,
  poster: boolean
): Promise<Blob | null> {
  const { author, id, media } = post
  if (
    !media ||
    post.image ||
    !/^[1-9]\d*$/.test(id) ||
    !Number.isSafeInteger(Number(id)) ||
    !accountUsername(author) ||
    !author.isWellFormed() ||
    author === '.' ||
    author === '..' ||
    /[\\/]/.test(author)
  )
    return null
  const image = poster ? media.poster : null
  if (poster && (!image || image.revision === media.revision)) return null
  const still = image && { ...post, image, media: undefined }
  const { revision } = image ?? media

  const { me, guest, token, guestGrants } = account.store.getState()
  const viewer = guest ? null : (me?.username ?? null)
  const access = viewer ? socialAccess(account) : null
  const policy = access?.get()
  const feature = media.kind === 'video' ? 'post_video' : 'post_audio'
  if (viewer && (!policy?.profile_posts || !policy.post_media || !policy[feature])) return null
  const base = apiBaseOf(account)
  const revoked = new AbortController()
  const signal = AbortSignal.any([request, account.lifetime.sessionMark(), revoked.signal])
  const current = () => {
    const s = account.store.getState()
    const now = account.time.now()
    return (
      !signal.aborted &&
      base === apiBaseOf(account) &&
      post.author === author &&
      post.id === id &&
      post.media === media &&
      (image ? media.poster : media)?.revision === revision &&
      s.guest === guest &&
      s.token === token &&
      signedInTo(account) === !!viewer &&
      (!server || !!viewer || s.guestGrants[server] === guestGrants[server]) &&
      access?.get() === policy &&
      mayPreview(s, 'hosted', viewer, post, now) &&
      (!still || mayPreview(s, 'hosted', viewer, still, now))
    )
  }
  if (!current()) return null

  const op = ops.profile_posts_media
  const path = op.path.replace('{username}', encodeURIComponent(author)).replace('{id}', id)
  const query = new URLSearchParams({ revision })
  if (server) query.set('server', server)
  const check = () => {
    if (!current()) revoked.abort()
  }
  const stop = account.store.subscribe(check)
  const unsubscribe = access?.subscribe(check)
  try {
    // Like the file client, send only this session's token or the named
    // server's guest grant. Even a guest on the home site must omit cookies,
    // as a media cookie could belong to another account in a different tab.
    const response = await sendTo(
      account,
      ask.send(op.method, path + '?' + query, undefined, {
        as: { file: server || undefined },
        trust: { media: true },
        cookies: 'omit',
        redirect: 'error',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        signal,
      })
    )
    check()
    const blob = await verified(response, media, image, signal)
    return current() ? blob : null
  } catch (error) {
    if (!current()) return null
    throw error
  } finally {
    unsubscribe?.()
    stop()
  }
}

export function hostedStream(
  account: AccountSession,
  post: Post,
  signal: AbortSignal,
  server?: string | null
): Promise<Blob | null> {
  return load(account, post, signal, server, false)
}

export function hostedPoster(
  account: AccountSession,
  post: Post,
  signal: AbortSignal,
  server?: string | null
): Promise<Blob | null> {
  return load(account, post, signal, server, true)
}
