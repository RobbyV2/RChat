import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostSearch, PostTags } from '../../components/profile_posts/interaction/tags'
import { ops, type ProfilePost } from '../api/gen'
import { AccountProvider } from '../client/react'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import { socialAccess, type SocialPolicy } from '../profile_posts/social_access'
import {
  followTag,
  hashtag,
  listTags,
  postReferences,
  searchPosts,
  tagPosts,
} from '../profile_posts/tags'
import { Secret } from '../secret'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const post: Post = {
  id: '23',
  author: 'robin',
  user: user('robin'),
  body: 'Hello @bob, #Café',
  audience: 'public',
  created: 1000,
  edited: null,
}

test('references stay absent when the server omitted them, with limits and safe route segments', () => {
  expect(postReferences(post)).toEqual({ tags: [], mentions: [] })
  expect(hashtag('#CAFE\u0301')).toBe('café')
  expect(hashtag('写真_42')).toBe('写真_42')
  for (const name of ['#', '/', 'x/y', '..', 'two words', '#@', '_', 'a'.repeat(65)])
    expect(hashtag(name)).toBeNull()
  const refs = postReferences({
    ...post,
    tags: ['CAFÉ', 'cafe\u0301', 'bad?', ...Array.from({ length: 50 }, (_, i) => 'tag' + i)],
    mentions: ['a@elsewhere', 'bob', 'Bob', 'a/b', '.', '..', 'rita ray'],
  })
  expect(refs.tags).toHaveLength(20)
  expect(refs.tags.slice(0, 2)).toEqual(['café', 'tag0'])
  expect(refs.mentions).toEqual(['bob', 'rita ray'])
})

test('tag and mention buttons are named, defer profile resolution and obey current access', () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  const initial = account.store.getInitialState()
  Object.assign(initial, { token: Secret.of('tag-reader'), blocked: { eve: true } })
  const policy = {
    profile_posts: true,
    post_tags: true,
    post_search: true,
    social_feed: true,
    post_follows: true,
  } as SocialPolicy
  socialAccess(account).initial = () => policy
  const render = (item: Post, peer = false) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostTags source={peer ? { ...source, kind: 'peer' } : source} post={item} />
      </AccountProvider>
    )
  const item = { ...post, tags: ['café'], mentions: ['bob', 'eve'] }
  const html = render(item)
  expect(html).toContain('View public posts tagged')
  expect(html).toContain('Open profile for')
  expect(html).toContain('bob')
  expect(html).not.toContain('eve')
  expect(html).not.toContain('href=')
  expect(html).not.toContain('Hello')
  expect(html.match(/aria-haspopup="dialog"/g)).toHaveLength(2)
  expect(render(item, true)).toBe('')
  expect(render(post)).toBe('')
  const search = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PostSearch source={source} />
    </AccountProvider>
  )
  expect(search).toContain('Search public posts or #hashtags')
  expect(search).toContain('Your tags')
  expect(search).toContain('Followed posts')
  expect(search).not.toContain('>Back</button>')
  policy.post_search = false
  expect(render(item)).not.toContain('café')
  policy.post_tags = false
  expect(render(item)).toBe('')
  policy.post_search = true
  const textOnly = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PostSearch source={source} />
    </AccountProvider>
  )
  expect(textOnly).toContain('Search public posts')
  expect(textOnly).not.toContain('hashtags')
  expect(textOnly).not.toContain('Your tags')
})

const result = (id: number, name: string, audience: ProfilePost['audience']): ProfilePost => ({
  id,
  author: user(name),
  body: '#trees',
  created_at: 42,
  edited_at: null,
  image: null,
  audience,
})

test('a late search page cannot show blocked, private or signed-in posts', async () => {
  const account = testAccount('alice')
  const wait = Promise.withResolvers<void>()
  answerOp(account.api, ops.profile_posts_search, async args => {
    expect(args.query).toEqual({ q: '#trees', before: 30, limit: 20 })
    await wait.promise
    return {
      posts: [
        result(29, 'bob', 'public'),
        result(28, 'alice', 'private'),
        result(27, 'eve', 'profile'),
        result(26, 'carol', 'public'),
      ],
      next_before: 26,
    }
  })
  const pending = searchPosts(account, '  #trees ', '30', signal)
  account.store.setState({ blocked: { bob: true } })
  wait.resolve()
  const page = await pending
  expect(page.items.map(p => p.author)).toEqual(['carol'])
  expect(page.items[0].created).toBe(42_000)
  expect(page.next).toBe('26')
  await expect(searchPosts(account, 'trees', '1x', signal)).rejects.toThrow('Refresh')
  await expect(searchPosts(account, ' ', null, signal)).rejects.toThrow('Enter')
})

test('tag subscriptions and posts are scoped to a single session and reject malformed names', async () => {
  const account = testAccount('alice')
  answerOp(account.api, ops.profile_posts_follow_tag, args => {
    expect(args.path.tag).toBe('café')
    return { ok: true }
  })
  await followTag(account, '#CAFÉ', true)
  answerOp(account.api, ops.profile_posts_tags, args => {
    expect(args.query).toEqual({ q: 'caf', followed: true, before: 'older', limit: 20 })
    return {
      tags: [
        { name: 'café', following: true },
        { name: 'coffee', following: true },
        { name: 'cafe', following: false },
      ],
      next_before: 'last',
    }
  })
  expect(await listTags(account, '#CAF', true, 'older', signal)).toEqual({
    items: [{ name: 'café', following: true }],
    next: 'last',
  })
  answerOp(account.api, ops.profile_posts_unfollow_tag, args => {
    expect(args.path.tag).toBe('café')
    return { ok: true }
  })
  await followTag(account, 'café', false)
  await expect(followTag(account, 'a/b', true)).rejects.toThrow('hashtag')
  answerOp(account.api, ops.profile_posts_search, args => {
    expect(args.query).toEqual({ followed: true, before: null, limit: 20 })
    return { posts: [result(8, 'bob', 'public')], next_before: null }
  })
  const pending = tagPosts(account, null, null, signal)
  account.lifetime.endSession()
  await expect(pending).rejects.toThrow()
  account.store.setState({ me: null, guest: true })
  await expect(followTag(account, 'café', true)).rejects.toThrow('signed-in')
  await expect(listTags(account, '', true, null, signal)).rejects.toThrow('signed-in')
})
