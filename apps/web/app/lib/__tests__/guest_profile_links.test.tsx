import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { guestDestination } from '../../components/profile_posts/guest_link'
import {
  ProfileDetails,
  ProfileLinkPage,
  profileRequest,
} from '../../components/profile_posts/linked_profile'
import { ApiError } from '../api'
import { ops, sendTo } from '../asks'
import { resolvePageAccount } from '../client/account_paths'
import { client } from '../client/client'
import { messageInstanceTarget, routeInstanceLink } from '../client/instance_links'
import { AccountProvider } from '../client/react'
import type { AccountSession } from '../client/session'
import { openDeepLink } from '../deep_links'
import { endpointsFrom, InstanceConnection } from '../instances'
import { HIDDEN_PROFILE } from '../profile'
import { parseProfileLink, parseProfilePostPath, profilePath } from '../profile_posts/links'
import { Secret } from '../secret'
import { startApp } from '../start'
import { user } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { pinEmptyBook } from './home_instance'
import { nestedInteractive } from './nesting'
import { testAccount, testSession } from './test_account'

pinEmptyBook()
const origin = 'https://guest-profile.example:8443'
const signal = new AbortController().signal
const visitor = () => testSession(new InstanceConnection(endpointsFrom(origin, null)))

function show(account: AccountSession) {
  own(client.shown(), previous => client.show(previous, 'none'))
  expect(client.show(account, 'none')).toBe(true)
}

function page(path: string) {
  const location = new URL(path, origin)
  own(Object.getOwnPropertyDescriptor(globalThis, 'window'), previous => {
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    value: { location, history: { state: null } },
  })
  return location
}

test('both profile spellings support dotted and encoded names without broadening post links', () => {
  const reader = visitor()
  for (const prefix of ['/user/', '/users/']) {
    const path = prefix + 'Zo%C3%AB.Dev/?server=other#grant=ignored'
    const target = { kind: 'profile', author: 'zoë.dev' }
    expect(parseProfileLink(path)).toEqual(target)
    expect(parseProfileLink('/@reader@guest-profile.example:8443' + path)).toEqual(target)
    expect(parseProfilePostPath(path)).toBeNull()
    expect(messageInstanceTarget(reader, origin + path)).toEqual({ origin, path })
    expect(messageInstanceTarget(reader, 'https://other.test' + path)).toBeNull()
  }
  expect(profilePath('zoë.dev')).toBe('/users/zo%C3%AB.dev/')
  expect(parseProfileLink('/users/Zo%C3%AB.Dev/posts/7?from=timeline')).toEqual({
    kind: 'hosted',
    author: 'zoë.dev',
    id: '7',
  })
  for (const invalid of [
    '/user/',
    '/users/%',
    '/user/../',
    '/users/%2E/',
    '/user/%2f/',
    '/users/a%5Cb/',
    '/user/%00/',
    '/users/alice%40other/',
    '/users/alice/posts/',
    '/user/alice/posts/4/',
    '/users/alice/posts/01',
    '/users/alice/posts/9007199254740992/',
    '/users/alice/other/',
    '/@broken@/users/alice/',
    '//other.test/user/alice/',
    '/p/#post/short/2',
  ])
    expect(parseProfileLink(invalid)).toBeNull()
})

test('cold browser links load settings with no guest visit, login, or implicit named fallback', async () => {
  const reader = visitor()
  show(reader)
  const location = page('/')
  const steps: string[] = []
  reader.store.setState({
    setStreamer: () => {},
    setAvatarMode: () => {},
    setAnimateMode: () => {},
    loadSettings: async () => {
      steps.push('settings')
    },
    bootstrap: async () => {
      steps.push('bootstrap')
    },
  })
  const boot = () => startApp(() => steps.push('login'), reader)
  for (const path of ['/user/Bob', '/users/bob/', '/users/bob/posts/7/']) {
    location.pathname = path
    await boot()
    expect(reader.store.getState().profilePostLink).toEqual(parseProfileLink(path))
    expect(reader.store.getState().guest).toBe(false)
    expect(reader.store.getState().token).toBeNull()
  }
  location.pathname = '/users/bob/'
  reader.credentialTarget = 'expired'
  await boot()
  reader.credentialTarget = undefined
  reader.store.setState({ authExpired: true })
  await boot()
  expect(reader.store.getState().profilePostLink).toBeNull()
  expect(steps).toEqual(['settings', 'settings', 'settings', 'login', 'login'])
})

test('a bare shared link targets the serving instance when home points elsewhere', () => {
  const current = testAccount('elsewhere', 'https://elsewhere.example')
  show(current)
  page('/')
  const before = new Set(client.live())
  own(before, initial => {
    for (const account of client.live()) if (!initial.has(account)) account.store.dispose()
  })
  for (const path of ['/user/bob/', '/users/bob/', '/users/bob/posts/7/']) {
    const account = resolvePageAccount(path, null)
    expect(account?.conn.origin).toBe(origin)
    expect(account?.store.getState().me).toBeNull()
  }
  expect(resolvePageAccount('/@missing@guest-profile.example:8443/user/bob/', null)).toBeNull()
})

test('portable discovery and profile reads stay on the link origin and use only its grants', async () => {
  const source = testAccount('reader', 'https://home.example')
  source.api.setToken(Secret.of('private'))
  show(source)
  const requests: { url: string; init: RequestInit }[] = []
  const settings = source.store.getState().settings
  let allowed = true
  const info = {
    software: 'rchat',
    id: 'public',
    name: 'Public',
    host: new URL(origin).host,
    public_url: origin,
    api_version: '1.0',
    api_versions: ['v1'],
    api_url: origin + '/api',
    ws_url: origin.replace('https:', 'wss:') + '/api/ws',
    features: {},
  }
  own(globalThis.fetch, previous => {
    globalThis.fetch = previous
  })
  globalThis.fetch = (async (input: string, init: RequestInit) => {
    const url = String(input)
    requests.push({ url, init })
    if (url === origin + '/api/instance') return Response.json(info)
    if (url === origin + '/api/v1/settings')
      return Response.json({ ...settings, guests_enabled: allowed })
    if (url === origin + '/api/v1/users/bob/profile')
      return Response.json({
        user: user('bob'),
        bio: 'Permitted',
        created_at: 123,
        member: null,
        server_banner: null,
        server_bio: null,
        banner_color: null,
      })
    throw new Error('Unexpected request')
  }) as typeof fetch
  const destination = await guestDestination(origin, signal)
  if (!destination) throw new Error('Missing anonymous reader')
  const { conn } = destination
  expect((await sendTo(conn, profileRequest('bob', signal)))?.bio).toBe('Permitted')
  expect(requests).toHaveLength(3)
  for (const { init } of requests) {
    const headers = new Headers(init.headers)
    expect(headers.has('authorization')).toBe(false)
    expect(headers.has('x-guest-grant')).toBe(false)
    expect(init.credentials).toBe('omit')
  }
  conn.api.setGrants({ club: Secret.of('club-only') })
  await sendTo(conn, profileRequest('bob', signal))
  expect(new Headers(requests.at(-1)?.init.headers).get('x-guest-grant')).toBe('club-only')
  allowed = false
  expect(await guestDestination(origin, signal)).toBeNull()
  expect(requests).toHaveLength(6)
  expect(await guestDestination(origin, AbortSignal.abort())).toBeNull()
  expect(requests).toHaveLength(6)
  info.api_url = 'https://other.example/api'
  await expect(guestDestination(origin, signal)).rejects.toThrow('another site')
  expect(requests).toHaveLength(7)
  expect(client.shown()).toBe(source)
})

test('portable app links keep confirmation, then open an anonymous view under the source guard', async () => {
  const source = testSession(new InstanceConnection(endpointsFrom('https://client.example', null)))
  show(source)
  for (const [scheme, path] of [
    ['rchat', '/user/bob/'],
    ['https', '/users/bob/'],
    ['rchat', '/users/bob/posts/7/'],
  ]) {
    const target = origin + path
    const confirmed: string[] = []
    const opening = openDeepLink(target.replace('https', scheme), {
      homeOrigin: source.conn.origin,
      appLinks: scheme === 'https',
      known: () => false,
      current: () => client.shown() === source,
      confirmSwitch: async host => {
        confirmed.push(host)
        return true
      },
      route: (origin, path) => routeInstanceLink(source, { origin, path }),
      fail: message => {
        throw new Error(message)
      },
    })
    await Promise.resolve()
    const dialog = source.store.getState().activeDialog
    if (dialog?.kind !== 'instance_link') throw new Error('Missing portable link')
    expect(confirmed).toEqual(['guest-profile.example:8443'])
    expect(dialog.target).toEqual({ origin, path })
    expect(dialog.publicView).toEqual(parseProfileLink(path))
    expect(client.shown()).toBe(source)
    expect(source.store.getState()).toMatchObject({ guest: false, me: null, token: null })
    source.store.cancelNavigation()
    source.store.setState({ home: true })
    await opening
    expect(source.store.getState().activeDialog).toBeNull()
  }
})

test('portable links retain a guest reader, explicit account and existing peer admission', async () => {
  const guest = visitor()
  const grant = Secret.of('access')
  guest.store.setState({ guest: true, guestGrants: { club: grant } })
  const other = testAccount('reader', origin)
  show(guest)
  const owners: AccountSession[] = []
  for (const path of [
    '/user/bob/',
    '/@guest-profile.example:8443/user/bob/',
    '/@reader@guest-profile.example:8443/users/bob/posts/5/',
  ])
    await routeInstanceLink(guest, { origin, path }, null, owner => {
      owners.push(owner)
    })
  expect(owners[0]).toBe(guest)
  expect(owners[1]).toBe(guest)
  expect(owners[2]).toBe(other)
  expect(guest.store.getState().guestGrants.club).toBe(grant)
  const foreign = 'https://other.example'
  for (const path of [
    '/@missing@other.example/users/bob/',
    '/p/#post/' + 'A'.repeat(43) + '/0123456789ab' + 'A'.repeat(22),
  ]) {
    const opening = routeInstanceLink(guest, { origin: foreign, path })
    const dialog = guest.store.getState().activeDialog
    if (dialog?.kind !== 'instance_link') throw new Error('Missing login prompt')
    expect(dialog.publicView).toBeUndefined()
    guest.store.getState().closeDialog()
    await opening
  }
})

test('hidden profiles do not reveal a byline, posts or the reason for refusal', async () => {
  const reader = visitor()
  const read = () => sendTo(reader, profileRequest('bob', signal))
  for (const status of [401, 403, 404]) {
    answerOp(reader.api, ops.profile, () => {
      throw new ApiError('Private details', status)
    })
    expect(await read()).toBeNull()
  }
  const profile = {
    user: user('other'),
    bio: 'Private details',
    created_at: 123,
    member: null,
    server_banner: null,
    server_bio: null,
    banner_color: null,
  }
  answerOp(reader.api, ops.profile, () => profile)
  expect(await read()).toBeNull()
  const initial = reader.store.getInitialState()
  initial.blocked = { bob: true }
  const html = renderToStaticMarkup(
    <AccountProvider session={reader}>
      <ProfileLinkPage author="bob" />
    </AccountProvider>
  )
  expect(html).toContain(HIDDEN_PROFILE.replace("'", '&#x27;'))
  expect(html).toContain('Sign in to RChat')
  expect(html).toContain('%2Fusers%2Fbob%2F')
  expect(html).not.toContain('Private details')
  expect(html).not.toContain('New post')
})

test('the public profile wraps long identities and shows only permitted reading tabs', () => {
  const reader = visitor()
  const initial = reader.store.getInitialState()
  initial.settingsLoaded = true
  const name = 'a'.repeat(100)
  const profile = {
    user: user(name, { display_name: 'Long'.repeat(25) }),
    bio: 'One\n<details> & ' + 'b'.repeat(180),
    created_at: 123,
    member: null,
    server_banner: null,
    server_bio: null,
    banner_color: null,
  }
  for (const enabled of [true, false]) {
    initial.settings = {
      ...initial.settings,
      guests_enabled: true,
      profile_posts: true,
      public_posts: true,
      guest_posts: enabled,
    }
    const html = renderToStaticMarkup(
      <AccountProvider session={reader}>
        <ProfileDetails profile={profile} />
      </AccountProvider>
    )
    expect(html).toContain('@' + name + '@guest-profile.example:8443')
    expect(html).toContain('aria-label="View profile picture"')
    expect(html).toContain('aria-label="View profile banner"')
    expect(html).toContain('&lt;details&gt; &amp;')
    expect(html).toMatch(/<header[^>]*flex-wrap/)
    expect(html).toContain('min-w-0 grow basis-40')
    expect(html).toMatch(/<h2[^>]*wrap-anywhere/)
    expect(html).toMatch(/<p[^>]*dir="ltr"[^>]*wrap-anywhere/)
    expect(html).not.toContain('overflow-y-auto')
    expect(html.includes('>Posts<')).toBe(enabled)
    expect(html).not.toContain('Following')
    expect(html).not.toContain('New post')
    expect(nestedInteractive(html)).toEqual([])
  }
})
