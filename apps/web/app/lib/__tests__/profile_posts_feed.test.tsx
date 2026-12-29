import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HomePage } from '../../components/home'
import { P2pHome } from '../../components/p2p/p2p_home'
import { NewsFeed } from '../../components/profile_posts/news'
import { People } from '../../components/profile_posts/people'
import { PostCard } from '../../components/profile_posts/post'
import { ops, type ProfilePost } from '../api/gen'
import { publicFeedCheck } from '../api/public'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { blank } from '../p2p/contacts'
import { removeP2pDb } from '../p2p/db'
import { keyId, newKeyPair } from '../p2p/keys'
import { PeerProfilePosts, type PeerPost } from '../p2p/profile_posts/adapter'
import { publicRss, rssCandidate } from '../profile_posts/channel_rss'
import { roomMessageLink } from '../visit/room_visits'
import { readFeed, type FeedCursor } from '../profile_posts/feed'
import { feedPeople } from '../profile_posts/people'
import { constant, cell } from '../place/live'
import { feedReaders as readersFor, feedRevision, guestReader } from '../profile_posts/readers'
import {
  available,
  defaultSection,
  readTimeline,
  timelineCursor,
  type FeedPermissions,
  type Section,
} from '../profile_posts/timeline'
import { hostedPost } from '../profile_posts/hosted'
import { client } from '../client/client'
import { feedRequest, openFeed } from '../profile_posts/open_feed'
import { own } from './helpers/fixture'
import { ChannelPermBit } from '../types'
import { serverDetail, textChannel, user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { Hub, makeNode } from './p2p_net'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const policy: FeedPermissions = {
  profile_posts: true,
  social_feed: true,
  post_follows: true,
  social_ranking: true,
  chronological: true,
  recommendations: true,
  post_media: true,
  post_video: true,
  post_audio: true,
  post_favorites: true,
  post_notices: true,
  post_bookmarks: true,
  post_search: true,
  public_posts: true,
  guest_posts: true,
  activitypub: false,
  activitypub_receive: false,
}
const feedReaders = (accounts: Parameters<typeof readersFor>[0]) =>
  readersFor(accounts, () => constant(policy))

test('revoking hosted feed access removes the reader and invalidates its outstanding pages', async () => {
  const a = testAccount('alice')
  const access = cell<FeedPermissions | null>(null)
  const live = readersFor([a], () => access)
  expect(live.get()).toHaveLength(0)
  access.set(() => policy)
  const [reader] = live.get()
  expect(reader.current()).toBe(true)
  answerOp(a.api, ops.profile_posts_following, () => {
    access.set(() => null)
    return { posts: [update(1)], next_before: 1 }
  })
  const page = await readFeed([reader], null, signal)
  expect(page.items).toEqual([])
  expect(page.next).toBeNull()
  expect(reader.current()).toBe(false)
  expect(live.get()).toHaveLength(0)
  access.set(() => ({ ...policy, social_feed: false }))
  expect(live.get()).toHaveLength(0)
})
const update = (id: number, created_at = id, author = 'bob'): ProfilePost => ({
  author: user(author),
  id,
  created_at,
  edited_at: id === 1 ? 10000 : null,
  body: 'post ' + id,
  audience: 'profile',
  image: null,
})

test('the feed exposes identity filters and a separate writer, and leaves guests and parked sessions out', () => {
  const first = testAccount('alex', 'https://one.test')
  const second = testAccount('alex', 'https://two.test')
  const guest = testAccount('guest')
  const paused = testAccount('paused')
  guest.store.setState({ guest: true, me: null })
  paused.mode = 'parked'
  const readers = feedReaders([first, second, guest, paused]).get()
  expect(readers).toHaveLength(2)
  first.store.setState(s => ({
    settingsLoaded: true,
    settings: { ...s.settings, profile_posts: true, social_feed: true },
  }))
  Object.assign(first.store.getInitialState(), first.store.getState())
  const home = renderToStaticMarkup(
    <AccountProvider session={first}>
      <HomePage onMenu={() => {}} />
    </AccountProvider>
  )
  expect(home).toContain('News feed')
  expect(home).toContain('New letter')
  const html = renderToStaticMarkup(
    <AccountProvider session={first}>
      <NewsFeed initial={readers[0].key} readers={readers} close={() => {}} />
      <People reader={readers[0]} open={() => {}} />
    </AccountProvider>
  )
  for (const control of [
    'Following',
    'New post',
    'My posts',
    'Current only',
    'All identities',
    'Discover people and manage following',
    'People you follow',
    'Find a local account',
    '@alex@one.test',
    '@alex@two.test',
  ])
    expect(html).toContain(control)
  expect(html.match(/aria-pressed="true"/g)).toHaveLength(1)
  expect(html.match(/>Show updates for</g)).toHaveLength(1)
  expect(html).toContain('aria-label="Show updates for"')
  expect(html).not.toContain('@guest')
  expect(html).not.toContain('@paused')
})

test('one feed bar keeps writing and discovery in reach without repeating the only reader', () => {
  const account = testAccount('alex', 'https://one.test')
  const readers = feedReaders([account]).get()
  const render = (requested?: Section) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <NewsFeed
          readers={readers}
          initial={readers[0].key}
          requested={requested}
          back={() => {}}
          settings={() => {}}
          close={() => {}}
        />
      </AccountProvider>
    )
  const html = render()
  const bar = html.match(/<nav aria-label="Feed actions".*?<\/nav>/)?.[0] ?? ''
  for (const label of ['Back to Home', 'Timeline', 'Discover', 'Write', 'More feed actions'])
    expect(bar).toContain(label)
  expect(bar.match(/<select\b/g)).toHaveLength(1)
  expect(bar).toMatch(/<nav[^>]*@container[^>]*><div[^>]*grow basis-44 max-w-full/)
  expect(bar).toContain('@max-sm:hidden')
  expect(bar).not.toContain('min-w-fit')
  for (const title of ['Following', 'For you', 'Local', 'Media'])
    expect(bar).toContain(`>${title}</option>`)
  expect(bar).not.toContain('Federated')
  expect(html).not.toContain('Show updates for')
  expect(html).not.toContain('@alex@one.test')
  const controls = bar.match(/aria-controls="([^"]+)"/)?.[1]
  expect(controls).toBeDefined()
  expect(bar).toContain('aria-expanded="false"')
  const panel = html.split(`id="${controls}" hidden=""`)[1] ?? ''
  for (const label of [
    'Library',
    'Bookmarks',
    'Favourites',
    'Alerts',
    'My posts',
    'Refresh',
    'Posts and feeds settings',
  ])
    expect(panel).toContain(label)
  expect(panel).toContain('class="action-grid" role="group" aria-label="Library"')
  expect(panel).not.toContain('Manage following')
  expect(render('mine')).not.toContain('aria-label="Write"')
  const composer = render('write')
  expect(composer).toContain('Publish as')
  expect(composer).toContain('@alex@one.test')
  const discover = render('people')
  expect(discover).toContain('Find a local account')
  expect(discover).toContain('Remote follows')
})

test('the ranked timeline preserves the server order and cursor and requires both opt-ins', async () => {
  const account = testAccount('alice')
  const access = cell({ ...policy, chronological: false })
  const live = readersFor([account], () => access)
  const [reader] = live.get()
  expect(defaultSection(reader)).toBe('for_you')
  const post = (id: number) => ({
    ...hostedPost(update(id)),
    audience: 'public' as const,
    recommend: true,
  })
  const page = await readTimeline(reader, 'for_you', '60', signal, async cursor => {
    expect(cursor).toBe(60)
    return {
      items: [post(41), hostedPost(update(42)), { ...post(43), recommend: false }, post(49)],
      next: '40',
    }
  })
  expect(page.items.map(p => p.id)).toEqual(['41', '49'])
  expect(page.next).toBe('40')
  const stale = await readTimeline(reader, 'for_you', page.next, signal, async () => {
    access.set({ ...policy, chronological: false, recommendations: false })
    return { items: [post(31)], next: '30' }
  })
  expect(stale).toEqual({ items: [], next: null })
  expect(defaultSection(live.get()[0])).toBe('following')
  expect(available(live.get()[0], 'for_you')).toBe(false)
  access.set({ ...policy, social_ranking: false })
  expect(available(live.get()[0], 'for_you')).toBe(false)
  for (const bad of ['0', '01', '-1', '1e3', '9007199254740992'])
    expect(() => timelineCursor(bad)).toThrow()
})

test('local, media and saved pages cannot display another person’s private posts', async () => {
  const account = testAccount('alice')
  const [reader] = feedReaders([account]).get()
  const local = { ...hostedPost(update(1)), audience: 'public' as const }
  const other = { ...local, audience: 'private' as const }
  const mine = { ...hostedPost(update(2, 2, 'alice')), audience: 'private' as const }
  const load = async () => ({ items: [other, mine, local], next: '9' })
  expect((await readTimeline(reader, 'bookmarks', null, signal, load)).items).toEqual([mine, local])
  expect((await readTimeline(reader, 'local', null, signal, load)).items).toEqual([local])
  expect((await readTimeline(reader, 'media', null, signal, load)).items).toEqual([])
  account.store.setState({ blocked: { bob: true } })
  expect(await readTimeline(reader, 'local', '9', signal, load)).toEqual({ items: [], next: null })
})

test('the guest feed offers only public timelines and vanishes with guest access', () => {
  const account = testAccount('guest')
  account.mode = 'shown'
  const { store } = account
  store.setState(s => ({
    me: null,
    guest: true,
    feedOpen: true,
    home: true,
    settingsLoaded: true,
    settings: { ...s.settings, ...policy, guests_enabled: true },
  }))
  Object.assign(store.getInitialState(), store.getState())
  const reader = guestReader(account)!
  expect(reader.source.viewer).toBeNull()
  expect(defaultSection(reader)).toBe('local')
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <HomePage onMenu={() => {}} />
    </AccountProvider>
  )
  for (const label of ['Local', 'Media', 'Back to Home']) expect(html).toContain(label)
  for (const label of ['New post', 'New letter', 'For you', 'Following', 'Bookmarks', 'Publish as'])
    expect(html).not.toContain(label)
  store.setState(s => ({ settings: { ...s.settings, guest_posts: false } }))
  expect(reader.current()).toBe(false)
  expect(guestReader(account)).toBeNull()
})

test('a palette selection is scoped to one login and cleared on leaving the feed', () => {
  const a = testAccount('alice')
  const b = testAccount('bob')
  own(client.shown, previous => (client.shown = previous))
  client.shown = () => a
  for (const account of [a, b])
    account.store.setState(s => ({
      home: true,
      feedOpen: true,
      settingsLoaded: true,
      settings: { ...s.settings, profile_posts: true, social_feed: true },
    }))
  openFeed(a, 'bookmarks')
  expect(feedRequest(a).get()?.section).toBe('bookmarks')
  openFeed(b, 'write')
  expect(feedRequest(b).get()).toBeNull()
  a.store.setState({ feedOpen: false })
  expect(feedRequest(a).get()).toBeNull()
})

test('older pages merge skewed publication times without skipping, duplicating or confusing equal IDs', async () => {
  const a = testAccount('sam', 'https://one.test')
  const b = testAccount('sam', 'https://two.test')
  const readers = feedReaders([a, b]).get()
  const expected: string[] = []
  for (const [source, offset] of [
    [a, 0],
    [b, 1],
  ] as const) {
    const items = Array.from({ length: 47 }, (_, i) => update(47 - i, (47 - i) * 2 - offset))
    answerOp(source.api, ops.profile_posts_following, args => {
      const before = args.query?.before ?? Infinity
      const remaining = items.filter(p => p.id < before)
      const posts = remaining.slice(0, 20)
      return { posts, next_before: remaining.length > 20 ? posts.at(-1)!.id : null }
    })
  }
  for (let i = 47; i; i--) expected.push('one.test/' + i, 'two.test/' + i)
  const got: string[] = []
  let cursor: FeedCursor | null = null
  do {
    const page = await readFeed(readers, cursor, signal)
    expect(page.failed).toHaveLength(0)
    expect(page.items.length).toBeGreaterThan(0)
    expect(page.items.length).toBeLessThan(21)
    got.push(...page.items.map(({ reader, post }) => reader.account.conn.host + '/' + post.id))
    cursor = page.next
  } while (cursor && got.length < 105)
  expect(got).toEqual(expected)
  expect(cursor).toBeNull()
})

test('partly consumed pages are rechecked for deleted posts, new publications stay above the cursor', async () => {
  const a = testAccount('alex')
  const b = testAccount('cat')
  const readers = feedReaders([a, b]).get()
  const batch = Array.from({ length: 20 }, (_, i) => update(40 - i, 10))
  answerOp(a.api, ops.profile_posts_following, () => ({ posts: batch, next_before: null }))
  let second = [update(1, 5)]
  answerOp(b.api, ops.profile_posts_following, () => ({ posts: second, next_before: null }))
  const first = await readFeed(readers, null, signal)
  expect(first.items.map(r => r.post.id)).toEqual(batch.map(p => String(p.id)))
  expect(first.next).not.toBeNull()
  second = [update(2, 99)]
  const older = await readFeed(readers, first.next, signal)
  expect(older.items).toEqual([])
  expect(older.next).toBeNull()
})

test('a slow reader cannot retain another reader’s blocked, replaced or signed-out posts', async () => {
  const a = testAccount('alex')
  const b = testAccount('cat')
  const live = feedReaders([a, b])
  const original = live.get()
  const stop = live.subscribe(() => {})
  try {
    const gate = Promise.withResolvers<{ posts: ProfilePost[]; next_before: null }>()
    answerOp(a.api, ops.profile_posts_following, () => ({ posts: [update(9)], next_before: null }))
    answerOp(b.api, ops.profile_posts_following, () => gate.promise)
    const waiting = readFeed(original, null, signal)
    await Promise.resolve()
    a.store.setState({ blocked: { bob: true } })
    expect(live.get()).not.toBe(original)
    gate.resolve({ posts: [update(3)], next_before: null })
    expect((await waiting).items.map(row => row.post.id)).toEqual(['3'])
    a.lifetime.endSession()
    expect(original[0].current()).toBe(false)
    expect(live.get()[0].key).not.toBe(original[0].key)
    b.store.setState({ signedOut: true })
    expect(live.get()).toHaveLength(1)
    expect((await readFeed(original, null, signal)).items).toEqual([])
    a.store.setState({ streamer: true })
    expect(live.get()).toHaveLength(0)
  } finally {
    stop()
  }
})

test('a refusal on one source does not borrow another account, and cancel drops all rows', async () => {
  const a = testAccount('alex')
  const b = testAccount('cat')
  const readers = feedReaders([a, b]).get()
  answerOp(a.api, ops.profile_posts_following, () => {
    throw new Error('no access')
  })
  answerOp(b.api, ops.profile_posts_following, () => ({
    posts: [update(8), { ...update(9), audience: 'private' as const }],
    next_before: null,
  }))
  const page = await readFeed(readers, null, signal)
  expect(page.failed.map(r => r.key)).toEqual([readers[0].key])
  expect(page.items.map(r => r.post.id)).toEqual(['8'])
  expect((await readFeed(readers, null, AbortSignal.abort())).items).toEqual([])
})

test('managing follows uses only the selected account and its own continuation', async () => {
  const a = testAccount('alex')
  const b = testAccount('cat')
  const readers = feedReaders([a, b]).get()
  b.store.setState({ blocked: { eve: true } })
  const revision = feedRevision(readers)
  const old = revision.get()
  answerOp(b.api, ops.profile_posts_followed_accounts, args => {
    expect(args.query?.before).toBe('cursor-b')
    return { accounts: [user('bob'), user('eve'), user('cat')], next_before: 'next-b' }
  })
  const result = await feedPeople(readers[1], '', 'cursor-b', signal)
  expect(result.items.map(p => p.author)).toEqual(['bob'])
  expect(result.next).toBe('next-b')
  answerOp(b.api, ops.search_users, args => {
    expect(args.query?.q).toBe('bo')
    return [user('bob')]
  })
  expect((await feedPeople(readers[1], 'bo', null, signal)).items[0].author).toBe('bob')
  answerOp(b.api, ops.profile_posts_unfollow, args => {
    expect(args.path.username).toBe('bob')
    return { ok: true }
  })
  await readers[1].source.follow('bob', false)
  expect(revision.get()).not.toBe(old)
  expect(readers[0].source.revision.get()).toBe(0)
})

test('a policy change prevents post mutations while preserving the ability to manage follows', async () => {
  const account = testAccount('alex')
  const [reader] = feedReaders([account]).get()
  const source = reader.source
  const person = user('alex')
  const own = {
    id: '7',
    author: 'alex',
    user: person,
    created: 7000,
    edited: null,
    body: 'Already published',
    audience: 'profile' as const,
  }
  account.store.setState({
    accountRules: {
      username: 'alex',
      session: account.lifetime.sessionMark(),
      value: {
        label: 'Limited',
        message: null,
        restricted: ['profile_edits'],
        values: { profile_edits: false },
        unenforceable: [],
        listed: { count: 0, items: [], more: false },
        auto_join: { count: 0, items: [], more: false },
        rev: 2,
      },
    },
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PostCard source={source} post={own} open={() => {}} edit={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('Already published')
  expect(html).not.toContain('Delete post')
  expect(html).not.toContain('Edit post')
  await expect(source.save('Hello', 'profile')).rejects.toThrow('profile')
  await expect(source.save('Hello', 'profile', own)).rejects.toThrow('profile')
  await expect(source.remove(own)).rejects.toThrow('profile')
  answerOp(account.api, ops.profile_posts_unfollow, () => ({ ok: true }))
  await source.follow('bob', false)
  expect(source.revision.get()).toBe(1)
})

test('a peer and its hosting account merge by time while keeping contact searches and cursors separate', async () => {
  const account = testAccount('alex')
  const app = createPeerFixture(account, 'alex')
  const p = await makeNode(new Hub(), 'Travel')
  const peer = new PeerProfilePosts(p)
  const contact = { ...blank(keyId(newKeyPair().pk), 1), name: 'Barry', state: 'mutual' as const }
  const item: PeerPost = {
    author: contact.ik,
    id: 'p1',
    created: 5500,
    edited: null,
    audience: 'contacts',
    body: 'Hi',
  }
  app.p2p.profilePosts = () => peer
  app.useP2p.setState({ enabled: true, account: 'alex', me: p.node.ik, contacts: [contact] })
  Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
  const calls: (string | null)[] = []
  peer.following = async (owner, before = null) => {
    expect(owner).toBe(p.node.ik)
    calls.push(before)
    return before
      ? { items: [{ ...item, id: 'p0', created: 4500 }], next: null }
      : { items: [item], next: 'peer-only' }
  }
  peer.follows = async () => [contact.ik]
  answerOp(account.api, ops.profile_posts_following, args => {
    expect(args.query?.before).toBeNull()
    return { posts: [update(6), update(5)], next_before: null }
  })
  try {
    const home = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <P2pHome onMenu={() => {}} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(home).toContain('News feed')
    expect(home).toContain('My P2P posts')
    const readers = feedReaders([account]).get()
    expect(readers).toHaveLength(2)
    const page = await readFeed(readers, null, signal)
    expect(page.items.map(r => r.post.id)).toEqual(['6', 'p1'])
    const older = await readFeed(readers, page.next, signal)
    expect(older.items.map(r => r.post.id)).toEqual(['5', 'p0'])
    expect(calls).toEqual([null, 'peer-only'])
    expect((await feedPeople(readers[1], '', null, signal)).items).toEqual([{ author: contact.ik }])
    expect((await feedPeople(readers[1], 'Bar', null, signal)).items).toEqual([
      { author: contact.ik },
    ])
    app.useP2p.setState({ contacts: [{ ...contact, state: 'blocked' }] })
    expect((await feedPeople(readers[1], 'Bar', null, signal)).items).toEqual([])
    app.useP2p.setState({ me: null })
    expect(readers[1].current()).toBe(false)
  } finally {
    peer.stop()
    p.node.stop()
    p.store.close()
    await removeP2pDb(p.db)
  }
})

const rss = () =>
  new Response(null, { headers: { 'Content-Type': 'application/rss+xml; charset=utf-8' } })

test('public feed checks never send credentials, follow redirects or accept an arbitrary path', async () => {
  for (const target of [2, { publication: 'pub', channel: 'c' }, { author: 'alex' }]) {
    const request = publicFeedCheck('https://instance.test', target, signal)
    await request.send(async (url, init) => {
      expect(url).toBe(request.url)
      expect(init).toMatchObject({
        method: 'HEAD',
        credentials: 'omit',
        redirect: 'error',
        cache: 'no-store',
        referrerPolicy: 'no-referrer',
        headers: {},
      })
      expect(init?.body).toBeUndefined()
      return rss()
    })
  }
  for (const origin of ['https://a:b@site.test', 'https://site.test/secret', 'file:///tmp/'])
    expect(() => publicFeedCheck(origin, 7, signal)).toThrow()
  for (const channel of ['..', '.', 'bad\nname', ''])
    expect(() =>
      publicFeedCheck('https://site.test', { publication: 'pub', channel }, signal)
    ).toThrow()
  for (const author of ['..', '.', 'bad\nname', 'name/other', 'name@other', ''])
    expect(() => publicFeedCheck('https://site.test', { author }, signal)).toThrow()
})

test('profile RSS checks guest access without relying on a signed-in profile view', async () => {
  const account = testAccount('alex')
  const settings = account.store.getState().settings
  const target = { author: 'résumé' }
  let checks = 0
  const send = async () => {
    checks++
    return rss()
  }
  account.store.setState({ settings: { ...settings, guests_enabled: false } })
  expect(await publicRss(account, target, signal, send)).toBeNull()
  expect(checks).toBe(0)
  account.store.setState({ settings: { ...settings, guests_enabled: true, public_reading: false } })
  expect(await publicRss(account, target, signal, send)).toBe(
    'https://instance.test/api/v1/users/r%C3%A9sum%C3%A9/posts.rss'
  )
  expect(
    await publicRss(account, target, signal, async () => new Response(null, { status: 404 }))
  ).toBeNull()
  const gate = Promise.withResolvers<Response>()
  const pending = publicRss(account, target, signal, () => gate.promise)
  account.store.setState({ blocked: { [target.author]: true } })
  gate.resolve(rss())
  expect(await pending).toBeNull()
  expect(await publicRss(account, target, signal, send)).toBeNull()
  expect(checks).toBe(1)
})

test('channel RSS requires explicit public reading and live guest access, never a key or account prefix', async () => {
  const account = testAccount('alex')
  const c = textChannel(7)
  const store = account.store
  store.setState(s => ({
    settings: { ...s.settings, guests_enabled: true, public_reading: true },
    view: { kind: 'channel', channelId: 7, server: 'public' },
    servers: { public: serverDetail('public', { public_read: true, channels: [c] }) },
  }))
  expect(rssCandidate(store.getState(), 7)).toBe(c)
  let replies = 0
  const send = async (url: string) => {
    replies++
    expect(url).toBe(account.shareOrigin + '/api/v1/channels/7/messages.rss')
    return rss()
  }
  expect(await publicRss(account, 7, signal, send)).toBe(
    'https://instance.test/api/v1/channels/7/messages.rss'
  )
  for (const bad of [
    { ...c, restrict_view: true },
    { ...c, sensitive: true },
    { ...c, kind: 'forum' as const },
    { ...c, kind: 'voice' as const },
  ]) {
    store.setState({
      servers: { public: serverDetail('public', { public_read: true, channels: [bad] }) },
    })
    expect(await publicRss(account, 7, signal, send)).toBeNull()
  }
  store.setState({
    servers: { public: serverDetail('public', { public_read: null, channels: [c] }) },
  })
  expect(await publicRss(account, 7, signal, send)).toBeNull()
  expect(replies).toBe(1)
  store.setState({
    servers: { public: serverDetail('public', { public_read: true, channels: [c] }) },
  })
  for (const status of [302, 401, 403, 404, 429]) {
    expect(
      await publicRss(
        account,
        7,
        signal,
        async () =>
          new Response(null, {
            status,
            headers: { 'Content-Type': 'application/rss+xml' },
          })
      )
    ).toBeNull()
  }
  const late = Promise.withResolvers<Response>()
  const pending = publicRss(account, 7, signal, () => late.promise)
  store.setState({ view: null })
  late.resolve(rss())
  expect(await pending).toBeNull()
})

test('a late public RSS response cannot follow an account into the background or a new session', async () => {
  const account = testAccount('alex')
  account.store.setState(s => ({
    settings: { ...s.settings, guests_enabled: true, public_reading: true },
    view: { kind: 'channel', channelId: 7, server: 'public' },
    servers: {
      public: serverDetail('public', { public_read: true, channels: [textChannel(7)] }),
    },
  }))
  for (const change of ['switch', 'session', 'unmount']) {
    const stop = new AbortController()
    const late = Promise.withResolvers<Response>()
    let requested = false
    const pending = publicRss(account, 7, stop.signal, () => {
      requested = true
      return late.promise
    })
    expect(requested).toBe(true)
    if (change === 'switch') account.mode = 'live'
    else if (change === 'session') account.lifetime.endSession()
    else stop.abort()
    late.resolve(rss())
    expect(await pending).toBeNull()
    account.mode = 'shown'
  }
})

test('visitor RSS stays on the open public bridge channel, with no sensitive, live-only or stale copies', async () => {
  const account = testAccount('visitor')
  const channel = {
    id: 'general ?#',
    name: 'Chat',
    topic: '',
    kind: 'text',
    sensitive: false,
    my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
  }
  const target = { publication: 'published', channel }
  const open = { id: target.publication, ch: channel.id, want: null }
  account.store.setState(s => ({
    settings: {
      ...s.settings,
      public_reading: true,
      guests_enabled: true,
      p2p: true,
      widget_bridge: true,
    },
  }))
  account.rooms.useRooms.setState({ open })
  const requested: string[] = []
  const send = async (url: string) => {
    requested.push(url)
    return rss()
  }
  const path = '/rooms/published/channels/general%20%3F%23/messages.rss'
  expect(await publicRss(account, target, signal, send)).toBe(
    account.shareOrigin + '/api/v1' + path
  )
  for (const denied of [
    { ...channel, kind: 'voice' },
    { ...channel, sensitive: true },
    { ...channel, my_perms: ChannelPermBit.ViewChannels },
    { ...channel, id: '..' },
    { ...channel, id: 'other' },
  ])
    expect(await publicRss(account, { ...target, channel: denied }, signal, send)).toBeNull()
  expect(requested).toEqual([account.shareOrigin + '/api/v1' + path])
  const late = Promise.withResolvers<Response>()
  const pending = publicRss(account, target, signal, () => late.promise)
  account.rooms.leave()
  account.rooms.useRooms.setState({ open: { ...open } })
  late.resolve(rss())
  expect(await pending).toBeNull()
  expect(
    await publicRss(
      account,
      target,
      signal,
      async () => new Response(null, { headers: { 'Content-Type': 'text/html' } })
    )
  ).toBeNull()
})

test('visitor article anchors decode once and bind to the publication and channel', () => {
  const path = '/@alex@site.test/room/bulletin/general%20news/'
  expect(roomMessageLink('bulletin', path, '#message-event%2F42%2Babc')).toEqual({
    channel: 'general news',
    id: 'event/42+abc',
  })
  expect(roomMessageLink('bulletin', path, '#message-%252F')?.id).toBe('%2F')
  expect(roomMessageLink('other', path, '#message-id')).toBeNull()
  for (const hash of ['#message-', '#message-%', '#message-%00', '#other'])
    expect(roomMessageLink('bulletin', path, hash)).toBeNull()
})
