import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HostedProfileTabs, PublicPostPage } from '../../components/profile_posts'
import { PeerPostView } from '../../components/profile_posts/peer'
import { PostCard } from '../../components/profile_posts/post'
import { ApiError } from '../api'
import { ops, type ProfilePost } from '../api/gen'
import { AccountProvider } from '../client/react'
import { P2pProvider } from '../client/p2p_react'
import { blank } from '../p2p/contacts'
import { removeP2pDb } from '../p2p/db'
import { keyId, newKeyPair } from '../p2p/keys'
import { PeerProfilePosts } from '../p2p/profile_posts/adapter'
import { hostedPosts } from '../profile_posts/hosted'
import { parseProfilePostPath, profilePostPath } from '../profile_posts/links'
import { postProblem, type Post } from '../profile_posts/model'
import { peerPosts } from '../profile_posts/peer'
import { socialAccess } from '../profile_posts/social_access'
import { cell } from '../place/live'
import { Secret } from '../secret'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { createPeerFixture } from './peer_fixture'
import { Hub, makeNode } from './p2p_net'
import { testAccount } from './test_account'

const signal = new AbortController().signal
const update = (name: string, patch: Partial<ProfilePost> = {}): ProfilePost => ({
  author: user(name),
  id: 7,
  body: 'Hello',
  audience: 'profile',
  created_at: 1,
  edited_at: null,
  image: null,
  ...patch,
})

test('the hosted profile operations are distinct and decode the same post on every read', () => {
  const operations = [
    ops.profile_posts_list,
    ops.profile_posts_get_post,
    ops.profile_posts_following,
    ops.profile_posts_create,
    ops.profile_posts_edit,
    ops.profile_posts_delete_post,
    ops.profile_posts_follow,
    ops.profile_posts_unfollow,
  ]
  expect(operations).not.toContain(undefined)
  expect(new Set(operations).size).toBe(operations.length)
  const post = update('alice')
  const page = { posts: [post], next_before: null }
  expect(ops.profile_posts_list.ok?.parse({ ...page, following: true }).ok).toBe(true)
  expect(ops.profile_posts_get_post.ok?.parse(post).ok).toBe(true)
  expect(ops.profile_posts_following.ok?.parse(page).ok).toBe(true)
  // The server omits image when a post is text-only or its photo has expired.
  const { image: _image, ...textOnly } = post
  const result = ops.profile_posts_get_post.ok!.parse(textOnly)
  expect(result.ok && result.value.image === null).toBe(true)
})

test('hosted links use the author and stable post id, not an active viewer or server', () => {
  const target = { kind: 'hosted', author: 'résumé', id: '7' } as const
  const path = profilePostPath(target)
  expect(path).toBe('/users/r%C3%A9sum%C3%A9/posts/7/')
  expect(parseProfilePostPath(path)).toEqual(target)
  expect(parseProfilePostPath('/@alice@example.org' + path)).toEqual(target)
  expect(parseProfilePostPath('/users/Alice/posts/1')?.author).toBe('alice')
  for (const invalid of [
    '/users/%/posts/1',
    '/users/%2F/posts/1',
    '/users/../posts/1',
    '/users/a/posts/-1',
    '/users/a/posts/01',
    '/users/a/posts/9007199254740992',
    '/p/post/abc/7',
    '/p/#post/abc/7',
  ])
    expect(parseProfilePostPath(invalid)).toBeNull()
})

test('new posts count Unicode code points, require text and keep public sharing opt-in', () => {
  expect(postProblem('  ')).not.toBeNull()
  expect(postProblem('  ' + '🎈'.repeat(500))).toBeNull()
  expect(postProblem('🎈'.repeat(501))).not.toBeNull()
  expect(postProblem('\0')).not.toBeNull()
  expect(postProblem('tabs\tand\nlines')).toBeNull()
  for (const bad of ['\u0001', '\u000b', '\u001f', '\ufffe', '\uffff'])
    expect(postProblem('a' + bad + 'b')).not.toBeNull()
  const account = testAccount('alice')
  const token = Secret.of('profile-publisher-fixture')
  account.api.setToken(token)
  const permitted = {
    profile_posts: true,
    social_feed: true,
    post_follows: true,
    public_posts: true,
    guest_posts: true,
    post_rss: true,
  }
  const initial = account.store.getInitialState()
  const settings = { ...initial.settings, ...permitted, guests_enabled: true }
  account.store.setState({ settings, token, guest: false, signedOut: false, settingsLoaded: true })
  Object.assign(initial, account.store.getState())
  const live = cell<typeof permitted | null>(null)
  Object.assign(socialAccess(account), live)
  const show = (name: string) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <HostedProfileTabs user={user(name)} initial="new" server={null}>
          About
        </HostedProfileTabs>
      </AccountProvider>
    )
  expect(show('alice')).not.toContain('Following')
  expect(show('alice')).not.toContain('New post')
  live.set(permitted)
  const mine = show('alice')
  expect(mine).toContain('Following')
  expect(mine).toContain('New post')
  expect(mine).toContain('@alice@instance.test')
  expect(mine).toContain('value="private" selected=""')
  expect(mine).not.toContain('value="public" selected=""')
  expect(mine).toContain('Public, including RSS')
  expect(mine).toContain('Only me')
  expect(mine).not.toContain('P2P contacts')
  expect(show('bob')).not.toContain('New post')
  expect(show('bob')).not.toContain('Following')
  live.set({ ...permitted, post_follows: false, post_rss: false })
  expect(show('alice')).not.toContain('Following')
  expect(show('alice')).not.toContain('Public, including RSS')
  live.set(null)
  expect(show('alice')).not.toContain('New post')
})

test('a post card shows owner-only actions and never requests a media preview', () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  const show = (author: string) => {
    const post: Post = {
      author,
      user: user(author),
      id: '1',
      created: 1000,
      edited: 2000,
      audience: 'profile',
      body: '![private](https://example.com/image.png) <img src="external">',
    }
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostCard source={source} post={post} open={() => {}} edit={() => {}} />
      </AccountProvider>
    )
  }
  const mine = show('alice')
  expect(mine).toContain('Edit post')
  expect(mine).toContain('Delete post')
  expect(mine).toContain('Edited')
  const other = show('bob')
  expect(other).toContain('Copy post link')
  expect(other).not.toContain('Edit post')
  expect(other).not.toContain('Delete post')
  expect(other).not.toContain('<img')
  expect(other).not.toContain('<a ')
})

test('hosted profile list carries the server context and pages without disclosing private posts', async () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, 'club')
  answerOp(account.api, ops.profile_posts_list, args => {
    expect(args.path.username).toBe('bob')
    expect(args.query).toEqual({ server: 'club', limit: 20, before: 10 })
    return {
      posts: [update('bob'), update('bob', { id: 6, audience: 'private' }), update('other')],
      following: true,
      next_before: 6,
    }
  })
  const page = await source.load({ author: 'bob' }, '10', signal)
  expect(page?.following).toBe(true)
  expect(page?.next).toBe('6')
  expect(page?.items.map(p => p.id)).toEqual(['7'])
  expect(page?.items[0].created).toBe(1000)
  await expect(source.remove(page!.items[0])).rejects.toThrow('author')
  await expect(source.save('late', 'profile', page!.items[0])).rejects.toThrow('author')
})

test('a public permalink offers sign-in without starting or borrowing a session', () => {
  const account = testAccount('visitor', 'https://public.test')
  account.store.setState({ me: null, guest: false, token: null })
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PublicPostPage target={{ kind: 'hosted', author: 'bob', id: '7' }} />
    </AccountProvider>
  )
  expect(html).toContain('Sign in to RChat')
  expect(html).toContain('%2Fusers%2Fbob%2Fposts%2F7%2F')
  expect(html).not.toContain('New post')
  expect(account.store.getState().guest).toBe(false)
  expect(account.store.getState().token).toBeNull()
})

test('signed-out direct links fail closed on audience changes, wrong byline and deletion', async () => {
  const account = testAccount('alice')
  account.store.setState({ me: null, guest: true })
  const source = hostedPosts(account, null)
  const view = { author: 'bob', id: '7' }
  let current: ProfilePost | null = update('bob', { audience: 'public' })
  answerOp(account.api, ops.profile_posts_get_post, args => {
    expect(args.path).toEqual({ username: 'bob', id: 7 })
    if (!current) throw new ApiError('Not found', 404)
    return current
  })
  expect((await source.load(view, null, signal))?.items[0]?.body).toBe('Hello')
  for (current of [
    update('bob'),
    update('eve', { audience: 'public' }),
    update('bob', { audience: 'public', id: 8 }),
    null,
  ])
    expect(await source.load(view, null, signal)).toBeNull()
  expect(await source.load(null, null, signal)).toBeNull()
  await expect(source.save('hello', 'public')).rejects.toThrow()
  await expect(source.follow('bob', true)).rejects.toThrow()
})

test('a block applies to pending feeds, direct reads and follow actions', async () => {
  const account = testAccount('alice')
  const source = hostedPosts(account, null)
  const late = Promise.withResolvers<{ posts: ProfilePost[]; next_before: null }>()
  answerOp(account.api, ops.profile_posts_following, () => late.promise)
  const feed = source.load(null, null, signal)
  account.store.setState({ blocked: { bob: true } })
  late.resolve({ posts: [update('bob'), update('eve')], next_before: null })
  expect((await feed)?.items.map(item => item.author)).toEqual(['eve'])
  expect(await source.load({ author: 'bob', id: '7' }, null, signal)).toBeNull()
  await expect(source.follow('bob', true)).rejects.toThrow('unavailable')
})

test('hosted mutations stay in their opening session and use the original post key', async () => {
  const a = testAccount('alice', 'https://one.test')
  const b = testAccount('alice', 'https://two.test')
  const source = hostedPosts(a, 'club')
  const direct = hostedPosts(a, null)
  const other = hostedPosts(b, null)
  const calls: string[] = []
  answerOp(a.api, ops.profile_posts_create, args => {
    expect(args.body).toEqual({ body: 'Hello', audience: 'private' })
    calls.push('create')
    return update('alice', { audience: 'private' })
  })
  await source.save('  Hello  ', 'private')
  const original = update('alice')
  answerOp(a.api, ops.profile_posts_get_post, () => original)
  const mine = (await source.load({ author: 'alice', id: '7' }, null, signal))!.items[0]
  answerOp(a.api, ops.profile_posts_edit, args => {
    expect(args.body).toEqual({ body: 'Read this', audience: 'public' })
    calls.push('edit/' + args.path.id)
    return original
  })
  await source.save('Read this', 'public', mine)
  answerOp(a.api, ops.profile_posts_delete_post, args => {
    calls.push('delete/' + args.path.id)
    return { ok: true }
  })
  await source.remove(mine)
  expect(direct.revision.get()).toBe(3)
  expect(other.revision.get()).toBe(0)
  for (const on of [true, false]) {
    answerOp(a.api, on ? ops.profile_posts_follow : ops.profile_posts_unfollow, args => {
      expect(args.query).toEqual({ server: 'club' })
      calls.push((on ? 'follow/' : 'unfollow/') + args.path.username)
      return { ok: true }
    })
    await source.follow('bob', on)
  }
  expect(calls).toEqual(['create', 'edit/7', 'delete/7', 'follow/bob', 'unfollow/bob'])
  const late = Promise.withResolvers<ProfilePost>()
  answerOp(a.api, ops.profile_posts_get_post, () => late.promise)
  const pending = source.load({ author: 'alice', id: '7' }, null, signal)
  a.lifetime.endSession()
  late.resolve(original)
  await expect(pending).rejects.toThrow('changed')
  await expect(source.save('Cannot post', 'public')).rejects.toThrow('changed')
  expect(hostedPosts(a, null).revision.get()).toBe(0)
})

test('P2P posts use the current peer key and never offer hosted audiences or send keys in the path', async () => {
  const account = testAccount('hosted')
  const app = createPeerFixture(account, 'hosted')
  const p = await makeNode(new Hub(), 'Travel')
  const peer = new PeerProfilePosts(p)
  const viewer = p.node.ik
  const mutual = { ...blank(keyId(newKeyPair().pk), 1), state: 'mutual' as const }
  const blocked = { ...blank(keyId(newKeyPair().pk), 1), state: 'blocked' as const }
  app.p2p.profilePosts = () => peer
  app.useP2p.setState({
    me: viewer,
    ik: viewer,
    name: 'Travel',
    enabled: true,
    contacts: [mutual, blocked],
  })
  Object.assign(app.useP2p.getInitialState(), app.useP2p.getState())
  try {
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <PeerPostView initial="new" onClose={() => {}} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('Travel')
    expect(html).toContain('P2P contacts')
    expect(html).not.toContain('Public, including RSS')
    expect(html).not.toContain('@hosted')
    const profile = (ik: string) =>
      renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <PeerPostView initial="profile" contact={ik} onClose={() => {}}>
              Contact details
            </PeerPostView>
          </P2pProvider>
        </AccountProvider>
      )
    expect(profile(mutual.ik)).toContain('Posts')
    expect(profile(mutual.ik)).not.toContain('Following')
    expect(profile(blocked.ik)).toBe('Contact details')
    const source = peerPosts(app, peer, viewer)
    expect(await source.load({ author: blocked.ik }, null, signal)).toBeNull()
    await source.save('Private', 'only_me')
    const post = (await source.load({ author: viewer }, null, signal))!.items[0]
    const target = { kind: 'peer', author: viewer, id: post.id } as const
    const path = profilePostPath(target)
    expect(new URL(path, 'https://example.org').pathname).toBe('/p/')
    expect(parseProfilePostPath(path)).toEqual(target)
    await source.save('Edited', 'only_me', post)
    expect((await source.load(target, null, signal))?.items[0].body).toBe('Edited')
    await expect(source.save('No RSS', 'public')).rejects.toThrow('P2P')
    await source.remove(post)
    expect(await source.load(target, null, signal)).toBeNull()
    app.useP2p.setState({ me: null })
    await expect(source.save('stale', 'contacts')).rejects.toThrow('changed')
  } finally {
    peer.stop()
    p.node.stop()
    p.store.close()
    await removeP2pDb(p.db)
  }
})
