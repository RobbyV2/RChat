import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ActivityPubConnections } from '../../components/activitypub/feed'
import { SocialOptions, SocialSettings } from '../../components/settings/social'
import { ops } from '../api/gen'
import { op, type Op } from '../api/ops'
import { AccountProvider } from '../client/react'
import { socialAccess, type SocialPolicy } from '../profile_posts/social_access'
import { Secret } from '../secret'
import { rowAnchor } from '../settings_page'
import { searchRows } from '../settings_search'
import { sectionFor, settingsRows, settingsSections } from '../settings_sections'
import {
  needsReview,
  newestFirst,
  socialAccount,
  socialChoices,
  socialGroups,
  socialPatch,
  unavailableReason,
  type SocialPreferences,
} from '../social_preferences'
import { changeSocialPreference, readSocialPreferences } from '../social_preferences/requests'
import { drain, me } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'

const allowed: SocialPreferences = {
  social_feed: true,
  social_ranking: true,
  chronological: true,
  recommendations: true,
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
  recommend_posts: true,
  activitypub: true,
  activitypub_publish: true,
  activitypub_receive: true,
}
function policy(overrides: Partial<SocialPreferences> = {}): SocialPolicy {
  const preferences = {
    ...allowed,
    recommend_posts: false,
    activitypub: false,
    activitypub_publish: false,
    activitypub_receive: false,
    ...overrides,
  }
  return { ...preferences, profile_posts: true, preferences, allowed }
}
const markup = (p: SocialPolicy | null) =>
  renderToStaticMarkup(
    <SocialOptions
      policy={p}
      busy={false}
      choose={() => {
        throw Error('render must not save')
      }}
    />
  )

test('all 23 personal options are shown once and searchable only for signed-in accounts', () => {
  const keys = Object.keys(allowed).sort()
  expect(keys).toHaveLength(23)
  expect(Object.keys(socialChoices).sort()).toEqual(keys)
  expect(keys).toEqual(socialGroups.flatMap(g => [...g.keys]).sort())
  const sections = (signedIn: boolean) => settingsSections({ signedIn, p2p: false })
  expect(sectionFor(null, 'activitypub', sections(true))).toBe('social')
  expect(sectionFor('social', 'activitypub', sections(false))).toBe('profile')
  expect(settingsRows('social', { signedIn: false, desktop: false })).toEqual([])
  const rows = settingsRows('social', { signedIn: true, desktop: false })
  const hit = (q: string) =>
    searchRows([{ id: 'social', label: 'Posts and feeds', rows }], q)[0]?.row.id
  expect(hit('withdraw')).toBe('user_social_activitypub')
  expect(hit('guest viewing')).toBe('user_social_audience')
  expect(hit('newest first')).toBe('user_social_feed')
  const html = markup(policy())
  for (const row of rows) expect(html).toContain(rowAnchor(row.id))
  expect(html.match(/role="switch"/g)).toHaveLength(22)
  expect(html).toContain('Guests and signed-out visitors can only read')
  expect(html).not.toContain('Guest posting')
})

test('opt-ins require a separate review for each direction and for promoting my posts', () => {
  for (const key of [
    'activitypub',
    'activitypub_publish',
    'activitypub_receive',
    'recommend_posts',
  ] as const) {
    const p = policy({ activitypub: key !== 'activitypub' })
    expect(needsReview(key)).toBe(true)
    expect(socialPatch(p, key, true)).toBeNull()
    expect(
      socialPatch(p, key, true, key === 'activitypub' ? 'activitypub_publish' : 'activitypub')
    ).toBeNull()
    expect(socialPatch(p, key, true, key)).toEqual({ [key]: true })
    expect(socialPatch({ ...p, allowed: { ...allowed, [key]: false } }, key, true, key)).toBeNull()
    expect(socialPatch({ ...p, profile_posts: false }, key, true, key)).toBeNull()
    expect(socialPatch({ ...policy({ [key]: true }), profile_posts: false }, key, false)).toEqual({
      [key]: false,
    })
  }
  expect(socialPatch(policy(), 'activitypub_receive', true, 'activitypub_receive')).toBeNull()
  expect(
    socialPatch(
      policy({ activitypub: true, guest_posts: false }),
      'activitypub_publish',
      true,
      'activitypub_publish'
    )
  ).toBeNull()
  expect(
    socialPatch(policy({ guest_posts: false }), 'recommend_posts', true, 'recommend_posts')
  ).toBeNull()
  expect(
    socialPatch(policy({ recommendations: false }), 'recommend_posts', true, 'recommend_posts')
  ).toEqual({ recommend_posts: true })
  expect(socialPatch(policy({ recommendations: false }), 'recommendations', true)).toEqual({
    recommendations: true,
  })
})

test('blocked preferences can be withdrawn, and plain post search stays independent of hashtags', () => {
  const p = policy({ post_media: false, post_tags: false, post_search: false, public_posts: false })
  expect(unavailableReason(p, 'post_video')).toContain('Media attachments')
  expect(unavailableReason(p, 'post_audio')).toContain('Media attachments')
  expect(unavailableReason(p, 'guest_posts')).toContain('Public posts')
  expect(unavailableReason(p, 'post_rss')).toContain('Public posts')
  expect(socialPatch(p, 'post_search', true)).toEqual({ post_search: true })
  expect(socialPatch(p, 'post_video', false)).toEqual({ post_video: false })
  expect(socialPatch(p, 'post_media', false)).toBeNull()
  const html = markup(p)
  expect(html).toMatch(/<button[^>]+disabled=""[^>]+aria-checked="false" aria-label="Video"/)
  expect(html).toContain('Keep off for Video')
})

test('default order is newest first whenever personalized ranking becomes unavailable', () => {
  const p = policy({ chronological: false })
  expect(newestFirst(p)).toBe(false)
  const limited = { ...p, social_ranking: false, allowed: { ...allowed, social_ranking: false } }
  expect(newestFirst(limited)).toBe(true)
  expect(socialPatch(limited, 'chronological', true)).toEqual({ chronological: true })
  expect(socialPatch(policy({ social_feed: false }), 'chronological', false)).toBeNull()
  expect(socialPatch(policy(), 'chronological', false)).toEqual({ chronological: false })
  const html = markup(limited)
  expect(html).toContain('Keep newest first')
  expect(html).toContain('Newest first is used while personalized ranking is unavailable.')
})

test('withdrawal stays accessible when profile posts, ActivityPub and the feed are off', () => {
  for (const p of [null, policy(), { ...policy({ social_feed: false }), profile_posts: false }]) {
    const html = markup(p)
    expect(html).toContain('Manage ActivityPub connections')
    expect(html).toContain('aria-expanded="false"')
    expect(html).not.toContain('Your activity')
    expect(html).not.toContain('Find an account')
    expect(html).not.toContain('Latest posts')
  }
})

// Before API generation these temporary identities only match local test answers.
const table: typeof ops & {
  social_policy?: Op<never, never, never, SocialPolicy, false>
  update_social_policy?: Op<never, never, Partial<SocialPreferences>, SocialPolicy, false>
} = ops

function stubOp<B>(key: 'social_policy' | 'update_social_policy', method: 'GET' | 'PATCH') {
  const stub = op<never, never, B, SocialPolicy>({ method, path: '', ok: null, paged: false })
  Object.assign(table, { [key]: stub })
  return own(stub, () => Reflect.deleteProperty(table, key))
}

function login() {
  const account = testAccount('alex')
  const token = Secret.of('alex-fixture')
  account.api.setToken(token)
  account.store.setState({
    me: me('alex'),
    token,
    signedOut: false,
    guest: false,
    authExpired: false,
  })
  Object.assign(account.store.getInitialState(), account.store.getState())
  const read = table.social_policy ?? stubOp<never>('social_policy', 'GET')
  const write =
    table.update_social_policy ??
    stubOp<Partial<SocialPreferences>>('update_social_policy', 'PATCH')
  return { account, read, write }
}

test('guests and incomplete sessions cannot open or submit social preferences', async () => {
  const { account, read, write } = login()
  let calls = 0
  const reply = () => {
    calls++
    return policy()
  }
  answerOp(account.api, read, reply)
  answerOp(account.api, write, reply)
  const state = account.store.getState()
  expect(socialAccount(state)).toBe(true)
  for (const change of [
    { guest: true },
    { signedOut: true },
    { token: null },
    { me: null },
    { authExpired: true },
  ]) {
    const inactive = { ...state, ...change }
    account.store.setState(inactive)
    Object.assign(account.store.getInitialState(), inactive)
    expect(socialAccount(inactive)).toBe(false)
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <SocialSettings />
      </AccountProvider>
    )
    expect(html).toBe('')
    await expect(readSocialPreferences(account, new AbortController().signal)).rejects.toThrow(
      'unavailable'
    )
    await expect(changeSocialPreference(account, policy(), 'post_video', false)).rejects.toThrow(
      'unavailable'
    )
  }
  expect(calls).toBe(0)
})

test('the server remains authoritative after a refused save', async () => {
  const { account, read, write } = login()
  let reads = 0
  answerOp(account.api, read, () => {
    reads++
    return policy()
  })
  answerOp(account.api, write, () => {
    throw new Error('Not permitted')
  })
  const access = socialAccess(account)
  own(
    access.subscribe(() => {}),
    stop => stop()
  )
  await drain()
  const before = access.get()
  await expect(changeSocialPreference(account, policy(), 'post_rss', false)).rejects.toThrow(
    'Not permitted'
  )
  await drain()
  expect(reads).toBe(1)
  expect(access.get()).toBe(before)
})

test('a successful sparse PATCH refreshes live access and uses the server’s returned choices', async () => {
  const { account, read, write } = login()
  const next = policy({ activitypub: true })
  let reads = 0
  const bodies: unknown[] = []
  answerOp(account.api, read, () => {
    reads++
    return bodies.length ? next : policy()
  })
  answerOp(account.api, write, ({ body }) => {
    bodies.push(body)
    return next
  })
  const access = socialAccess(account)
  own(
    access.subscribe(() => {}),
    stop => stop()
  )
  const current = await readSocialPreferences(account, new AbortController().signal)
  await drain()
  expect(reads).toBe(2)
  await expect(changeSocialPreference(account, current, 'activitypub', true)).rejects.toThrow(
    'Review'
  )
  expect(bodies).toHaveLength(0)
  expect(reads).toBe(2)
  const response = await changeSocialPreference(
    account,
    current,
    'activitypub',
    true,
    'activitypub'
  )
  expect(response).toBe(next)
  expect(bodies).toEqual([{ activitypub: true }])
  await drain()
  expect(reads).toBe(3)
  expect(access.get()?.preferences.activitypub).toBe(true)
})

test('a reply arriving after logout cannot update settings for a new login', async () => {
  const { account, write } = login()
  const pending = Promise.withResolvers<SocialPolicy>()
  const signals: AbortSignal[] = []
  answerOp(account.api, write, ({ signal }) => {
    signals.push(signal!)
    return pending.promise
  })
  const saving = changeSocialPreference(account, policy(), 'post_rss', false)
  account.lifetime.endSession()
  expect(signals[0].aborted).toBe(true)
  pending.resolve(policy({ post_rss: false }))
  expect(await saving).toBeNull()
})

test('opening withdrawal management with all social access off offers only accounts and past activity', async () => {
  const { account, read } = login()
  answerOp(account.api, read, () => ({ ...policy({ social_feed: false }), profile_posts: false }))
  const access = socialAccess(account)
  own(
    access.subscribe(() => {}),
    stop => stop()
  )
  await drain()
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ActivityPubConnections />
    </AccountProvider>
  )
  expect(html).toContain('Accounts')
  expect(html).toContain('Your activity')
  expect(html).not.toContain('Find an account')
  expect(html).not.toContain('Latest posts')
  expect(html).not.toContain('Posts and feeds')
})
