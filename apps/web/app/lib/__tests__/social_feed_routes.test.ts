import { expect, test } from 'bun:test'
import { accountHistoryState, resolvePageAccount, selectPageAccount } from '../client/account_paths'
import { client } from '../client/client'
import type { AccountSession } from '../client/session'
import { letterComposeIntent, openLetters } from '../letters/navigation'
import { parseProfileLink } from '../profile_posts/links'
import { Secret } from '../secret'
import { parseAccountPath, parseHomePath, viewPath } from '../view'
import { dmWith, serverDetail, user } from './fixtures'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { pinEmptyBook } from './home_instance'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

pinEmptyBook()

const first = '/@reader@first.test'
const second = '/@reader@second.test'

function reader(origin = 'https://first.test') {
  const account = testAccount('reader', origin)
  account.credentialTarget = 'reader'
  account.api.send = async () => Response.json([])
  account.store.setState(s => ({
    token: Secret.of('fixture'),
    home: true,
    dms: [dmWith(4, user('friend'))],
    settingsLoaded: true,
    settings: {
      ...s.settings,
      profile_posts: true,
      social_feed: true,
      guests_enabled: true,
      guest_posts: true,
      public_posts: true,
    },
  }))
  return account
}

// Use the same owner selection and navigation mode as the shell's popstate listener.
function browser(account: AccountSession, path = first + '/') {
  own(client.shown(), before => client.show(before, 'none'))
  expect(client.show(account, 'none')).toBe(true)
  const location = new URL(path, 'https://client.test')
  const entries: { href: string; state: unknown }[] = [
    { href: location.href, state: accountHistoryState(account, null) },
  ]
  let index = 0
  const history = {
    get state() {
      return entries[index].state
    },
    replaceState(state: unknown, _: string, href?: string) {
      if (href) location.href = new URL(href, location).href
      entries[index] = { state, href: location.href }
    },
    pushState(state: unknown, title: string, href: string) {
      entries.splice(++index)
      history.replaceState(state, title, href)
    },
  }
  own(Object.getOwnPropertyDescriptor(globalThis, 'window'), previous => {
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { location, history } })
  const go = async (delta: number) => {
    index += delta
    location.href = entries[index].href
    const owner = selectPageAccount(location.pathname, history.state)
    if (!owner) throw new Error('Missing account for ' + location.pathname)
    await owner.store.getState().syncFromUrl('none')
    return owner
  }
  return { location, history, entries, go }
}

test('Home pages round-trip as exact local roots without consuming profile or chat links', () => {
  for (const owner of [
    null,
    { username: 'reader', host: 'first.test' },
    { username: null, host: 'first.test' },
  ]) {
    for (const page of ['feed', 'letters'] as const) {
      const path = viewPath(null, owner, {
        feedOpen: page === 'feed',
        lettersOpen: page === 'letters',
      })
      expect(parseAccountPath(path)).toEqual({ owner, path: '/' + page + '/' })
      expect(parseHomePath(path)).toBe(page)
      expect(parseHomePath(path.slice(0, -1) + '?user=elsewhere#compose')).toBe(page)
    }
  }
  for (const path of [
    '/',
    '/feed//',
    '/feed/7/',
    '/letters/compose/',
    '/users/feed/',
    '/users/letters/posts/9/',
    '/dm/4/',
    '/@broken@/feed/',
    '//host/letters/',
    first + second + '/feed/',
  ])
    expect(parseHomePath(path)).toBeNull()
  expect(parseProfileLink(first + '/users/letters/posts/9/')).toEqual({
    kind: 'hosted',
    author: 'letters',
    id: '9',
  })
})

test('Back and Forward restore Home, Feed, Letters and chat without replaying compose', async () => {
  const account = reader()
  const { store } = account
  const { entries, go, location } = browser(account)
  const { goHome, openDm } = store.getState()
  goHome('feed')
  goHome('feed')
  openLetters(account, true)
  expect(letterComposeIntent(account).get()).not.toBeNull()
  await openDm(4)
  expect(letterComposeIntent(account).get()).toBeNull()
  expect(entries.map(e => new URL(e.href).pathname)).toEqual(
    ['/', '/feed/', '/letters/', '/dm/4/'].map(path => first + path)
  )
  for (const entry of entries)
    expect(entry.state).toEqual({ acct: account.id, rchatOrigin: account.conn.origin })
  const check = (feedOpen: boolean, lettersOpen: boolean) =>
    expect(store.getState()).toMatchObject({ home: true, view: null, feedOpen, lettersOpen })
  await go(-1)
  check(false, true)
  expect(letterComposeIntent(account).get()).toBeNull()
  await go(-1)
  check(true, false)
  await go(-1)
  check(false, false)
  await go(1)
  check(true, false)
  await go(1)
  check(false, true)
  await go(1)
  expect(store.getState().view).toEqual({ kind: 'dm', dmId: 4 })
  expect(location.pathname).toBe(first + '/dm/4/')
  expect(entries).toHaveLength(4)
})

test('account switching preserves each destination and rejects mismatched owners', async () => {
  const a = reader()
  const b = reader('https://second.test')
  const { location, go, history } = browser(a)
  a.store.getState().goHome('feed')
  client.show(b)
  b.store.getState().goHome('letters')
  client.show(a)
  expect(location.pathname).toBe(first + '/feed/')
  expect(await go(-1)).toBe(b)
  expect(location.pathname).toBe(second + '/letters/')
  expect(history.state).toEqual({ acct: b.id, rchatOrigin: b.conn.origin })
  await a.store.getState().syncFromUrl('none')
  expect(a.store.getState().feedOpen).toBe(true)
  expect(b.store.getState().lettersOpen).toBe(true)
  expect(
    resolvePageAccount(second + '/letters/', { acct: b.id, rchatOrigin: a.conn.origin })
  ).toBeNull()
  expect(resolvePageAccount('/@missing@second.test/feed/', null)).toBeNull()
  expect(await go(1)).toBe(a)
  expect(location.pathname).toBe(first + '/feed/')
})

test('losing access to an unrelated server leaves Feed and Letters in place', () => {
  const account = reader()
  const { store } = account
  const { location } = browser(account)
  const opened: string[] = []
  store.setState({
    servers: { club: serverDetail('club'), garden: serverDetail('garden') },
    openServer: async server => {
      opened.push(server)
    },
  })
  for (const [page, server] of [
    ['letters', 'club'],
    ['feed', 'garden'],
  ] as const) {
    store.getState().goHome(page)
    store.getState().applyWsEvent({ type: 'server_banned', server, username: 'reader' })
    expect(store.getState().servers[server]).toBeUndefined()
    expect(location.pathname).toBe(first + '/' + page + '/')
    expect(opened).toEqual([])
  }
})

test('bare links stay on the serving site when there is no primary login', () => {
  const remote = reader()
  const { location } = browser(remote)
  own(new Set(client.live()), initial => {
    for (const account of client.live()) if (!initial.has(account)) account.store.dispose()
  })
  for (const path of ['/feed/', '/letters/']) {
    const account = resolvePageAccount(path, null)
    expect(account?.conn.origin).toBe(location.origin)
    expect(account?.store.getState().me).toBeNull()
    expect(resolvePageAccount(path, accountHistoryState(remote, null))).toBeNull()
  }
})

test('direct startup waits for both policies and a linked post closes to the underlying Feed', async () => {
  const account = reader()
  const { store } = account
  const { location, history, entries } = browser(account, first + '/feed')
  const peer = createPeerFixture(account, 'reader')
  seedPeer(peer, { account: 'reader', home: true })
  store.setState({ home: false, settingsLoaded: false, policyPending: true })
  await store.getState().bootstrap()
  expect(store.getState().feedOpen).toBe(false)
  expect(location.pathname).toBe(first + '/feed')
  store.setState({ settingsLoaded: true })
  expect(store.getState().feedOpen).toBe(false)
  store.setState({ policyPending: false })
  expect(store.getState().feedOpen).toBe(true)
  expect(peer.useP2p.getState().home).toBe(false)
  expect(location.pathname).toBe(first + '/feed/')
  history.replaceState(history.state, '', first + '/users/reader/posts/8/')
  await store.getState().syncFromUrl('none')
  expect(store.getState().profilePostLink).toEqual({ kind: 'hosted', author: 'reader', id: '8' })
  store.getState().closeProfilePost()
  expect(location.pathname).toBe(first + '/feed/')
  expect(entries).toHaveLength(1)
})

test('a primary mailbox reload cannot inject a compose request or open under another login', async () => {
  const account = reader('https://client.test')
  account.conn.isDefault = true
  const { store } = account
  const { location } = browser(account, '/letters?compose=1#compose')
  await store.getState().bootstrap()
  expect(store.getState().lettersOpen).toBe(true)
  expect(location.pathname).toBe('/letters/')
  expect(letterComposeIntent(account).get()).toBeNull()
  store.getState().goHome()
  expect(location.pathname).toBe('/')
  location.pathname = '/@another@client.test/letters/'
  await store.getState().syncFromUrl('none')
  expect(store.getState().lettersOpen).toBe(false)
})

test('late policy answers cannot replace a newer chat, account switch or new session', async () => {
  const account = reader()
  const b = reader('https://second.test')
  const { store } = account
  const { location } = browser(account, first + '/letters/')
  const pending = async () => {
    store.setState({ policyPending: true })
    await store.getState().syncFromUrl('none')
    expect(store.getState().lettersOpen).toBe(false)
  }
  await pending()
  await store.getState().openDm(4)
  store.setState({ policyPending: false })
  expect(store.getState().view).toEqual({ kind: 'dm', dmId: 4 })
  location.pathname = first + '/letters/'
  await pending()
  client.show(b)
  store.setState({ policyPending: false })
  expect(location.pathname).toBe(second + '/')
  expect(store.getState().lettersOpen).toBe(false)
  client.show(account, 'none')
  location.pathname = first + '/letters/'
  await pending()
  account.lifetime.endSession()
  store.setState({ policyPending: false })
  expect(store.getState().lettersOpen).toBe(false)
})

test('unavailable pages resolve to Home and guest history can only restore a public feed', async () => {
  const account = reader()
  const { store } = account
  const { location, entries } = browser(account)
  const original = store.getState()
  for (const patch of [{ signedOut: true }, { authExpired: true }, { streamer: true }]) {
    store.setState({ ...original, ...patch })
    for (const page of ['feed', 'letters']) {
      location.pathname = first + '/' + page + '/'
      await store.getState().syncFromUrl('none')
      expect(store.getState()).toMatchObject({ feedOpen: false, lettersOpen: false })
      expect(location.pathname).toBe(first + '/')
    }
  }
  store.setState({ ...original, me: null, guest: true, token: null })
  const guest = '/@first.test'
  location.pathname = guest + '/feed/'
  await store.getState().bootstrap()
  expect(store.getState().feedOpen).toBe(true)
  location.pathname = guest + '/letters/'
  await store.getState().syncFromUrl('none')
  expect(store.getState()).toMatchObject({ feedOpen: false, lettersOpen: false })
  store.setState({ settings: { ...original.settings, guest_posts: false } })
  location.pathname = guest + '/feed/'
  await store.getState().bootstrap()
  expect(store.getState().feedOpen).toBe(false)
  expect(location.pathname).toBe(guest + '/')
  expect(entries).toHaveLength(1)
})

test('a policy denial on reload or Back wins over a formerly available destination', async () => {
  const account = reader()
  const { store } = account
  const { go, location } = browser(account)
  store.getState().goHome('feed')
  store.getState().goHome('letters')
  await store.getState().openDm(4)
  store.setState({ policyPending: true })
  await go(-1)
  expect(store.getState().lettersOpen).toBe(false)
  const empty = { count: 0, items: [], more: false }
  store.setState({
    policyPending: false,
    accountRules: {
      username: 'reader',
      session: account.lifetime.sessionMark(),
      value: {
        rev: 1,
        label: null,
        message: null,
        values: { social_feed: false, letters: false },
        restricted: [],
        unenforceable: [],
        listed: empty,
        auto_join: empty,
      },
    },
  })
  expect(location.pathname).toBe(first + '/')
  await go(-1)
  expect(store.getState()).toMatchObject({ home: true, feedOpen: false, lettersOpen: false })
  expect(location.pathname).toBe(first + '/')
})
