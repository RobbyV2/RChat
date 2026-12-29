import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostReplies, ThreadContent } from '../../components/profile_posts/interaction/replies'
import { ApiError } from '../api'
import { ops, type ProfilePost, type ProfilePostThread } from '../api/gen'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { hostedPost, hostedPosts } from '../profile_posts/hosted'
import { loadThread, publishReply, replyAudiences } from '../profile_posts/replies'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { media, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const stats = {
  replies: 1,
  favourites: 0,
  boosts: 0,
  favourited: false,
  boosted: false,
  bookmarked: false,
}
const post = (id: number, name: string, patch: Partial<ProfilePost> = {}): ProfilePost => ({
  id,
  author: user(name),
  body: 'Post number ' + id,
  audience: 'public',
  created_at: 1000 + id,
  edited_at: null,
  image: null,
  stats,
  ...patch,
})
const example = (): ProfilePostThread => ({
  post: post(4, 'bob', { reply_to: 2, thread_root: 1 }),
  ancestors: [post(1, 'carol'), post(2, 'dan', { reply_to: 1 })],
  replies: [
    post(6, 'carol', { reply_to: 4 }),
    post(5, 'alice', { reply_to: 4, audience: 'profile' }),
  ],
  next_before: null,
})

function fixture(guest = false) {
  const account = testAccount('alice')
  const token = guest ? null : Secret.of('token')
  const auth = {
    guest,
    token,
    me: guest ? null : account.store.getState().me,
    settings: {
      ...account.store.getState().settings,
      profile_posts: true,
      post_media: true,
      post_audio: true,
      post_replies: true,
      post_polls: true,
      polls: true,
      guest_posts: true,
      guests_enabled: true,
    },
  }
  account.store.setState(auth)
  Object.assign(account.store.getInitialState(), auth)
  const access = cell({
    profile_posts: true,
    post_media: true,
    post_audio: true,
    post_replies: true,
    public_posts: true,
    post_polls: true,
  })
  Object.assign(socialAccess(account), access)
  const source = hostedPosts(account, null)
  return { account, source, access }
}

test('guests read a public thread, omit signed-in replies and cannot post', async () => {
  const { account, source } = fixture(true)
  answerOp(account.api, ops.profile_posts_context, args => {
    expect(args.path.id).toBe(4)
    expect(args.query).toEqual({ before: 7, limit: 20 })
    return example()
  })
  const page = await loadThread(account, source, 4, 7, signal)
  expect(page?.ancestors.map(p => p.id)).toEqual(['1', '2'])
  expect(page?.replies.map(p => p.id)).toEqual(['6'])
  expect(page?.post.thread_root).toBe(1)
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PostReplies post={page!.post} source={source} />
      <ThreadContent page={page!} source={source} select={() => {}} changed={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('1 reply')
  expect(html).toContain('Earlier posts')
  expect(html).toContain('Post number 6')
  expect(html).not.toContain('Post number 5')
  expect(html).not.toContain('Post reply')
  expect(html).not.toContain('Record voice message')
  await expect(publishReply(account, source, page!.post, 'No', 'profile', '')).rejects.toThrow()
})

test('voice replies upload only with audio permission and retain the thread, audience and warning', async () => {
  const { account, source, access } = fixture()
  account.api.setToken(account.store.getState().token)
  const parent = hostedPost(post(1, 'bob', { audience: 'profile' }))
  const show = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <ThreadContent
          page={{ post: parent, ancestors: [], replies: [], next: null }}
          source={source}
          select={() => {}}
          changed={() => {}}
        />
      </AccountProvider>
    )
  expect(show()).toContain('aria-label="Record voice message"')
  expect(show()).not.toContain('Add attachment')
  const voice = new File(
    [new Uint8Array([0x1a, 0x45, 0xdf, 0xa3, 0x87, 0x42, 0x82, 0x84]), 'webm'],
    'voice-20260203-040506.webm',
    { type: 'audio/webm' }
  )
  let uploads = 0
  answerOp(account.api, ops.upload_media, args => {
    const file = args.body.get('file')
    expect(file).toBeInstanceOf(File)
    if (file instanceof File) expect(file.type).toBe(voice.type)
    uploads++
    return media({ id: 'voice-upload' })
  })
  answerOp(account.api, ops.profile_posts_create, args => {
    expect(args.body).toEqual({
      body: 'Voice message',
      audience: 'profile',
      reply_to: 1,
      content_warning: 'Spoilers',
      media_upload: 'voice-upload',
    })
    return post(2, 'alice', { reply_to: 1 })
  })
  const send = (file: File) =>
    publishReply(account, source, parent, 'Voice message', 'profile', 'Spoilers', file)
  await expect(send(new File([voice], 'video.webm', { type: 'video/webm' }))).rejects.toThrow()
  await send(voice)
  expect(source.revision.get()).toBe(1)
  access.set(p => ({ ...p, post_audio: false }))
  expect(show()).not.toContain('Record voice message')
  await expect(send(voice)).rejects.toThrow('unavailable')
  expect(uploads).toBe(1)
})

test('replies stay on the publishing account and cannot silently expand the original audience', async () => {
  const { account, source, access } = fixture()
  const original = hostedPost(post(1, 'bob', { audience: 'profile' }))
  expect(replyAudiences(original, true)).toEqual(['profile', 'private'])
  expect(replyAudiences({ ...original, audience: 'private' }, true)).toEqual(['private'])
  expect(replyAudiences({ ...original, audience: 'public' }, false)).not.toContain('public')
  let sent = 0
  answerOp(account.api, ops.profile_posts_create, args => {
    sent++
    expect(args.body).toEqual({
      body: 'Hello',
      audience: 'profile',
      reply_to: 1,
      content_warning: 'Spoilers',
    })
    return post(2, 'alice', { reply_to: 1 })
  })
  await publishReply(account, source, original, ' Hello ', 'profile', ' Spoilers ')
  expect(source.revision.get()).toBe(1)
  await expect(publishReply(account, source, original, 'Oops', 'public', '')).rejects.toThrow(
    'audience'
  )
  await expect(
    publishReply(account, source, { ...original, id: '01' }, 'Oops', 'profile', '')
  ).rejects.toThrow()
  await expect(publishReply(account, source, original, ' ', 'profile', '')).rejects.toThrow()
  await expect(
    publishReply(account, source, original, 'Hi', 'profile', 'a'.repeat(201))
  ).rejects.toThrow()
  await expect(
    publishReply(account, source, original, 'Hi', 'profile', 'two\nlines')
  ).rejects.toThrow('single line')
  access.set(p => ({ ...p, post_replies: false }))
  await expect(publishReply(account, source, original, 'Hi', 'profile', '')).rejects.toThrow()
  expect(sent).toBe(1)
})

test('the reply field describes the text limit and the audience field describes visibility', () => {
  const { account, source } = fixture()
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ThreadContent
        page={{ post: hostedPost(post(1, 'bob')), ancestors: [], replies: [], next: null }}
        source={source}
        select={() => {}}
        changed={() => {}}
      />
    </AccountProvider>
  )
  const count = html.match(/<textarea[^>]*aria-describedby="([^"]+)"/)?.[1]
  const audience = html.match(/<select[^>]*aria-describedby="([^"]+)"/)?.[1]
  expect(count).toBeDefined()
  expect(audience).toBeDefined()
  expect(count).not.toBe(audience)
  expect(html.split(`id="${count}"`)[1]?.split('</p>')[0]).toContain('0 / 500 characters')
  const hint = html.split(`id="${audience}"`)[1]?.split('</form>')[0]
  expect(hint).toContain('h-lh')
  expect(hint).toContain('Signed-in readers of your profile')
  expect(html).toMatch(/<select[^>]*w-full/)
  expect(html).toContain('value="public">Public</option>')
  expect(html).not.toContain('including RSS')
})

test('disconnected ancestors, late blocks, wrong parents, and private replies never appear', async () => {
  const { account, source } = fixture()
  const pending = Promise.withResolvers<ProfilePostThread>()
  answerOp(account.api, ops.profile_posts_context, () => pending.promise)
  const load = loadThread(account, source, 4, null, signal)
  const data = example()
  data.replies.push(
    post(7, 'bob', { reply_to: 2 }),
    post(8, 'bob', { reply_to: 4, audience: 'private' })
  )
  account.store.setState({ blocked: { dan: true, carol: true } })
  pending.resolve(data)
  const page = await load
  expect(page?.ancestors).toEqual([])
  expect(page?.post.reply_to).toBeNull()
  expect(page?.post.thread_root).toBeNull()
  expect(page?.post.parent_unavailable).toBe(true)
  expect(page?.replies.map(p => p.id)).toEqual(['5'])
  account.store.setState({ blocked: { bob: true } })
  expect(await loadThread(account, source, 4, null, signal)).toBeNull()
})

test('the next cursor moves strictly back and paged requests use the selected post id', async () => {
  const { account, source } = fixture()
  const cursors: (number | null)[] = []
  answerOp(account.api, ops.profile_posts_context, args => {
    expect(args.path.id).toBe(4)
    const before = args.query?.before ?? null
    cursors.push(before)
    return { ...example(), next_before: 6 }
  })
  const page = await loadThread(account, source, 4, null, signal)
  expect(page?.next).toBe(6)
  const older = await loadThread(account, source, 4, page!.next, signal)
  expect(older?.replies.map(p => p.id)).toEqual(['5'])
  expect(older?.next).toBeNull()
  expect(cursors).toEqual([null, 6])
})

test('an unavailable discussion clears on refusal and session changes discard late responses', async () => {
  const { account, source } = fixture()
  answerOp(account.api, ops.profile_posts_context, () => {
    throw new ApiError('Not found', 404)
  })
  expect(await loadThread(account, source, 4, null, signal)).toBeNull()
  const pending = Promise.withResolvers<ProfilePostThread>()
  answerOp(account.api, ops.profile_posts_context, () => pending.promise)
  const loading = loadThread(account, source, 4, null, signal)
  account.lifetime.endSession()
  pending.resolve(example())
  expect(await loading).toBeNull()
})

test('thread markup gates sensitive text and media, shows unavailable parents and the acting identity', () => {
  const { account, source } = fixture()
  const poll = {
    options: ['Harbor', 'Station'],
    multiple: false,
    closed: true,
    choices: [],
    counts: [2, 1],
    voters: 3,
    expires_at: 1000,
    results: 'always' as const,
  }
  const page = {
    post: hostedPost(post(3, 'bob', { audience: 'profile', parent_unavailable: true, poll })),
    ancestors: [],
    replies: [
      hostedPost(
        post(4, 'carol', {
          reply_to: 3,
          content_warning: 'Finale spoilers',
          body: 'Secret ending',
          poll: { ...poll, options: ['Hidden option', 'Spoiler'] },
          image: {
            revision: 'a'.repeat(32),
            width: 100,
            height: 100,
            mime: 'image/jpeg',
            expires_at: 2000000000,
          },
        })
      ),
    ],
    next: null,
  }
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ThreadContent page={page} source={source} select={() => {}} changed={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('earlier post is unavailable')
  expect(html).toContain('Finale spoilers')
  expect(html).toContain('Show post')
  expect(html).toContain('Harbor')
  expect(html).not.toContain('Hidden option')
  expect(html).not.toContain('Secret ending')
  expect(html).not.toContain('<img')
  expect(html).toContain('@alice@instance.test')
  expect(html).toContain('Post reply')
  expect(html).not.toContain('Public, including RSS')
})
