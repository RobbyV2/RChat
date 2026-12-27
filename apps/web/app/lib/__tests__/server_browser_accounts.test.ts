import { expect, test } from 'bun:test'
import { createElement } from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import type { Book, BookAccount } from '../client/book'
import { client } from '../client/client'
import { homeActors } from '../client/home_actors'
import { accountStorage } from '../client/keys'
import { AccountProvider } from '../client/react'
import { savedConnection } from '../client/saved_session'
import type { AccountSession } from '../client/session'
import { switcherSession } from '../client/switch_actor'
import { liveSwitcherRows } from '../client/switcher_rows'
import { Secret } from '../secret'
import { unloadedAccounts } from '../server_browser/accounts'
import { clearFilter } from '../server_browser/catalog'
import { browserSource } from '../server_browser/source'
import { me, memoryStorage, serverAnswer, summary, textChannel } from './fixtures'
import { own } from './helpers/fixture'
import { peerServerView } from './helpers/server_view'
import { testAccount } from './test_account'

const east = 'https://east.browser.test'
const west = 'https://west.browser.test'
const slot = (username: string): BookAccount => ({
  username,
  display: null,
  avatar: null,
  identities: [],
  added: 1,
  connect: false,
})
const book: Book = {
  v: 1,
  instances: [east, west].map(origin => ({
    origin,
    name: 'Garden',
    id: origin,
    guest: true,
    accounts: [slot('alice'), slot('bob')],
  })),
}
const member = (username: string) => me(username, { servers: [summary('garden')] })
function save(origin: string, username: string) {
  const key = accountStorage(savedConnection(origin)).token(username)
  const value = 'fixture-' + origin + '-' + username
  memoryStorage.setItem(key, value)
  return { key, token: Secret.of(value) }
}

function setup() {
  const before = client.shown()
  const previous = client.book.getState()
  own(before, () => {
    client.show(before, 'none')
    client.book.setState(previous, true)
    memoryStorage.clear()
  })
  client.book.setState(book, true)
  const shown = testAccount('alice', east)
  shown.store.setState({ token: save(east, 'alice').token, me: member('alice') })
  client.show(shown, 'none')
  return shown
}

const source = () =>
  browserSource(homeActors(liveSwitcherRows().groups, undefined, switcherSession), false)
const parked = () => {
  const account = testAccount('alice', west)
  account.credentialTarget = 'alice'
  account.mode = 'parked'
  account.store.setState({ me: null, token: null })
  return account
}

test('a named saved login without a live session contributes a load button only until selected', async () => {
  const shown = setup()
  const { token } = save(west, 'alice')
  const keys = accountStorage(savedConnection(east))
  memoryStorage.setItem(keys.key('rchat_token'), 'other-alias')
  memoryStorage.setItem(keys.key('rchat_guest'), '1')
  const created: AccountSession[] = []
  const calls: unknown[] = []
  const stop = client.subscribe(() => {
    for (const account of client.live()) {
      if (account.conn.origin !== west || created.includes(account)) continue
      created.push(account)
      account.store.setState({
        bootstrap: async restore => {
          calls.push([account.conn.origin, account.credentialTarget, restore])
          account.store.setState({ me: member('alice'), token })
        },
      })
    }
  })
  own(stop, off => {
    off()
    for (const account of created) account.store.dispose()
  })
  const available = unloadedAccounts(false)
  const list = available.get()
  expect(available.get()).toBe(list)
  expect(list).toHaveLength(1)
  expect(list[0].name).toContain('alice')
  expect(list[0].name).toContain('west.browser.test')
  expect(source().get().count).toBe(1)
  expect(created).toHaveLength(0)
  expect(calls).toEqual([])
  await list[0].load()
  expect(calls).toEqual([[west, 'alice', false]])
  expect(available.get()).toEqual([])
  expect(client.shown()).toBe(shown)
  const items = source().get().search(clearFilter).items
  expect(items).toHaveLength(2)
  expect(new Set(items.map(c => c.key)).size).toBe(2)
  const opens: string[] = []
  created[0].store.setState({
    openServer: async id => {
      opens.push(id)
    },
  })
  items.find(c => c.account.includes('west.browser.test'))!.open()
  expect(client.shown()).toBe(created[0])
  expect(opens).toEqual(['garden'])
})

test('a parked account is restored once without navigating and lost credentials cancel old controls', async () => {
  const shown = setup()
  const account = parked()
  const { key, token } = save(west, 'alice')
  const calls: (boolean | undefined)[] = []
  const wait = Promise.withResolvers<void>()
  account.store.setState({
    bootstrap: async restore => {
      calls.push(restore)
      await wait.promise
    },
  })
  const available = unloadedAccounts(false)
  const old = available.get()[0]
  memoryStorage.removeItem(key)
  await old.load()
  memoryStorage.setItem(key, 'replacement')
  await old.load()
  expect(calls).toEqual([])
  save(west, 'alice')
  const choice = available.get()[0]
  const first = choice.load()
  const second = choice.load()
  expect(calls).toEqual([false])
  expect(client.shown()).toBe(shown)
  account.store.setState({ token, me: member('alice') })
  wait.resolve()
  await Promise.all([first, second])
  expect(client.shown()).toBe(shown)
  expect(available.get()).toEqual([])
  expect(
    source()
      .get()
      .search({ ...clearFilter, text: 'west.browser.test' }).items
  ).toHaveLength(1)
})

test('signed-out, expired and retargeted parked accounts cannot be restored by stale buttons', async () => {
  const shown = setup()
  const account = parked()
  save(west, 'alice')
  const available = unloadedAccounts(false)
  let boots = 0
  account.store.setState({
    bootstrap: async () => {
      boots++
    },
  })
  const button = available.get()[0]
  for (const status of ['signedOut', 'authExpired', 'guest'] as const) {
    account.store.setState({ [status]: true })
    expect(available.get()).toEqual([])
    await button.load()
    account.store.setState({ [status]: false })
  }
  account.store.setState({ me: member('bob') })
  expect(available.get()).toEqual([])
  await button.load()
  account.store.setState({ me: null })
  account.lifetime.endSession()
  await button.load()
  client.book.setState({ v: 1, instances: [] }, true)
  await button.load()
  expect(boots).toBe(0)
  expect(client.shown()).toBe(shown)
})

test('a revoked login hides its hosted and peer memberships, labels, page loaders, and stale card actions', async () => {
  const shown = setup()
  const other = testAccount('bob', east)
  const { token, key } = save(east, 'bob')
  const calls: string[] = []
  other.store.setState(s => ({
    me: member('bob'),
    token,
    serversMore: true,
    settings: { ...s.settings, p2p: true },
    openServer: async () => {
      calls.push('open')
    },
    bootstrap: async () => {
      calls.push('boot')
    },
    discoverChannels: async () => {
      calls.push('details')
    },
    loadMoreServers: async () => {
      calls.push('more')
    },
  }))
  other.identities.setAccount('bob')
  other.identities.get()!.useP2p.setState({
    enabled: true,
    account: 'bob',
    me: 'my-key',
    servers: { garden: peerServerView('garden', 'my-key') },
  })
  const data = source()
  const all = () => data.get().search(clearFilter)
  expect(all().items).toHaveLength(3)
  const cards = all().items.filter(card => card.account.includes('bob'))
  expect(cards).toHaveLength(2)
  const page = data.get().more[0]
  const blocked = async () => {
    expect(all().items).toHaveLength(1)
    expect(all().actors.size).toBe(1)
    expect(data.get().more).toEqual([])
    expect(data.get().search({ ...clearFilter, text: 'bob' }).items).toEqual([])
    await page.load()
    for (const card of cards) {
      card.open()
      card.menu(0, 0, null)
      await card.loadDetails?.()
      expect(card.mark('pinned', true)).toContain('no longer')
    }
    expect(client.shown()).toBe(shown)
    expect(other.store.getState().contextMenu).toBeNull()
    expect(shown.store.getState().activeDialog).toBeNull()
    expect(calls).toEqual([])
  }
  other.store.setState({ authExpired: true })
  await blocked()
  other.store.setState({ authExpired: false, signedOut: true })
  await blocked()
  other.store.setState({ signedOut: false })
  memoryStorage.removeItem(key)
  await blocked()
  memoryStorage.setItem(key, 'changed')
  await blocked()
  other.store.setState({ token: Secret.of('changed') })
  expect(all().items).toHaveLength(3)
  for (const card of cards) card.open()
  expect(calls).toEqual([])
  expect(client.shown()).toBe(shown)
})

test('a session lost while closing the old page cannot prompt, bootstrap or take the foreground', () => {
  const shown = setup()
  const other = testAccount('bob', east)
  const actions: string[] = []
  other.store.setState({
    me: member('bob'),
    token: save(east, 'bob').token,
    bootstrap: async () => {
      actions.push('bootstrap')
    },
    openServer: async () => {
      actions.push('open')
    },
  })
  const item = source()
    .get()
    .search({ ...clearFilter, text: 'bob' }).items[0]
  shown.store.setState({
    closeDialog: () => {
      other.lifetime.endSession()
      other.store.setState({ me: null, token: null, signedOut: true })
    },
  })
  item.open()
  expect(actions).toEqual([])
  expect(client.shown()).toBe(shown)
  expect(shown.store.getState().activeDialog).toBeNull()
})

test('ambiguous sessions and a channel removed during selection never redirect a shortcut', () => {
  const shown = setup()
  const other = testAccount('alice', west)
  const { token } = save(west, 'alice')
  const opens: string[] = []
  other.store.setState({
    me: member('alice'),
    token,
    servers: { garden: serverAnswer('garden', { channels: [textChannel(7)] }) },
    openServer: async name => {
      opens.push(name)
    },
  })
  const data = source()
  const item = data.get().search({ ...clearFilter, text: 'west.browser.test' }).items[0]
  expect(item.channels).toContain('c7')
  const replacement = testAccount('alice', west)
  replacement.store.setState({ token, me: member('alice') })
  expect(data.get().count).toBe(1)
  item.open()
  expect(client.shown()).toBe(shown)
  replacement.store.dispose()
  expect(data.get().count).toBe(2)
  shown.store.setState({
    closeDialog: () => other.store.setState({ servers: {} }),
  })
  item.open('7')
  expect(data.get().search({ ...clearFilter, text: '#c7' }).items).toEqual([])
  expect(client.shown()).toBe(shown)
  expect(opens).toEqual([])
})

test('the load list follows credential changes from other tabs and detaches cleanly', () => {
  setup()
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'window')
  const page = Object.assign(new EventTarget(), {
    location: new URL('https://client.browser.test'),
    localStorage: memoryStorage,
  })
  Object.defineProperty(globalThis, 'window', { value: page, configurable: true })
  own(descriptor, original => {
    if (original) Object.defineProperty(globalThis, 'window', original)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  const source = unloadedAccounts(false)
  const counts: number[] = []
  const stop = source.subscribe(() => counts.push(source.get().length))
  own(stop, off => off())
  expect(source.get()).toEqual([])
  const { key } = save(west, 'bob')
  const refresh = () => page.dispatchEvent(Object.assign(new Event('storage'), { key }))
  refresh()
  memoryStorage.removeItem(key)
  refresh()
  stop()
  refresh()
  expect(counts).toEqual([1, 0])
})

test('the server browser shows an explicit account load action with no identifying text in streamer mode', async () => {
  const { ServerBrowser } = await import('../../components/server_browser')
  const shown = setup()
  const other = parked()
  save(west, 'alice')
  const render = () =>
    renderToStaticMarkup(
      createElement(AccountProvider, {
        session: shown,
        children: createElement(ServerBrowser, { back: () => {} }),
      })
    )
  const html = render()
  expect(html).toContain('Load servers from')
  expect(html).toContain('west.browser.test')
  own(shown.store.getInitialState().streamer, streamer => {
    Object.assign(shown.store.getInitialState(), { streamer })
  })
  Object.assign(shown.store.getInitialState(), { streamer: true })
  const masked = render()
  expect(masked).toContain('Load servers from')
  expect(masked).not.toContain('alice')
  expect(masked).not.toContain('west.browser.test')
  other.store.setState({ authExpired: true })
  expect(render()).not.toContain('Load servers from')
})
