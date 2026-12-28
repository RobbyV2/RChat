import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  AppRouterContext,
  type AppRouterInstance,
} from 'next/dist/shared/lib/app-router-context.shared-runtime'
import { paletteCtx } from '../actions/ctx'
import { goActions } from '../actions/global'
import { paletteCommands } from '../actions/palette'
import { defineAction, isolateActions } from '../actions/registry'
import { client } from '../client/client'
import { AccountProvider } from '../client/react'
import { feedAvailable } from '../feed_navigation'
import { lettersUnread } from '../letters/navigation'
import { dmWith, user } from './fixtures'
import { callSource } from './helpers/call_source'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

beforeAll(() => {
  own(isolateActions(), restore => restore())
  for (const action of goActions) defineAction(action)
})

function session() {
  const account = testAccount('alice')
  const { store } = account
  store.setState(s => ({
    home: true,
    settingsLoaded: true,
    settings: {
      ...s.settings,
      profile_posts: true,
      social_feed: true,
      guest_posts: true,
      public_posts: true,
      guests_enabled: true,
    },
  }))
  const command = (id: string) =>
    paletteCommands(paletteCtx(store.getState(), account)).find(row => row.id === id)
  return { account, store, command }
}

test('Feed, Letters and Browse servers keep distinct pages, history and one account', async () => {
  const { usePhonePage } = await import('../../components/phone_navigation')
  const { account, store, command } = session()
  const peer = createPeerFixture(account, 'alice')
  seedPeer(peer, { account: 'alice', home: true })
  const location = new URL('https://client.test/@alice@instance.test/dm/4/')
  const previous: { path: string; state: unknown }[] = []
  const history = {
    state: null as unknown,
    pushState(state: unknown, _: string, path = location.pathname) {
      previous.push({ state: history.state, path: location.pathname })
      history.state = state
      location.pathname = path
    },
    async back() {
      const entry = previous.pop()!
      location.pathname = entry.path
      history.state = entry.state
      await store.getState().syncFromUrl('none')
    },
  }
  own(Object.getOwnPropertyDescriptor(globalThis, 'window'), previous => {
    if (previous) Object.defineProperty(globalThis, 'window', previous)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  Object.defineProperty(globalThis, 'window', { configurable: true, value: { location, history } })
  own(client.shown, shown => (client.shown = shown))
  client.shown = () => account
  const phone = () => {
    let controls!: ReturnType<typeof usePhonePage>
    function Phone() {
      controls = usePhonePage(null)
      return null
    }
    Object.assign(store.getInitialState(), store.getState())
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Phone />
      </AccountProvider>
    )
    return controls
  }
  store.setState({ home: false, view: { kind: 'dm', dmId: 4 }, dms: [dmWith(4, user('bob'))] })
  const feed = command('feed')
  expect(feed).toMatchObject({ title: 'Open feed', group: 'navigation' })
  await feed!.run()
  expect(peer.useP2p.getState().home).toBe(false)
  expect(store.getState()).toMatchObject({
    home: true,
    view: null,
    feedOpen: true,
    serverBrowser: false,
  })
  expect(location.pathname).toBe('/@alice@instance.test/feed/')
  expect(history.state).toMatchObject({ acct: account.id, rchatOrigin: account.conn.origin })
  store.getState().goHome('feed')
  expect(previous).toHaveLength(1)
  phone().show('letters')
  expect(location.pathname).toBe('/@alice@instance.test/letters/')
  expect(store.getState()).toMatchObject({
    feedOpen: false,
    lettersOpen: true,
    serverBrowser: false,
  })
  expect(phone().tab).toBe('letters')
  expect(command('home')).toBeDefined()
  phone().show('inbox')
  expect(history.state).toMatchObject({ rchatPhone: { page: 'inbox', local: null } })
  expect(location.pathname).toBe('/@alice@instance.test/letters/')
  await history.back()
  expect(phone().tab).toBe('letters')
  await history.back()
  expect(phone().tab).toBe('feed')
  expect(store.getState().lettersOpen).toBe(false)
  await command('home')!.run()
  expect(location.pathname).toBe('/@alice@instance.test/')
  expect(store.getState().feedOpen).toBe(false)
  expect(command('home')).toBeUndefined()
  phone().show('feed')
  expect(location.pathname).toBe('/@alice@instance.test/feed/')
  store.getState().goHome('servers')
  expect(location.pathname).toBe('/@alice@instance.test/')
  expect(store.getState()).toMatchObject({ serverBrowser: true, feedOpen: false })
  store.getState().goHome('feed')
  expect(store.getState()).toMatchObject({ serverBrowser: false, feedOpen: true })
  account.api.send = async () => Response.json([])
  await store.getState().openDm(4)
  expect(store.getState()).toMatchObject({
    home: false,
    feedOpen: false,
    lettersOpen: false,
    view: { kind: 'dm', dmId: 4 },
  })
})

test('rail and phone show unread Letters, with one current destination even over a peer', async () => {
  const { PhoneNavigation, usePhonePage } = await import('../../components/phone_navigation')
  const { ServerRail } = await import('../../components/server_rail')
  const { account, store } = session()
  const peer = createPeerFixture(account, 'alice')
  lettersUnread(account).initial = () => 102
  function Phone() {
    const phone = usePhonePage(peer.useP2p.getState().home ? peer.localId : null)
    return <PhoneNavigation id="phone" page={phone.tab} show={phone.show} />
  }
  const render = () => {
    Object.assign(store.getInitialState(), store.getState())
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <AppRouterContext.Provider value={{} as AppRouterInstance}>
          <ServerRail />
          <Phone />
        </AppRouterContext.Provider>
      </AccountProvider>
    )
  }
  store.setState({ feedOpen: true })
  const rail = (html: string, id: string) =>
    html.match(new RegExp(`<button[^>]*data-rail="${id}"[^>]*>`))?.[0]
  const selected = (html: string) =>
    [...html.matchAll(/<button[^>]*id="phone-(\w+)"[^>]*aria-selected="true"[^>]*>/g)].map(
      m => m[1]
    )
  const html = render()
  expect(selected(html)).toEqual(['feed'])
  expect(rail(html, 'feed')).toContain('aria-label="Feed"')
  expect(rail(html, 'feed')).toContain('aria-current="page"')
  expect(rail(html, 'home')).not.toContain('aria-current')
  expect(rail(html, 'server-browser')).not.toContain('aria-current')
  expect(rail(html, 'letters')).toContain('aria-label="Letters, 102 unread"')
  expect(html).toMatch(/id="phone-feed"[^>]*aria-controls="phone-panel-home"/)
  expect(html).toMatch(/id="phone-letters"[^>]*aria-controls="phone-panel-home"/)
  expect(html.match(/data-ping-badge="102"/g)).toHaveLength(2)
  expect(html).toContain('>99+<')
  expect(html).toContain('>Letters</span><span class="sr-only">, 102 unread</span>')
  expect(html).toContain('aria-controls="phone-panel-inbox"')
  expect(html).toContain('aria-controls="phone-panel-you"')
  store.setState({ feedOpen: false, lettersOpen: true })
  const mail = render()
  expect(selected(mail)).toEqual(['letters'])
  expect(rail(mail, 'letters')).toContain('aria-current="page"')
  expect(rail(mail, 'feed')).not.toContain('aria-current')
  expect(rail(mail, 'home')).not.toContain('aria-current')
  seedPeer(peer, { home: true, account: 'alice' })
  const covered = render()
  expect(rail(covered, 'letters')).not.toContain('aria-current')
  expect(selected(covered)).toEqual(['home'])
  store.setState({ streamer: true })
  const hidden = render()
  expect(hidden).not.toContain('data-rail="feed"')
  expect(hidden).not.toContain('data-rail="letters"')
  expect(hidden).not.toContain('data-ping-badge="102"')
  expect(hidden).not.toContain('id="phone-letters"')
  expect(hidden).not.toContain('>Feed<')
})

test('phone destinations and the call control can reflow independently at double text size', async () => {
  const { PhoneNavigation } = await import('../../components/phone_navigation')
  const { account, store } = session()
  Object.assign(store.getInitialState(), store.getState())
  own(await client.calls.request(callSource(account, 'dm'), () => {}), call => call?.release())
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <PhoneNavigation id="phone" page="letters" show={() => {}} />
    </AccountProvider>
  )
  expect(html).toContain('safe-area-inset-bottom')
  expect(html).toContain('keyboard:hidden')
  expect(html).toContain('aria-haspopup="dialog"')
  const tabs = html.match(/<button[^>]*role="tab"[^>]*>/g) ?? []
  expect(tabs).toHaveLength(5)
  expect(tabs.filter(tab => tab.includes('tabindex="0"'))).toHaveLength(1)
  for (const tab of tabs) expect(tab).toMatch(/app-target.*min-w-0 flex-auto/)
  const basis = Number(/\bbasis-(\d+)/.exec(html)?.[1]) / 4
  expect(basis).toBeGreaterThan(0)
  for (const width of [320, 360, 768, 1280]) {
    for (const rem of [16, 32]) {
      // xs surface insets and a 2xs gap between adjacent touch targets.
      const available = width - 0.75 * rem
      const touch = Math.max(44, 2.75 * rem)
      const row = tabs.length * touch + (tabs.length - 1) * 0.25 * rem
      if (row > available) {
        // Compact tabs keep their accessible labels and fit a single row of 44px targets.
        expect(html).toContain('@container/phone-nav')
        expect(html.match(/@max-2xs\/phone-nav:sr-only/g)).toHaveLength(tabs.length)
        expect(tabs.length * 44 + (tabs.length - 1) * 0.25 * rem).toBeLessThanOrEqual(available)
        expect(html).toMatch(/role="tablist"[^>]*overflow-x-auto/)
      }
      if (basis * rem + touch > available) expect(html).toMatch(/<nav[^>]*><div[^>]*flex-wrap/)
    }
  }
})

test('unavailable actions cannot leave the current chat, even with a stale Feed command', async () => {
  const { store, command } = session()
  const stale = command('feed')!
  const s = store.getState()
  for (const patch of [
    { settingsLoaded: false },
    { policyPending: true },
    { authExpired: true },
    { signedOut: true },
    { me: null },
    { settings: { ...s.settings, profile_posts: false } },
    { settings: { ...s.settings, social_feed: false } },
    { streamer: true },
  ]) {
    store.setState({ ...s, ...patch, home: false, view: { kind: 'dm', dmId: 4 } })
    expect(command('feed')).toBeUndefined()
    store.getState().goHome('feed')
    expect(store.getState().view).toEqual({ kind: 'dm', dmId: 4 })
  }
  await stale.run()
  expect(store.getState().view).toEqual({ kind: 'dm', dmId: 4 })
})

test('guest entry needs all public viewing switches and does not grant Browse servers', () => {
  const { store, command } = session()
  store.setState({ me: null, guest: true })
  expect(command('feed')).toBeDefined()
  expect(command('letters')).toBeUndefined()
  store.getState().goHome('letters')
  expect(store.getState().lettersOpen).toBeFalsy()
  expect(command('browse_servers')).toBeUndefined()
  const s = store.getState()
  for (const key of [
    'guests_enabled',
    'guest_posts',
    'public_posts',
    'profile_posts',
    'social_feed',
  ])
    expect(feedAvailable({ ...s, settings: { ...s.settings, [key]: false } })).toBe(false)
})

test('a current account restriction can hide Feed, but cannot enable it against the site', () => {
  const { account, store, command } = session()
  const empty = { count: 0, items: [], more: false }
  const accountRules = {
    username: 'alice',
    session: account.lifetime.sessionMark(),
    value: {
      rev: 1,
      label: null,
      message: null,
      values: { social_feed: false },
      restricted: [],
      unenforceable: [],
      listed: empty,
      auto_join: empty,
    },
  }
  store.setState({ accountRules })
  expect(command('feed')).toBeUndefined()
  store.setState({ accountRules: { ...accountRules, username: 'bob' } })
  expect(command('feed')).toBeDefined()
  store.setState(s => ({
    accountRules: {
      ...accountRules,
      value: { ...accountRules.value, values: { social_feed: true } },
    },
    settings: { ...s.settings, social_feed: false },
  }))
  expect(command('feed')).toBeUndefined()
})
