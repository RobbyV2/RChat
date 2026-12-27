import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostReactions } from '../../components/profile_posts/interaction/reactions'
import { ops, type FollowingPosts, type ProfilePost } from '../api/gen'
import { AccountProvider } from '../client/react'
import { hostedPost, hostedPosts } from '../profile_posts/hosted'
import { reactToPost, savedPosts } from '../profile_posts/reactions'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const stats = {
  replies: 0,
  favourites: 2,
  boosts: 1,
  favourited: false,
  boosted: false,
  bookmarked: true,
}
const original = (patch: Partial<ProfilePost> = {}): ProfilePost => ({
  author: user('bob'),
  id: 37,
  created_at: 1000,
  edited_at: null,
  audience: 'public',
  body: 'Quiet morning',
  image: null,
  stats,
  ...patch,
})

test('a reaction targets the original post and refreshes only that hosted account', async () => {
  const account = testAccount('alice')
  const selected = hostedPosts(account, 'club')
  const elsewhere = hostedPosts(testAccount('alice', 'https://elsewhere.test'), null)
  const post = hostedPost(original({ boosted_by: user('carol'), boosted_at: 1010 }))
  expect(post.boostedBy?.username).toBe('carol')
  expect(post.boostedAt).toBe(1010000)
  for (const on of [true, false]) {
    const op = on ? ops.profile_posts_put_reaction : ops.profile_posts_delete_reaction
    const calls: string[] = []
    answerOp(account.api, op, args => {
      expect(args.path.id).toBe(37)
      expect(args.signal?.aborted).toBe(false)
      expect('query' in args ? args.query : undefined).toEqual(on ? { server: 'club' } : undefined)
      calls.push(args.path.kind)
      return { ok: true }
    })
    for (const kind of ['boost', 'favourite', 'bookmark'] as const)
      await selected.react!(post, kind, on)
    expect(calls).toEqual(['boost', 'favourite', 'bookmark'])
  }
  expect(selected.revision.get()).toBe(6)
  expect(elsewhere.revision.get()).toBe(0)
})

test('guest, peer, blocked and stale posts cannot add reactions', async () => {
  const account = testAccount('alice')
  const post = hostedPost(original())
  const save = (item = post) => reactToPost(account, null, item, 'bookmark', true, signal)
  for (const id of ['0', '01', '1.5', '-4', '9007199254740992'])
    await expect(save({ ...post, id })).rejects.toThrow('Refresh')
  await expect(save({ ...post, user: undefined })).rejects.toThrow('unavailable')
  await expect(save({ ...post, author: 'alice' })).rejects.toThrow('unavailable')
  await expect(save({ ...post, audience: 'private' })).rejects.toThrow('unavailable')
  await expect(
    reactToPost(account, null, { ...post, audience: 'profile' }, 'boost', true, signal)
  ).rejects.toThrow('public')
  account.store.setState({ blocked: { bob: true } })
  await expect(save()).rejects.toThrow('unavailable')
  answerOp(account.api, ops.profile_posts_delete_reaction, () => ({ ok: true }))
  await reactToPost(account, null, post, 'bookmark', false, signal)
  account.store.setState({ guest: true })
  await expect(save()).rejects.toThrow('Sign in')
  await expect(savedPosts(account, null, 'bookmark', null, signal)).rejects.toThrow('Sign in')
})

test('saved lists recheck the current account, blocks and selection when a request finishes', async () => {
  const account = testAccount('alice')
  const pending = Promise.withResolvers<FollowingPosts>()
  answerOp(account.api, ops.profile_posts_saved, args => {
    expect(args.path.kind).toBe('bookmark')
    expect(args.query).toEqual({ before: 99, limit: 20, server: 'club' })
    return pending.promise
  })
  const page = savedPosts(account, 'club', 'bookmark', '99', signal)
  account.store.setState({ blocked: { carol: true } })
  pending.resolve({
    posts: [
      original(),
      original({ author: user('carol'), id: 12 }),
      original({ author: user('alice'), id: 21, audience: 'private' }),
      original({ id: 24, audience: 'private' }),
      original({ id: 23, stats: { ...stats, bookmarked: false } }),
    ],
    next_before: 88,
  })
  const result = await page
  expect(result.posts.map(p => p.id)).toEqual([37, 21])
  expect(result.next_before).toBe(88)
  await expect(savedPosts(account, null, 'favourite', '11x', signal)).rejects.toThrow('Refresh')
  answerOp(account.api, ops.profile_posts_saved, args => {
    expect(args.path.kind).toBe('favourite')
    return {
      posts: [original(), original({ id: 20, stats: { ...stats, favourited: true } })],
      next_before: null,
    }
  })
  expect((await savedPosts(account, null, 'favourite', null, signal)).posts.map(p => p.id)).toEqual(
    [20]
  )
  const stale = savedPosts(account, null, 'favourite', null, signal)
  account.store.setState({ me: null })
  await expect(stale).rejects.toThrow()
})

test('public readers see totals and a permitted attribution without private state or action buttons', () => {
  const account = testAccount('visitor')
  account.store.setState({ guest: true, me: null })
  const source = hostedPosts(account, null)
  const post = hostedPost(original({ boosted_by: user('carol'), boosted_at: 1010 }))
  const show = () =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostReactions source={source} post={post} />
      </AccountProvider>
    )
  const markup = show()
  expect(markup).toContain('Boosted by')
  expect(markup).toContain('carol')
  expect(markup).toContain('2 favourites')
  expect(markup).toContain('1 boost')
  expect(markup).not.toContain('<button')
  expect(markup.toLowerCase()).not.toContain('bookmark')
  Object.assign(account.store.getInitialState(), { blocked: { carol: true } })
  expect(show()).not.toContain('carol')
})
