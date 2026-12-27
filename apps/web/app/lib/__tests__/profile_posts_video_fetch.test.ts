import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { endpointsFrom, InstanceConnection } from '../instances'
import { cell } from '../place/live'
import type { Post } from '../profile_posts/model'
import { socialAccess } from '../profile_posts/social_access'
import { hostedPoster, hostedStream } from '../profile_posts/video'
import { Secret } from '../secret'
import { imageSize } from '../sniff'
import { me, user } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testSession } from './test_account'

const png = new Uint8Array(
  readFileSync(new URL('../../../../../assets/strip_cases/text.png', import.meta.url))
)
const dimensions = imageSize(png)!
const poster = {
  mime: 'image/png',
  revision: 'aa'.repeat(16),
  width: dimensions.w,
  height: dimensions.h,
  expires_at: 2_000_000_000,
}
const mp4 = new TextEncoder().encode('\0\0\0\x18ftypisom\0\0\0\0isommp42')
const media = {
  kind: 'video' as const,
  revision: 'bb'.repeat(16),
  mime: 'video/mp4',
  width: 640,
  height: 360,
  duration_ms: 2000,
  expires_at: poster.expires_at,
  size: mp4.length,
  poster,
}
const post: Post = {
  id: '51',
  author: 'bob',
  user: user('bob'),
  body: 'A film',
  audience: 'public',
  created: 1000,
  edited: null,
  media,
}
const signal = new AbortController().signal
const enabled = {
  profile_posts: true,
  guest_posts: true,
  public_posts: true,
  post_media: true,
  post_audio: true,
  post_video: true,
}

function reader(username?: string) {
  const ends = endpointsFrom('https://instance.test', null)
  const account = testSession(new InstanceConnection(ends, null, false, !username))
  const token = username ? Secret.of(username + '-token') : null
  const guestGrants = { 'club & hall': Secret.of('grant-one'), den: Secret.of('grant-two') }
  account.api.prefix = 'v1'
  account.api.setToken(token)
  account.api.setGrants(guestGrants)
  account.store.setState(s => ({
    token,
    guestGrants,
    guest: !username,
    me: username ? me(username) : null,
    settings: { ...s.settings, ...enabled, guests_enabled: true },
  }))
  const policy = cell<typeof enabled | null>(enabled)
  // Only the effective policy is stubbed. Requests use this account's actual
  // API client, including its choice of bearer, guest grant and cookie mode.
  Object.assign(socialAccess(account), policy)
  return { account, policy }
}

function serve(next: () => Response | Promise<Response>) {
  const sent: { url: string; init: RequestInit; headers: Headers }[] = []
  own(globalThis.fetch, original => {
    globalThis.fetch = original
  })
  globalThis.fetch = (async (input: string | Request | URL, init: RequestInit = {}) => {
    sent.push({ url: String(input), init, headers: new Headers(init.headers) })
    return next()
  }) as typeof fetch
  return sent
}

const reply = (data = mp4, type = media.mime) =>
  new Response(data, { headers: { 'Content-Type': type } })

test('each account reads its own profile media with a bearer and no browser credentials', async () => {
  const alice = reader('alice').account
  const bob = reader('bob').account
  const sent = serve(() => reply())
  const item: Post = { ...post, audience: 'profile' }
  for (const account of [alice, bob]) {
    const blob = await hostedStream(account, item, signal)
    expect(blob?.type).toBe(media.mime)
    expect(blob?.size).toBe(mp4.length)
  }
  expect(sent.map(s => s.headers.get('authorization'))).toEqual([
    'Bearer alice-token',
    'Bearer bob-token',
  ])
  for (const { url, init, headers } of sent) {
    expect(url).toBe(
      'https://instance.test/api/v1/users/bob/posts/51/media?revision=' + media.revision
    )
    expect(init.method).toBe('GET')
    expect(init.credentials).toBe('omit')
    expect(init.cache).toBe('no-store')
    expect(init.redirect).toBe('error')
    expect(init.referrerPolicy).toBe('no-referrer')
    expect(headers.has('x-guest-grant')).toBe(false)
  }
  const mine: Post = { ...post, audience: 'private' }
  expect(await hostedStream(alice, mine, signal)).toBeNull()
  expect(await hostedStream(bob, mine, signal)).toBeInstanceOf(Blob)
  expect(sent).toHaveLength(3)
})

test('guest and anonymous reads are public only and scope the grant to one server', async () => {
  const { account } = reader()
  const sent = serve(() => reply(png, poster.mime))
  for (const audience of ['profile', 'private', 'contacts'] as const)
    expect(await hostedPoster(account, { ...post, audience }, signal)).toBeNull()
  expect(await hostedPoster(account, post, signal, 'club & hall')).toBeInstanceOf(Blob)
  expect(sent[0].url).toBe(
    'https://instance.test/api/v1/users/bob/posts/51/media?revision=' +
      poster.revision +
      '&server=club+%26+hall'
  )
  expect(sent[0].headers.get('x-guest-grant')).toBe('grant-one')
  expect(sent[0].headers.has('authorization')).toBe(false)
  expect(sent[0].init.credentials).toBe('omit')
  account.store.setState({ guest: false })
  expect((await hostedPoster(account, post, signal))?.type).toBe(poster.mime)
  expect(sent[1].headers.has('x-guest-grant')).toBe(false)
  expect(sent[1].headers.has('authorization')).toBe(false)
  account.api.setToken(Secret.of('stale'))
  expect(await hostedPoster(account, post, signal)).toBeNull()
  expect(sent).toHaveLength(2)
})

test('invalid targets, stale metadata and disabled guest access never start a download', async () => {
  const { account } = reader()
  const sent = serve(() => reply())
  for (const item of [
    { ...post, author: '..', user: user('..') },
    { ...post, id: '1/2' },
    { ...post, user: user('alice') },
    { ...post, media: { ...media, size: 64 * 1024 * 1024 + 1 } },
    { ...post, media: { ...media, mime: 'text/html' } },
    { ...post, media: { ...media, expires_at: 1 } },
  ])
    expect(await hostedStream(account, item, signal)).toBeNull()
  for (const key of ['guest_posts', 'public_posts', 'profile_posts', 'post_media', 'post_video']) {
    account.store.setState(s => ({ settings: { ...s.settings, ...enabled, [key]: false } }))
    expect(await hostedStream(account, post, signal)).toBeNull()
    expect(await hostedPoster(account, post, signal)).toBeNull()
  }
  expect(sent).toHaveLength(0)
})

test('the audio gate is independent of video and a missing account policy denies both', async () => {
  const { account, policy } = reader('alice')
  const mp3 = new Uint8Array(3 * 417)
  for (const offset of [0, 417, 834]) mp3.set([0xff, 0xfb, 0x90, 0], offset)
  const audio: Post = {
    ...post,
    media: {
      ...media,
      kind: 'audio',
      mime: 'audio/mpeg',
      width: 0,
      height: 0,
      size: mp3.length,
      duration_ms: 78,
      poster: undefined,
    },
  }
  const sent = serve(() => reply(mp3, 'audio/mpeg'))
  policy.set(null)
  expect(await hostedStream(account, audio, signal)).toBeNull()
  expect(await hostedStream(account, post, signal)).toBeNull()
  policy.set({ ...enabled, post_audio: false })
  expect(await hostedStream(account, audio, signal)).toBeNull()
  policy.set({ ...enabled, post_video: false })
  expect(await hostedPoster(account, post, signal)).toBeNull()
  expect((await hostedStream(account, audio, signal))?.type).toBe('audio/mpeg')
  expect(sent).toHaveLength(1)
})

test('refusals, partial responses, disguised bytes and wrong sizes never become playable', async () => {
  const { account } = reader('alice')
  const cases = [
    new Response(null, { status: 403 }),
    new Response(null, { status: 302, headers: { location: 'https://elsewhere.test' } }),
    new Response(mp4, { status: 206, headers: { 'Content-Type': media.mime } }),
    reply(mp4, 'text/html'),
    reply(new Uint8Array(mp4.length)),
    reply(mp4.slice(1)),
    reply(new Uint8Array([...mp4, 0])),
  ]
  const total = cases.length
  const sent = serve(() => cases.shift()!)
  for (let i = 0; i < total; i++) expect(await hostedStream(account, post, signal)).toBeNull()
  expect(sent).toHaveLength(total)
  expect(sent.every(s => s.headers.has('authorization'))).toBe(true)
})

test('a split signature is checked and an invalid or oversized stream is cancelled early', async () => {
  const { account } = reader()
  const piece = new Uint8Array(16)
  let chunks = [mp4.subarray(0, 5), mp4.subarray(5), piece, piece, piece]
  let cancelled = false
  serve(
    () =>
      new Response(
        new ReadableStream<Uint8Array>(
          {
            pull(controller) {
              const chunk = chunks.shift()
              if (chunk) controller.enqueue(chunk)
              else controller.close()
            },
            cancel() {
              cancelled = true
            },
          },
          { highWaterMark: 0 }
        ),
        { headers: { 'Content-Type': media.mime } }
      )
  )
  const read = (size: number) =>
    hostedStream(account, { ...post, media: { ...media, size } }, signal)
  expect((await read(mp4.length + 3 * piece.length))?.size).toBe(72)
  expect(cancelled).toBe(false)
  chunks = Array(32).fill(piece)
  expect(await read(32 * piece.length)).toBeNull()
  expect(cancelled).toBe(true)
  expect(chunks.length).toBeGreaterThan(0)
  cancelled = false
  chunks = [mp4, piece, piece, piece, piece]
  expect(await read(mp4.length)).toBeNull()
  expect(cancelled).toBe(true)
  expect(chunks.length).toBeGreaterThan(0)
})

test('revoking a guest grant interrupts a response body already in progress', async () => {
  const { account } = reader()
  const started = Promise.withResolvers<void>()
  let cancelled = false
  const body = new ReadableStream<Uint8Array>({
    start(controller) {
      controller.enqueue(mp4.subarray(0, 5))
    },
    pull() {
      started.resolve()
    },
    cancel() {
      cancelled = true
    },
  })
  const sent = serve(() => new Response(body, { headers: { 'Content-Type': media.mime } }))
  const read = hostedStream(account, post, signal, 'club & hall')
  await started.promise
  account.api.setGrants({})
  account.store.setState({ guestGrants: {} })
  expect(await read).toBeNull()
  expect(sent[0].init.signal?.aborted).toBe(true)
  expect(cancelled).toBe(true)
})

test('poster reads check content, dimensions, revision and the 5 MiB ceiling', async () => {
  const { account } = reader()
  const read = (image = poster) =>
    hostedPoster(account, { ...post, media: { ...media, poster: image } }, signal)
  const cases = [
    reply(new Uint8Array([0, 1]), poster.mime),
    reply(png, poster.mime),
    new Response(png, {
      headers: { 'Content-Type': poster.mime, 'Content-Length': String(5 * 1024 * 1024 + 1) },
    }),
  ]
  const sent = serve(() => cases.shift()!)
  expect(await read({ ...poster, revision: media.revision })).toBeNull()
  expect(await read({ ...poster, expires_at: 1 })).toBeNull()
  expect(await read()).toBeNull()
  expect(await read({ ...poster, width: poster.width + 1 })).toBeNull()
  expect(await read()).toBeNull()
  expect(sent).toHaveLength(3)
})

test('an account, viewer, policy or block change cancels the read and discards a late result', async () => {
  const clock = testClock(1_700_000_000_000)
  const { account, policy } = reader('alice')
  let pending = Promise.withResolvers<Response>()
  const sent = serve(() => pending.promise)
  const request = new AbortController()
  for (const invalidate of [
    () => account.lifetime.endSession(),
    () => policy.set(null),
    () => account.store.setState({ blocked: { bob: true } }),
    () => account.store.setState({ me: me('carol') }),
    () => request.abort(),
  ]) {
    pending = Promise.withResolvers<Response>()
    account.store.setState({ blocked: {}, me: me('alice') })
    policy.set(enabled)
    const read = hostedStream(account, post, request.signal)
    expect(sent.at(-1)?.init.signal?.aborted).toBe(false)
    invalidate()
    expect(sent.at(-1)?.init.signal?.aborted).toBe(true)
    pending.resolve(reply())
    expect(await read).toBeNull()
  }
  pending = Promise.withResolvers<Response>()
  const read = hostedStream(account, post, signal)
  clock.set(media.expires_at * 1000)
  pending.resolve(reply())
  expect(await read).toBeNull()
  expect(sent).toHaveLength(6)
})
