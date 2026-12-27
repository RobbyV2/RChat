import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { RemotePost, RemotePosts } from '../../components/profile_posts/interaction/remote'
import { ApiError } from '../api'
import { ops, type RemoteProfilePosts } from '../api/gen'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { feedReaders } from '../profile_posts/readers'
import {
  followRemote,
  latestRemote,
  remoteAddress,
  remoteFollowing,
  remotePosts,
  unfollowRemote,
} from '../profile_posts/remote'
import type { FeedPermissions } from '../profile_posts/timeline'
import { answerOp } from './helpers/api_stub'
import { testAccount } from './test_account'

const address = { host: 'other.test:8443', username: 'alice' }
const signal = new AbortController().signal
const post = {
  id: 9,
  body: '<img src="https://other.test/raw">',
  created_at: 10,
  edited_at: null,
  content_warning: null,
  sensitive: false,
}
const page: RemoteProfilePosts = {
  ...address,
  account: 'a'.repeat(32),
  display_name: 'Alice',
  can_follow: true,
  following: true,
  posts: [post],
  next_before: null,
}

function setup() {
  const account = testAccount('alice', 'https://home.test')
  Object.assign(account.store.getState(), {
    instance: { host: 'home.test', fed: { majors: [1], features: ['profiles'] } },
    settings: { ...account.store.getState().settings, fed: true, fed_profiles: true },
  })
  const policy = cell<FeedPermissions | null>({
    profile_posts: true,
    social_feed: true,
    post_follows: true,
  } as FeedPermissions)
  const [reader] = feedReaders([account], () => policy).get()
  return { account, reader, policy }
}

test('an address keeps its instance and cannot be a URL, local alias or hidden handle', () => {
  const { account } = setup()
  expect(remoteAddress(account, ' @Alice@Other.TEST:8443 ')).toEqual(address)
  for (const name of [
    'alice',
    'alice@home.test:443',
    'alice@127.0.0.1',
    'alice@localhost',
    'alice@other.test/path',
    'alice@other.test#details',
    'alice@https://other.test',
    'alice@another@other.test',
    'alice\u202e@other.test',
    '..@other.test',
    'alice/trick@other.test',
  ])
    expect(remoteAddress(account, name)).toBeNull()
})

test('only signed-in hosted readers can open pages and late answers are discarded', async () => {
  for (const change of ['none', 'logout', 'block', 'policy', 'site', 'abort', 'guest']) {
    const { account, reader, policy } = setup()
    const request = new AbortController()
    const wait = Promise.withResolvers<void>()
    const calls: unknown[] = []
    answerOp(account.api, ops.profile_posts_remote_read, async args => {
      calls.push([args.path, args.query])
      await wait.promise
      return page
    })
    const result = remotePosts(reader, address, 10, request.signal)
    if (change === 'logout') account.lifetime.endSession()
    if (change === 'block') account.store.setState({ blocked: { 'alice@other.test:8443': true } })
    if (change === 'policy') policy.set(() => null)
    if (change === 'site')
      account.store.setState(s => ({ settings: { ...s.settings, fed_profiles: false } }))
    if (change === 'abort') request.abort()
    if (change === 'guest') account.store.setState({ me: null, guest: true })
    wait.resolve()
    expect(await result).toEqual(change === 'none' ? page : null)
    expect(calls).toEqual([[address, { before: 10, limit: 20 }]])
    if (change === 'guest')
      expect(
        renderToStaticMarkup(
          <AccountProvider session={account}>
            <RemotePosts source={reader.source} close={() => {}} />
          </AccountProvider>
        )
      ).toBe('')
  }
})

test('a refusal, a mismatched response, and nonadvancing pages never produce posts', async () => {
  const { account, reader } = setup()
  for (const patch of [
    { username: 'bob' },
    { host: 'home.test' },
    { account: '' },
    { posts: [post, post] },
    { next_before: 12 },
  ]) {
    answerOp(account.api, ops.profile_posts_remote_read, () => ({ ...page, ...patch }))
    expect(await remotePosts(reader, address, 10, signal)).toBeNull()
  }
  answerOp(account.api, ops.profile_posts_remote_read, () => {
    throw new ApiError('Unavailable', 404)
  })
  expect(await remotePosts(reader, address, null, signal)).toBeNull()
})

test('follow confirms the selected account and never sends arbitrary post fields', async () => {
  const { account, reader } = setup()
  const calls: unknown[] = []
  answerOp(account.api, ops.profile_posts_remote_follow, args => {
    calls.push([args.path, args.body])
    return { ok: true }
  })
  expect(await followRemote(reader, { ...page, following: false })).toBe(true)
  await expect(followRemote(reader, { ...page, can_follow: false })).rejects.toThrow()
  expect(calls).toEqual([[address, { account: page.account }]])
})

test('disabling remote reads still permits local list management and unfollow', async () => {
  const { account, reader } = setup()
  account.store.setState(s => ({ settings: { ...s.settings, fed: false } }))
  let requests = 0
  answerOp(account.api, ops.profile_posts_remote_following, () => {
    requests++
    return { accounts: [address] }
  })
  expect(await remotePosts(reader, address, null, signal)).toBeNull()
  expect(await remoteFollowing(reader, signal)).toEqual([address])
  expect(requests).toBe(1)
  answerOp(account.api, ops.profile_posts_remote_unfollow, args => {
    expect(args.path).toEqual(address)
    return { ok: true }
  })
  expect(await unfollowRemote(reader, page)).toBe(true)
})

test('updates are bounded, ordered, and exclude inactive subscriptions even with identical ids', async () => {
  const { account, reader } = setup()
  let calls = 0
  answerOp(account.api, ops.profile_posts_remote_read, args => {
    calls++
    const n = Number(args.path.username.slice(1))
    return {
      ...page,
      ...args.path,
      posts: [{ ...post, created_at: 10 + n }],
      following: n !== 1,
      can_follow: n !== 2,
    }
  })
  const group = Array.from({ length: 12 }, (_, i) => ({ ...address, username: 'p' + i }))
  const result = await latestRemote(reader, group, signal)
  expect(calls).toBe(4)
  expect(result?.items.map(entry => entry.page.username)).toEqual(['p3', 'p0'])
  expect(result?.missing).toBe(2)
})

test('remote text stays escaped, identified by host, and hidden behind either content gate', () => {
  const { account } = setup()
  const render = (over: Partial<(typeof page.posts)[number]>) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <RemotePost author={address} post={{ ...post, ...over }} />
      </AccountProvider>
    )
  const plain = render({})
  expect(plain).toContain('alice@other.test:8443')
  expect(plain).toContain('&lt;img')
  expect(plain).not.toContain('<img')
  for (const gate of [{ sensitive: true }, { content_warning: 'Plot details' }]) {
    const covered = render(gate)
    expect(covered).toContain('Show post')
    expect(covered).toContain('aria-expanded="false"')
    expect(covered).not.toContain('other.test/raw')
  }
})
