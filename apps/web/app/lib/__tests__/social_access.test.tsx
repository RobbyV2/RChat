import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ops as generated } from '../api/gen'
import { op, type Op } from '../api/ops'
import { AccountProvider } from '../client/react'
import type { AccountSession } from '../client/session'
import { endpointsFrom } from '../instances'
import { feedReaders } from '../profile_posts/readers'
import {
  refreshSocialAccess,
  socialAccess,
  useSocialAccess,
  type SocialPolicy,
} from '../profile_posts/social_access'
import { Secret } from '../secret'
import { drain, me } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

const site = {
  guest_posts: true,
  public_posts: true,
  post_media: true,
  post_video: true,
  post_audio: true,
  post_rss: true,
  post_follows: true,
  post_replies: true,
  post_boosts: true,
  post_favorites: true,
  post_tags: true,
  post_search: true,
  post_polls: true,
  post_notices: true,
  post_bookmarks: true,
  social_feed: true,
  social_ranking: true,
  recommendations: true,
  activitypub: false,
}
const preferences = {
  ...site,
  recommend_posts: false,
  activitypub_publish: false,
  activitypub_receive: false,
  chronological: true,
}
const policy = (over: Partial<SocialPolicy> = {}): SocialPolicy => ({
  ...preferences,
  profile_posts: true,
  preferences,
  allowed: preferences,
  ...over,
})

type Read = Op<never, never, never, SocialPolicy, false>
const ops: typeof generated & { social_policy?: Read } = generated

// Use the generated operation when available. Before generation, only this
// test's answerOp needs an operation identity, with no endpoint or transport.
function operation(): Read {
  if (ops.social_policy) return ops.social_policy
  const stub: Read = op({ method: 'GET', path: '', ok: null, paged: false })
  Object.assign(ops, { social_policy: stub })
  return own(stub, () => Reflect.deleteProperty(ops, 'social_policy'))
}

function login(account: AccountSession, name = 'alex') {
  const token = Secret.of(name + '-fixture')
  account.api.setToken(token)
  account.store.setState(s => ({
    me: me(name),
    token,
    signedOut: false,
    guest: false,
    settingsLoaded: true,
    settings: { ...s.settings, ...site, profile_posts: true, guests_enabled: true },
  }))
  Object.assign(account.store.getInitialState(), account.store.getState())
}

function reader(origin?: string) {
  const account = testAccount('alex', origin)
  login(account)
  const requests: { signal: AbortSignal; reply: PromiseWithResolvers<SocialPolicy> }[] = []
  answerOp(account.api, operation(), args => {
    const reply = Promise.withResolvers<SocialPolicy>()
    requests.push({ signal: args.signal!, reply })
    return reply.promise
  })
  const source = socialAccess(account)
  const watch = (changed = () => {}) => own(source.subscribe(changed), stop => stop())
  return { account, source, requests, watch }
}

test('only the generated GET can load a policy, with no fallback when it is missing', async () => {
  const account = testAccount('alex')
  login(account)
  const sent: string[] = []
  account.api.send = async (method, path) => {
    sent.push(method + ' ' + path)
    return Response.json(policy())
  }
  const source = socialAccess(account)
  own(
    source.subscribe(() => {}),
    stop => stop()
  )
  await drain()
  expect(sent).toEqual(ops.social_policy ? ['GET ' + ops.social_policy.path] : [])
  expect(source.get()).toEqual(ops.social_policy ? policy() : null)
})

test('all posts and feed scopes share one read until the last subscriber leaves', async () => {
  const { account, source, requests, watch } = reader()
  expect(socialAccess(account)).toBe(source)
  expect(source.get()).toBeNull()
  refreshSocialAccess(account)
  await drain()
  expect(requests).toHaveLength(0)
  const updates: (SocialPolicy | null)[] = []
  watch(() => void updates.push(source.get()))
  const stops = Array.from({ length: 50 }, () => source.subscribe(() => {}))
  await drain()
  expect(requests).toHaveLength(1)
  requests[0].reply.resolve(policy())
  await drain()
  const loaded = source.get()
  expect(loaded?.post_media).toBe(true)
  account.store.setState({ me: me('alex'), blocked: { robin: true } })
  stops.forEach(stop => stop())
  await drain()
  expect(requests).toHaveLength(1)
  expect(source.get()).toBe(loaded)
  expect(updates).toEqual([loaded])
  refreshSocialAccess(account)
  expect(source.get()).toBeNull()
  expect(updates).toEqual([loaded, null])
  await drain()
  expect(requests).toHaveLength(2)
})

test('unmount cancels a read and a late answer cannot repopulate a remounted view', async () => {
  const { source, requests, watch } = reader()
  const stop = source.subscribe(() => {})
  await drain()
  stop()
  expect(requests[0].signal.aborted).toBe(true)
  watch()
  await drain()
  requests[0].reply.resolve(policy())
  await drain()
  expect(source.get()).toBeNull()
  requests[1].reply.resolve(policy({ social_feed: false }))
  await drain()
  expect(source.get()?.social_feed).toBe(false)
})

test('the hook follows its AccountProvider even for identical names on different sites', async () => {
  const one = reader('https://one.test')
  const two = reader('https://two.test')
  one.watch()
  two.watch()
  await drain()
  one.requests[0].reply.resolve(policy())
  two.requests[0].reply.resolve(policy({ post_replies: false }))
  await drain()
  function Access() {
    const p = useSocialAccess()
    return p ? (p.post_replies ? 'reply' : 'read') : 'unavailable'
  }
  const show = (account: AccountSession) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Access />
      </AccountProvider>
    )
  expect(show(two.account)).toBe('read')
  expect(show(one.account)).toBe('reply')
  one.account.store.setState({ guest: true })
  expect(show(one.account)).toBe('unavailable')
  expect(show(two.account)).toBe('read')
  expect(two.requests).toHaveLength(1)
})

test('guests, pending or expired logins and inactive sessions never request a policy', async () => {
  const { account, source, requests, watch } = reader()
  const { store } = account
  store.setState({ guest: true })
  watch()
  for (const patch of [
    { guest: false, signedOut: true },
    { signedOut: false, authExpired: true },
    { authExpired: false, policyPending: true },
    { policyPending: false, streamer: true },
    { streamer: false, token: null },
    { token: Secret.of('fixture'), me: null },
  ]) {
    refreshSocialAccess(account)
    await drain()
    store.setState(patch)
    expect(source.get()).toBeNull()
  }
  account.mode = 'parked'
  login(account)
  await drain()
  account.mode = 'shown'
  account.api.setToken(null)
  refreshSocialAccess(account)
  await drain()
  expect(requests).toHaveLength(0)
})

test('a preference refresh replaces earlier reads and refuses stale access after errors', async () => {
  const { account, source, requests, watch } = reader()
  watch()
  await drain()
  refreshSocialAccess(account)
  expect(requests[0].signal.aborted).toBe(true)
  await drain()
  requests[1].reply.resolve(policy({ post_bookmarks: false }))
  await drain()
  const latest = source.get()
  expect(latest?.post_bookmarks).toBe(false)
  requests[0].reply.resolve(policy())
  await drain()
  expect(source.get()).toBe(latest)
  account.store.setState({ policyHint: { scope: 'account' } })
  expect(source.get()).toBeNull()
  await drain()
  requests[2].reply.reject(new Error('unavailable'))
  await drain()
  expect(source.get()).toBeNull()
  account.store.setState({ policyRevision: 2 })
  await drain()
  requests[3].reply.resolve(policy({ profile_posts: false }))
  await drain()
  expect(source.get()).toMatchObject({
    profile_posts: false,
    post_replies: false,
    post_bookmarks: false,
    social_feed: false,
  })
})

test('the feed drops a revoked account without interrupting another active reader', async () => {
  const one = reader('https://one.test')
  const two = reader('https://two.test')
  const feed = feedReaders([one.account, two.account])
  own(
    feed.subscribe(() => {}),
    stop => stop()
  )
  one.watch()
  expect(feed.get()).toHaveLength(0)
  await drain()
  one.requests[0].reply.resolve(policy())
  two.requests[0].reply.resolve(policy())
  await drain()
  const [a, b] = feed.get()
  expect(a.policy).toBe(one.source.get()!)
  expect(one.requests).toHaveLength(1)
  one.account.store.setState({
    accountRules: {
      username: 'alex',
      session: one.account.lifetime.sessionMark(),
      value: {
        label: 'Limited',
        message: null,
        restricted: ['social_feed'],
        values: { social_feed: false },
        unenforceable: [],
        listed: { count: 0, items: [], more: false },
        auto_join: { count: 0, items: [], more: false },
        rev: 2,
      },
    },
  })
  expect(a.current()).toBe(false)
  expect(b.current()).toBe(true)
  expect(feed.get().map(r => r.key)).toEqual([b.key])
  await drain()
  one.requests[1].reply.resolve(policy())
  await drain()
  expect(one.source.get()?.social_feed).toBe(false)
  expect(feed.get().map(r => r.key)).toEqual([b.key])
  expect(two.requests).toHaveLength(1)
})

test('local site restrictions immediately clear an open view and bound the replacement answer', async () => {
  const { account, source, requests, watch } = reader()
  watch()
  await drain()
  requests[0].reply.resolve(policy({ chronological: false }))
  await drain()
  expect(source.get()?.chronological).toBe(false)
  const settings = {
    ...account.store.getState().settings,
    post_media: false,
    public_posts: false,
    post_tags: false,
    social_feed: false,
    activitypub: true,
  }
  account.store.setState({ settings })
  expect(source.get()).toBeNull()
  await drain()
  requests[1].reply.resolve(
    policy({
      chronological: false,
      activitypub: true,
      activitypub_publish: true,
      activitypub_receive: true,
      recommend_posts: true,
    })
  )
  await drain()
  expect(source.get()).toMatchObject({
    post_media: false,
    post_audio: false,
    post_video: false,
    guest_posts: false,
    post_rss: false,
    post_tags: false,
    post_search: true,
    activitypub_publish: false,
    activitypub_receive: true,
    recommend_posts: false,
    social_feed: false,
    social_ranking: false,
    recommendations: false,
    chronological: true,
  })
})

test('logout, identity replacement and retargeting reject a response for the old session', async () => {
  const { account, source, requests, watch } = reader()
  watch()
  await drain()
  account.lifetime.endSession()
  expect(requests[0].signal.aborted).toBe(true)
  requests[0].reply.resolve(policy())
  await drain()
  expect(requests).toHaveLength(1)
  expect(source.get()).toBeNull()
  account.store.setState({ token: null, me: null, signedOut: true })
  login(account)
  await drain()
  requests[1].reply.resolve(policy())
  await drain()
  expect(source.get()?.profile_posts).toBe(true)
  login(account, 'sam')
  expect(source.get()).toBeNull()
  await drain()
  account.conn.retarget(endpointsFrom('https://other.test', null), null, false)
  requests[2].reply.resolve(policy())
  await drain()
  expect(source.get()).toBeNull()
  account.store.setState({ instanceHost: account.conn.host })
  await drain()
  expect(requests).toHaveLength(3)
})
