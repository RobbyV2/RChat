import { expect, test } from 'bun:test'
import { readFileSync } from 'node:fs'
import { renderToStaticMarkup } from 'react-dom/server'
import { HostedPicker } from '../../components/profile_posts/media_picker'
import { ops } from '../api/gen'
import { AccountProvider } from '../client/react'
import { endpointsFrom, InstanceConnection } from '../instances'
import { cell } from '../place/live'
import { hostedPost, hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import {
  attachmentDetails,
  CAPTIONS_MAX,
  HOSTED_MAX,
  MEDIA_MAX,
  MIB,
  photoLimit,
  photoProblem,
  withPostAttachment,
  type PhotoChange,
} from '../profile_posts/photo'
import { prepareAttachment, uploadPhoto } from '../profile_posts/photo_hosted'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { imageSize } from '../sniff'
import { media, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testAccount, testSession } from './test_account'

const enabled = { profile_posts: true, post_media: true, post_video: true, post_audio: true }
const png = new Uint8Array(
  readFileSync(new URL('../../../../../assets/strip_cases/text.png', import.meta.url))
)
const still = () => new File([png], 'Private location.png', { type: 'image/png' })
const mp4 = (type = 'video/mp4') =>
  new File(['\0\0\0\x18ftypisom\0\0\0\0isommp42'], 'Private movie.mp4', { type })
const webm = (type: string) =>
  new File(
    [new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 0x87, 0x42, 0x82, 0x84]), 'webm'],
    'Walk.webm',
    { type }
  )
function mp3() {
  const bytes = new Uint8Array(3 * 417)
  for (const i of [0, 417, 834]) bytes.set([0xff, 0xfb, 0x90, 0], i)
  return new File([bytes], 'Field notes.mp3', { type: 'audio/mpeg' })
}
const vtt = 'WEBVTT\n\n00:00.000 --> 00:00.075\nBirdsong\n'
const captions = (text: BlobPart) => new File([text], 'Notes.vtt', { type: 'text/vtt' })

function writer() {
  const account = testAccount('alice')
  const token = Secret.of('alice-fixture')
  account.api.setToken(token)
  account.store.setState(s => ({ token, settings: { ...s.settings, ...enabled } }))
  Object.assign(account.store.getInitialState(), account.store.getState())
  const policy = cell<typeof enabled | null>(enabled)
  Object.assign(socialAccess(account), policy)
  const session = account.lifetime.sessionMark()
  const uploads: File[] = []
  answerOp(account.api, ops.upload_media, args => {
    const file = args.body.get('file')
    if (!(file instanceof File)) throw new Error('File missing')
    expect(args.query?.place).toBeNull()
    expect(args.query?.details).toBeUndefined()
    expect(args.signal).toBe(session)
    uploads.push(file)
    return media({ id: 'upload-' + uploads.length })
  })
  const prepare = (value: PhotoChange) => prepareAttachment(account, value, session)
  return { account, policy, session, uploads, prepare }
}

test('the hosted picker offers only enabled types and keeps local files out of markup', () => {
  const { account, policy, uploads } = writer()
  const source = hostedPosts(account, null)
  const show = (value?: PhotoChange, busy = false) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedPicker source={source} value={value} max={MEDIA_MAX} busy={busy} choose={() => {}} />
      </AccountProvider>
    )
  const html = show(mp4())
  expect(show()).toContain('aria-label="Record voice message"')
  expect(html).not.toContain('Record voice message')
  for (const label of ['Add poster', 'Add captions', 'Description (alt text)', 'Remove attachment'])
    expect(html).toContain(label)
  expect(html).toContain('5 MiB')
  expect(html).toContain('64 KiB')
  expect(html).toContain('min-w-0 max-w-full')
  expect(html).toMatch(/<textarea[^>]*min-w-0/)
  expect(html).toContain('flex-wrap')
  expect(html).not.toMatch(/Private movie|<video|<audio|<img|blob:|ogg|quicktime/)
  expect(show(mp3())).toContain('Add captions')
  expect(show(mp3())).not.toContain('Add poster')
  expect(show(still())).not.toContain('Add captions')
  expect(show(still(), true)).toContain('disabled=""')
  policy.set({ ...enabled, post_video: false })
  expect(show()).not.toContain('video/mp4')
  expect(show()).toContain('audio/mp4')
  policy.set({ ...enabled, post_audio: false })
  expect(show()).not.toContain('Record voice message')
  expect(show()).not.toContain('audio/mpeg')
  expect(show()).toContain('video/webm')
  policy.set(null)
  expect(show()).toBe('')
  expect(show(mp4())).toContain('Remove attachment')
  expect(uploads).toHaveLength(0)
})

test('a recording suggests a removable caption without replacing any custom post or reply text', () => {
  const voice = webm('audio/webm')
  const empty = withPostAttachment({ body: '  ' }, voice, true)
  expect(empty.body).toBe('Voice message')
  expect(withPostAttachment(empty, voice)).toBe(empty)
  expect(withPostAttachment(empty, undefined).body).toBe('')
  expect(withPostAttachment(empty, still()).body).toBe('')
  expect(withPostAttachment({ body: '' }, voice).body).toBe('')
  const typed = withPostAttachment({ body: 'My note' }, voice, true)
  expect(typed.body).toBe('My note')
  expect(withPostAttachment(typed, undefined).body).toBe('My note')
})

test('a video, captions and a stripped poster produce only the agreed private upload fields', async () => {
  const { uploads, prepare } = writer()
  const movie = mp4()
  attachmentDetails(movie).set({
    alt: '  Geese by the lake  ',
    poster: still(),
    captions: captions('\ufeff' + vtt.replaceAll('\n', '\r\n')),
  })
  const fields = {
    media_upload: 'upload-1',
    media_alt: 'Geese by the lake',
    poster_upload: 'upload-2',
    media_captions: vtt,
  }
  expect(await prepare(movie)).toEqual(fields)
  expect(uploads.map(f => f.name)).toEqual(['media.mp4', 'photo.png'])
  expect(await uploads[1].text()).not.toContain('SecretCam')
  expect(uploads[1].size).toBeLessThan(png.length)
  expect(await prepare(mp4())).toEqual({ media_upload: 'upload-3' })
  expect(await prepare(undefined)).toEqual({})
  expect(await prepare(null)).toEqual({ remove_image: true })
  expect(uploads).toHaveLength(3)
})

test('the hosted adapter sends media fields on create and only removes attachments on edit', async () => {
  const { account } = writer()
  const source = hostedPosts(account, null)
  const sent: unknown[] = []
  const response = {
    id: 1,
    author: user('alice'),
    body: 'Post',
    image: null,
    audience: 'private' as const,
    created_at: 10,
    edited_at: null,
  }
  answerOp(account.api, ops.profile_posts_create, args => {
    sent.push(args.body)
    return response
  })
  answerOp(account.api, ops.profile_posts_edit, args => {
    sent.push(args.body)
    return response
  })
  const clip = mp3()
  attachmentDetails(clip).set({ alt: 'Brief song', captions: captions(vtt) })
  await source.save('Post', 'private', undefined, clip)
  await source.save('Text', 'private', undefined, null)
  await source.save('Removed', 'private', hostedPost(response), null)
  expect(sent).toEqual([
    {
      body: 'Post',
      audience: 'private',
      media_upload: 'upload-1',
      media_alt: 'Brief song',
      media_captions: vtt,
    },
    { body: 'Text', audience: 'private' },
    { body: 'Removed', audience: 'private', remove_image: true },
  ])
})

test('images retain descriptions and the original image-only API while recordings use media_upload', async () => {
  const { account, uploads, prepare, session } = writer()
  const image = still()
  const alt = '🌍'.repeat(1000)
  attachmentDetails(image).set({ alt })
  expect(await prepare(image)).toEqual({ image_upload: 'upload-1', media_alt: alt })
  expect(await uploadPhoto(account, still(), session)).toBe('upload-2')
  await expect(uploadPhoto(account, mp4(), session)).rejects.toThrow()
  const voice = new File(['\0\0\0\x1cftypM4A \0\0\0\0isommp42M4A '], 'voice.m4a', {
    type: 'audio/mp4',
  })
  for (const file of [voice, mp4('audio/mp4'), webm('video/webm'), webm('audio/webm'), mp3()]) {
    attachmentDetails(file).set({ captions: captions(vtt) })
    expect(await prepare(file)).toEqual({
      media_upload: 'upload-' + uploads.length,
      media_captions: vtt,
    })
    expect(uploads.at(-1)?.type).toBe(file.type)
    expect(uploads.at(-1)?.name).not.toBe(file.name)
  }
})

test('invalid companion files, disguises and unsupported types fail before either upload', async () => {
  const { uploads, prepare } = writer()
  for (const type of [
    'video/mp4',
    'audio/mpeg',
    'audio/webm',
    'video/ogg',
    'audio/ogg',
    'audio/wav',
  ])
    await expect(prepare(new File([png], 'song.mp3', { type }))).rejects.toThrow()
  await expect(prepare(mp4('video/webm'))).rejects.toThrow()
  await expect(prepare(webm('audio/mp4'))).rejects.toThrow()
  await expect(prepare(mp4('video/quicktime'))).rejects.toThrow()
  await expect(
    prepare(new File(['ID3not-an-mp3'], 'song.mp3', { type: 'audio/mpeg' }))
  ).rejects.toThrow()
  const movie = mp4()
  for (const poster of [
    mp4(),
    new File(['<svg/>'], 'cover.png', { type: 'image/png' }),
    Object.defineProperty(still(), 'size', { value: HOSTED_MAX + 1 }),
  ]) {
    attachmentDetails(movie).set({ poster })
    await expect(prepare(movie)).rejects.toThrow()
  }
  for (const file of [mp3(), still()]) {
    attachmentDetails(file).set({ poster: still() })
    await expect(prepare(file)).rejects.toThrow()
  }
  attachmentDetails(movie).set({ alt: '🕊'.repeat(1001) })
  await expect(prepare(movie)).rejects.toThrow('description')
  expect(uploads).toHaveLength(0)
})

test('captions must be ordered plain UTF-8 WebVTT and fit the byte limit', async () => {
  const { uploads, prepare } = writer()
  const audio = mp3()
  for (const text of [
    '',
    'WEBVTT\n',
    'WEBVTT\n\nSTYLE\n::cue {}',
    vtt.replace('Birdsong', '<b>text</b>'),
    vtt.replace('Birdsong', '\0'),
    vtt.replace('00:00.075', '00:00.000'),
    vtt.replace('00:00.075', '00:60.100'),
    vtt.replace('00:00.075', '00:00.075 align:end'),
    vtt.replace('00:00.000', '00:00.050') + '\n00:00.020 --> 00:00.040\nSecond',
    new Uint8Array([0xff, 0xfe]),
    vtt + 'ë'.repeat(CAPTIONS_MAX / 2),
  ]) {
    attachmentDetails(audio).set({ captions: captions(text) })
    await expect(prepare(audio)).rejects.toThrow('WebVTT')
  }
  expect(uploads).toHaveLength(0)
  const full = vtt.replace('Birdsong', 'a'.repeat(CAPTIONS_MAX - vtt.length + 8))
  attachmentDetails(audio).set({ captions: captions(full) })
  expect((await prepare(audio)).media_captions?.length).toBe(CAPTIONS_MAX)
})

test('host, account and file limits cap each type independently, including on the peer path', async () => {
  const { account, uploads, prepare } = writer()
  const max = photoLimit(account.store.getState(), 'hosted')
  const sized = (file: File, size: number) => Object.defineProperty(file, 'size', { value: size })
  for (const [file, limit] of [
    [still(), HOSTED_MAX],
    [mp4(), MEDIA_MAX],
  ] as const) {
    expect(photoProblem(sized(file, limit), 'hosted', 2 * MEDIA_MAX)).toBeNull()
    expect(
      photoProblem(
        sized(new File([file], file.name, { type: file.type }), limit + 1),
        'hosted',
        2 * MEDIA_MAX
      )
    ).not.toBeNull()
  }
  expect(photoProblem(mp3(), 'peer', 25 * MIB)).not.toBeNull()
  await expect(prepare(sized(mp4(), max + 1))).rejects.toThrow()
  const empty = { count: 0, items: [], more: false }
  account.store.setState({
    accountRules: {
      username: 'alice',
      session: account.lifetime.sessionMark(),
      value: {
        rev: 1,
        label: null,
        message: null,
        restricted: ['upload_mib'],
        values: { upload_mib: 1 },
        listed: empty,
        auto_join: empty,
        unenforceable: [],
      },
    },
  })
  expect(photoLimit(account.store.getState(), 'hosted')).toBe(MIB)
  await expect(prepare(sized(mp4(), MIB + 1))).rejects.toThrow()
  const movie = mp4()
  attachmentDetails(movie).set({ poster: sized(still(), MIB + 1) })
  await expect(prepare(movie)).rejects.toThrow()
  account.store.setState(s => ({ settings: { ...s.settings, asset_uploads: false } }))
  await expect(prepare(still())).rejects.toThrow()
  expect(uploads).toHaveLength(0)
})

test('site and account switches can revoke uploads independently, including before a poster', async () => {
  const { account, policy, prepare, uploads } = writer()
  for (const key of ['profile_posts', 'post_media', 'post_video', 'post_audio'] as const) {
    const file = key === 'post_audio' ? mp3() : mp4()
    policy.set({ ...enabled, [key]: false })
    await expect(prepare(file)).rejects.toThrow('unavailable')
    policy.set(enabled)
    account.store.setState(s => ({ settings: { ...s.settings, [key]: false } }))
    await expect(prepare(file)).rejects.toThrow('unavailable')
    account.store.setState(s => ({ settings: { ...s.settings, ...enabled } }))
  }
  policy.set(null)
  await expect(prepare(mp4())).rejects.toThrow()
  expect(await prepare(null)).toEqual({ remove_image: true })
  expect(uploads).toHaveLength(0)
  policy.set(enabled)
  const movie = mp4()
  attachmentDetails(movie).set({ poster: still() })
  let sent = 0
  answerOp(account.api, ops.upload_media, () => {
    sent++
    policy.set(null)
    return media()
  })
  await expect(prepare(movie)).rejects.toThrow('unavailable')
  expect(sent).toBe(1)
})

test('a selected file cannot move between logins or attach after a change to its draft', async () => {
  const { account, session, prepare, uploads } = writer()
  const movie = mp4()
  attachmentDetails(movie).set({ session, alt: 'Original' })
  await expect(writer().prepare(movie)).rejects.toThrow('changed')
  const pending = prepare(movie)
  attachmentDetails(movie).set({ session, alt: 'Replaced' })
  await expect(pending).rejects.toThrow('unavailable')
  expect(uploads).toHaveLength(0)
  answerOp(account.api, ops.upload_media, () => {
    account.lifetime.endSession()
    return media()
  })
  await expect(prepare(movie)).rejects.toThrow('changed')
})

test('a home guest reads a posted image with only the chosen server grant and no tab cookies', async () => {
  const account = testSession(
    new InstanceConnection(endpointsFrom('https://instance.test', null), null, true, true)
  )
  const guestGrants = { club: Secret.of('club-grant'), other: Secret.of('other-grant') }
  account.api.setGrants(guestGrants)
  account.store.setState(s => ({
    guest: true,
    me: null,
    guestGrants,
    settings: {
      ...s.settings,
      ...enabled,
      guests_enabled: true,
      public_posts: true,
      guest_posts: true,
    },
  }))
  const size = imageSize(png)!
  const post: Post = {
    author: 'alice',
    user: user('alice'),
    id: '13',
    audience: 'public',
    body: 'Hello',
    created: 1000,
    edited: null,
    image: {
      mime: 'image/png',
      revision: 'ab'.repeat(16),
      width: size.w,
      height: size.h,
      expires_at: 2_000_000_000,
    },
  }
  const source = hostedPosts(account, 'club')
  const read = () => source.preview(post, new AbortController().signal)
  own(globalThis.fetch, before => {
    globalThis.fetch = before
  })
  let calls = 0
  globalThis.fetch = (async (_input: string | Request | URL, init: RequestInit = {}) => {
    calls++
    const headers = new Headers(init.headers)
    expect(headers.get('x-guest-grant')).toBe('club-grant')
    expect(headers.has('authorization')).toBe(false)
    expect(init.credentials).toBe('omit')
    expect(init.redirect).toBe('error')
    expect(init.cache).toBe('no-store')
    return new Response(png, {
      status: calls === 1 ? 200 : 206,
      headers: { 'content-type': 'image/png' },
    })
  }) as typeof fetch
  expect((await read())?.size).toBe(png.length)
  expect(await read()).toBeNull()
  account.api.setToken(Secret.of('different-account'))
  expect(await read()).toBeNull()
  expect(calls).toBe(2)
})
