import { expect, test } from 'bun:test'
import { ACCEPT, encode, MEDIA_TYPE } from '../api/protobuf'
import { renderToStaticMarkup } from 'react-dom/server'
import { PostCard } from '../../components/profile_posts/post'
import { PostLink, ShareSheet } from '../../components/profile_posts/share'
import { AccountProvider } from '../client/react'
import { cell } from '../place/live'
import { setSharing, sharing, type ShareData, type ShareResult } from '../platform'
import { hostedPosts } from '../profile_posts/hosted'
import type { Post } from '../profile_posts/model'
import { reviewPostShare } from '../profile_posts/share'
import { socialAccess } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { me, user } from './fixtures'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const host = 'https://chat.example.org'
const author = 'résumé'
const link = host + '/users/r%C3%A9sum%C3%A9/posts/7/'
const post: Post = {
  author,
  user: user(author),
  id: '7',
  audience: 'public',
  body: 'No text, @mentions or https://bad.example.org/ in the share',
  created: 1000,
  edited: null,
}
const wire = { author: post.user, id: 7, audience: 'public', body: post.body, created_at: 1 }
const enabled = { profile_posts: true, guest_posts: true, public_posts: true }
const signal = new AbortController().signal

function reader(viewer: string | null = 'alice', origin = host) {
  const account = testAccount('alice', origin)
  const token = viewer ? Secret.of('private-token') : null
  const guestGrants = { club: Secret.of('private-grant') }
  account.api.setToken(token)
  account.api.setGrants(guestGrants)
  account.api.prefix = 'v1'
  account.store.setState(s => ({
    token,
    guestGrants,
    me: viewer ? me(viewer) : null,
    guest: !viewer,
    settingsLoaded: true,
    settings: { ...s.settings, ...enabled, guests_enabled: true },
  }))
  Object.assign(account.store.getInitialState(), account.store.getState())
  const policy = cell<typeof enabled | null>(enabled)
  Object.assign(socialAccess(account), policy)
  const source = hostedPosts(account, 'club')
  const review = (item = post, stop = signal) => reviewPostShare(account, source, item, stop)
  return { account, source, policy, review }
}

function serve(next = (): Response | Promise<Response> => Response.json(wire)) {
  const requests: { url: string; init: RequestInit }[] = []
  own(globalThis.fetch, before => {
    globalThis.fetch = before
  })
  globalThis.fetch = (async (input: string | URL | Request, init: RequestInit = {}) => {
    requests.push({ url: String(input), init })
    return next()
  }) as typeof fetch
  return requests
}

function platform(result: ShareResult | null = 'shared') {
  const native: ShareData[] = []
  const drafts: string[] = []
  const copied: string[] = []
  const before = own(sharing(), setSharing)
  setSharing({
    ...before,
    canShare: () => !!result,
    share: async data => {
      native.push(data)
      return result ?? 'failed'
    },
    openOriginal: url => drafts.push(url),
    copyText: async text => !!copied.push(text),
  })
  return { native, drafts, copied }
}

test('one share control, no prefetch, and direct Copy for covered, private and P2P posts', () => {
  const requests = serve()
  const { account, source, policy } = reader()
  const card = (item: Post) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <PostCard source={source} post={item} open={() => {}} />
      </AccountProvider>
    )
  const html = card(post)
  expect(html.match(/aria-label="Share post"/g)).toHaveLength(1)
  expect(html).not.toContain('mastodon.social')
  expect(html).not.toContain('<a ')
  expect(html).not.toContain(link)
  for (const item of [
    { ...post, sensitive: true },
    { ...post, content_warning: 'Warning' },
    { ...post, audience: 'profile' as const },
    { ...post, audience: 'private' as const },
  ]) {
    expect(card(item)).toContain('Copy post link')
    expect(card(item)).not.toContain('Share post')
  }
  const peer = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PostLink
        source={{ ...source, kind: 'peer' }}
        post={{ ...post, audience: 'contacts' }}
        shown
      />
    </AccountProvider>
  )
  expect(peer).toContain('Copy post link')
  expect(peer).not.toContain('Share post')
  policy.set(null)
  expect(card(post)).toContain('Copy post link')
  expect(requests).toHaveLength(0)
})

test('a member and a guest check the exact post anonymously, then share only its canonical URL', async () => {
  const sent = serve()
  const { native, drafts, copied } = platform()
  for (const viewer of ['alice', null]) {
    const { review } = reader(viewer)
    const share = (await review())!
    expect(share.link).toBe(link)
    const draft = share.draft('https://SOCIAL.example.com/')!
    expect(draft.server).toBe('https://social.example.com')
    expect(drafts.length).toBe(native.length)
    const result = share.native!()
    expect(native.at(-1)).toEqual({ url: link })
    expect(await result).toBe('shared')
    expect(await draft.open()).toBe(true)
    expect(drafts.at(-1)).toBe('https://social.example.com/share?text=' + encodeURIComponent(link))
  }
  expect(sent).toHaveLength(2)
  for (const { url, init } of sent) {
    expect(url).toBe(host + '/api/v1/users/r%C3%A9sum%C3%A9/posts/7')
    expect(init).toMatchObject({
      method: 'GET',
      credentials: 'omit',
      redirect: 'error',
      cache: 'no-store',
      referrerPolicy: 'no-referrer',
    })
    expect(init.headers).toEqual({ Accept: ACCEPT })
    expect(init.body).toBeUndefined()
  }
  expect(copied).toEqual([])
})

test('a binary visitor check enforces the guest post schema and byte budget', async () => {
  const { review } = reader()
  const responses = [wire, { ...wire, id: 8 }, { ...wire, text: 'x'.repeat(128 * 1024) }]
  const sent = serve(
    () => new Response(encode(responses.shift()), { headers: { 'Content-Type': MEDIA_TYPE } })
  )
  expect((await review())?.link).toBe(link)
  expect(await review()).toBeNull()
  expect(await review()).toBeNull()
  expect(sent).toHaveLength(3)
})

test('the dialog keeps Copy available and offers external actions only after confirmation', async () => {
  const sent = serve()
  const { account, review } = reader()
  const show = (share: Awaited<ReturnType<typeof review>>, checking = false) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <ShareSheet
          share={share}
          checking={checking}
          retry={() => {}}
          copy={() => {}}
          close={() => {}}
        />
      </AccountProvider>
    )
  for (const checking of [true, false]) {
    const html = show(null, checking)
    expect(html).toContain('Copy link')
    expect(html).not.toContain('Share via an app')
    expect(html).not.toContain('Mastodon')
    expect(html).not.toContain('Matrix')
    expect(html).not.toContain(link)
  }
  platform(null)
  const fallback = show(await review())
  expect(fallback).toContain('Copy link')
  expect(fallback).toContain('Open draft')
  expect(fallback).not.toContain('Share via an app')
  const { native, drafts } = platform()
  const html = show(await review())
  expect(html).toContain('Share via an app')
  expect(html).toContain('Mastodon or compatible server')
  expect(html).toContain(link)
  expect(html).not.toContain(post.body)
  expect(html).not.toContain('href=')
  expect(html).not.toContain('src=')
  expect(sent).toHaveLength(2)
  expect(native).toEqual([])
  expect(drafts).toEqual([])
})

test('a reviewed draft needs a public HTTPS domain and never discovers or preloads servers', async () => {
  const sent = serve()
  const { drafts } = platform(null)
  const share = (await reader().review())!
  expect(share.native).toBeNull()
  for (const input of [
    '',
    host,
    'localhost',
    'test.local',
    '192.168.1.1',
    '127.1',
    '[::1]',
    '0x7f000001',
    'http://example.org',
    'ftp://example.org',
    'javascript:alert(1)',
    '//example.org',
    'social.example.org:8443',
    'https://name:secret@example.org',
    'example.org@social.example.com',
    'example.org/path',
    'example.org?',
    'example.org#',
    'example.org/..',
    'example.org\\evil.com',
    '%65xample.org',
    '.example.org',
    'example.org.',
    'a..example.org',
    'a\n.example.org',
    'exаmple.org',
    'xn--exmple-4nf.org',
    'co.uk',
  ])
    expect(share.draft(input)).toBeNull()
  expect(share.draft('mastodon.social')?.server).toBe('https://mastodon.social')
  expect(drafts).toEqual([])
  expect(sent).toHaveLength(1)
})

test('no guest check for invalid bylines, ids, audiences, origins or stale readers', async () => {
  const sent = serve()
  const { account, source, review, policy } = reader()
  for (const audience of ['contacts', 'only_me', 'profile', 'private'] as const)
    expect(await review({ ...post, audience })).toBeNull()
  for (const id of ['0', '-1', '01', '1e2', '7?secret', '9007199254740992'])
    expect(await review({ ...post, id })).toBeNull()
  for (const name of ['.', '..', 'a/b', 'a\\b', 'name@elsewhere.com', 'a\u202eb', '\ud800'])
    expect(await review({ ...post, author: name, user: user(name) })).toBeNull()
  expect(await review({ ...post, user: user('someone') })).toBeNull()
  expect(await reviewPostShare(account, { ...source, kind: 'peer' }, post, signal)).toBeNull()
  expect(await reviewPostShare(reader().account, source, post, signal)).toBeNull()
  for (const origin of ['http://example.org', 'https://127.0.0.1', 'https://host.local'])
    expect(await reader('alice', origin).review()).toBeNull()
  const wrong = reader()
  wrong.account.api.setBase('https://other.example.org/api')
  expect(await wrong.review()).toBeNull()
  policy.set({ ...enabled, guest_posts: false })
  expect(await review()).toBeNull()
  policy.set(null)
  expect(await review()).toBeNull()
  const guest = reader(null)
  guest.account.api.setToken(Secret.of('leftover'))
  expect(await guest.review()).toBeNull()
  guest.account.api.setToken(null)
  guest.account.credentialTarget = 'alice'
  expect(await guest.review()).toBeNull()
  const off = reader()
  off.account.store.setState(s => ({ settings: { ...s.settings, guest_posts: false } }))
  expect(await off.review()).toBeNull()
  expect(sent).toHaveLength(0)
})

test('unavailable, malformed, redirected, edited or mismatched guest answers grant nothing', async () => {
  const { review } = reader()
  const redirected = Response.json(wire)
  Object.defineProperty(redirected, 'redirected', { value: true })
  const responses = [
    redirected,
    ...[401, 403, 404, 429, 503].map(status => Response.json(wire, { status })),
    new Response(JSON.stringify(wire), { headers: { 'content-type': 'text/html' } }),
    Response.json({ ...wire, id: 8 }),
    Response.json({ ...wire, author: user('other') }),
    Response.json({ ...wire, audience: 'profile' }),
    Response.json({ ...wire, audience: 'private' }),
    Response.json({ ...wire, edited_at: 2 }),
    Response.json({ ...wire, created_at: 0 }),
    Response.json({ ...wire, sensitive: true }),
    Response.json({ ...wire, content_warning: 'New warning' }),
    Response.json({ ...wire, body: null }),
    Response.json({ ...wire, body: 'x'.repeat(150_000) }),
    Response.json({}),
  ]
  const count = responses.length
  const sent = serve(() => {
    const response = responses.shift()
    if (!response) throw new Error('Offline')
    return response
  })
  for (let i = 0; i <= count; i++) expect(await review()).toBeNull()
  expect(sent).toHaveLength(count + 1)
})

test('a changed session, revoked permission or expired review cannot disclose a link', async () => {
  const clock = testClock()
  const { native, drafts } = platform()
  const pending = Promise.withResolvers<Response>()
  let delayed = true
  const sent = serve(() => (delayed ? pending.promise : Response.json(wire)))
  const first = reader()
  const late = first.review()
  first.account.lifetime.endSession()
  pending.resolve(Response.json(wire))
  expect(await late).toBeNull()
  expect(sent[0].init.signal?.aborted).toBe(true)
  delayed = false

  for (const change of [
    'close',
    'block',
    'streamer',
    'permission',
    'session',
    'switch',
    'timeout',
  ]) {
    const { account, policy, review } = reader()
    const stop = new AbortController()
    const share = (await review(post, stop.signal))!
    const draft = share.draft('mastodon.social')!
    if (change === 'close') stop.abort()
    if (change === 'block') account.store.setState({ blocked: { [author]: true } })
    if (change === 'streamer') account.store.setState({ streamer: true })
    if (change === 'permission') policy.set(null)
    if (change === 'session') account.lifetime.endSession()
    if (change === 'switch') account.mode = 'live'
    if (change === 'timeout') await clock.advance(31_000)
    expect(await share.native!()).toBeNull()
    expect(await draft.open()).toBe(false)
  }
  expect(native).toEqual([])
  expect(drafts).toEqual([])
})

test('cancelling or failing native share never copies or opens anything automatically', async () => {
  serve()
  for (const result of ['cancelled', 'failed'] as const) {
    const { drafts, copied } = platform(result)
    const share = (await reader().review())!
    expect(await share.native!()).toBe(result)
    expect(copied).toEqual([])
    expect(drafts).toEqual([])
  }
})
