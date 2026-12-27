import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ServerBrowser } from '../../components/server_browser'
import { registerAppActions } from '../actions'
import { addAccount, addInstance, parseBook } from '../client/book'
import { client } from '../client/client'
import { homeActors } from '../client/home_actors'
import { AccountProvider } from '../client/react'
import { switcherSession } from '../client/switch_actor'
import { liveSwitcherRows } from '../client/switcher_rows'
import { layoutSetting } from '../nav_layout'
import { notifySetting } from '../notify'
import { newDownload } from '../offline/download'
import { Secret } from '../secret'
import { clearFilter } from '../server_browser/catalog'
import { downloadedServers } from '../server_browser/offline'
import { browserSetting } from '../server_browser/preferences'
import { browserSource } from '../server_browser/source'
import { cardRows, detailQueue } from '../server_browser/window'
import { drain, me, summary, serverAnswer, textChannel, msg } from './fixtures'
import { own } from './helpers/fixture'
import { testAccount } from './test_account'
import { ChannelPermBit } from '../types'

function setup(n = 3) {
  const previous = client.book.getState()
  const shown = client.shown()
  const one = testAccount('garden', 'https://one.grid.test')
  const two = testAccount('garden', 'https://two.grid.test')
  own(previous, saved => {
    client.show(shown, 'none')
    client.book.setState(saved, true)
    for (const account of [one, two]) {
      browserSetting.clear(account.conn, 'garden', null)
      layoutSetting.clear(account.conn, 'garden')
      notifySetting.clear(account.conn, 'garden')
    }
  })
  let book = parseBook(null)
  for (const account of [one, two]) {
    const { origin, host } = account.conn
    book = addAccount(
      addInstance(book, { origin, id: host, name: 'Community' }),
      origin,
      { username: 'garden', display: null, avatar: null, added: 2, connect: true, identities: [] },
      one.conn.origin
    )
    const servers = Array.from({ length: n }, (_, i) => ({
      ...summary('garden' + i, { display_name: 'Garden ' + i, description: 'Seed library ' + i }),
      joined_at: account === one ? i + 1 : i + 100,
    }))
    account.store.setState({
      me: me('garden', { servers }),
      guest: false,
      token: Secret.of('fixture'),
    })
    Object.assign(account.store.getInitialState(), account.store.getState())
  }
  client.book.setState(book, true)
  client.show(one, 'none')
  const actors = homeActors(liveSwitcherRows().groups, undefined, switcherSession)
  const source = () => browserSource(actors, false)
  const render = () =>
    renderToStaticMarkup(
      <AccountProvider session={one}>
        <ServerBrowser back={() => {}} />
      </AccountProvider>
    )
  return { one, two, source, render }
}

test('a virtualized first paint keeps search global across accounts and unmounted cards', () => {
  const { source, render } = setup(200)
  const page = source().get()
  expect(page.count).toBe(400)
  const html = render()
  expect(html).toContain('400 results')
  expect(html.match(/data-server-card=/g)).toHaveLength(32)
  expect(html).toContain('aria-setsize="400"')
  expect(html).not.toContain('Seed library 199')
  const both = page.search({ ...clearFilter, text: 'garden199 Seed library' })
  expect(both.items).toHaveLength(2)
  expect(both.instances.size).toBe(2)
  const match = page.search({ ...clearFilter, instance: 'two.grid.test', text: 'garden199' })
  expect(match.items).toHaveLength(1)
  expect(match.items[0].account).toContain('two.grid.test')
  expect(page.search({ ...clearFilter, order: 'joined' }).items[0].joinedAt).toBe(299)
})

test('the window honors actual row heights, grid gaps and an incomplete tail', () => {
  const rows = cardRows(
    1001,
    4,
    new Map([
      [0, 300],
      [1, 180],
    ]),
    12
  )
  expect(rows.offset(8)).toBe(504)
  expect(rows.range(0, 780).start).toBe(0)
  const center = rows.range(rows.offset(403), 800)
  expect(center.start % 4).toBe(0)
  expect(center.before).toBe(rows.offset(center.start) - 12)
  expect(center.end - center.start).toBeLessThan(45)
  expect(rows.range(rows.offset(1000), 500).end).toBe(1001)
  expect(rows.range(rows.offset(1000), 500).after).toBe(0)
  expect(cardRows(24, 1, new Map(), 8).range(0, 500).end).toBe(24)
})

test('scrolling discards pending detail requests and never starts more than four at once', async () => {
  const load = detailQueue()
  const starts: string[] = []
  const first = Promise.withResolvers<void>()
  const jobs = Array.from({ length: 50 }, (_, i) => ({
    key: String(i),
    loadDetails: async () => {
      starts.push(String(i))
      await first.promise
    },
  }))
  load(jobs)
  expect(starts).toEqual(['0', '1', '2', '3'])
  load(jobs.slice(47))
  first.resolve()
  await drain()
  expect(starts).toEqual(['0', '1', '2', '3', '47', '48', '49'])
  load(jobs.slice(47))
  expect(starts).toHaveLength(7)
})

test('offline cards use cached summaries and make no detail, page or login request', async () => {
  const { one, two, source, render } = setup()
  const before = Object.getOwnPropertyDescriptor(globalThis, 'navigator')
  Object.defineProperty(globalThis, 'navigator', { configurable: true, value: { onLine: false } })
  own(before, value => {
    if (value) Object.defineProperty(globalThis, 'navigator', value)
    else Reflect.deleteProperty(globalThis, 'navigator')
  })
  let calls = 0
  for (const account of [one, two])
    account.store.setState({
      serversMore: true,
      discoverChannels: async () => {
        ++calls
      },
      loadMoreServers: async () => {
        ++calls
      },
      bootstrap: async () => {
        ++calls
      },
    })
  const data = source().get()
  const result = data.search({ ...clearFilter, text: 'seed library two.grid.test' })
  expect(result.items).toHaveLength(3)
  for (const card of result.items) await card.loadDetails?.()
  for (const page of data.more) await page.load()
  const html = render()
  expect(html).toContain('Offline. Showing servers')
  expect(html).not.toContain('Load channels and counts')
  expect(calls).toBe(0)
  expect(client.shown()).toBe(one)
})

test('cold start groups only readable server downloads and never searches DM or sensitive labels', () => {
  const channel = newDownload(
    { scope: 'c:1', label: 'Café lounge', server: 'garden', sensitive: false },
    1,
    0,
    null
  )
  const rows = [
    channel,
    { ...channel, scope: 'c:2' as const, label: 'Other room' },
    { ...channel, scope: 'c:3' as const, denied: true, label: 'Banned' },
    { ...channel, scope: 'c:4' as const, sensitive: true, label: 'Private' },
    { ...channel, scope: 'd:2' as const, server: null, label: 'Direct' },
  ]
  expect(downloadedServers(rows, '')[0].channels).toHaveLength(2)
  expect(downloadedServers(rows, 'garden CAFE')[0].channels).toEqual([channel])
  for (const term of ['banned', 'private', 'direct'])
    expect(downloadedServers(rows, term)).toEqual([])
})

test('folder edits and custom order stay with the selected account, preserving hidden siblings', () => {
  const { one, two, source } = setup()
  const browser = source()
  const query = { ...clearFilter, instance: 'two.grid.test', order: 'custom' as const }
  const current = () => browser.get().search(query).items
  const [a, b, c] = current()
  expect(c.move(a.key, false)).toBeNull()
  expect(current().map(card => String(card.title))).toEqual(['Garden 2', 'Garden 0', 'Garden 1'])
  expect(b.mark('hidden', true)).toBeNull()
  const picker = a.organize!()!
  expect(picker.destinations.map(d => d.label)).toEqual(['New folder with Garden 2'])
  picker.destinations[0].apply()
  const folder = current()[0].organize?.()
  folder?.rename?.('Growers')
  expect(browser.get().search({ ...query, text: 'Growers' }).items).toHaveLength(2)
  expect(one.store.getState().layout.servers).toEqual([])
  expect(source().get().search(query).items[0].key).toBe(c.key)
  expect(client.shown()).toBe(one)
  two.lifetime.endSession()
  expect(c.move(a.key, true)).toContain('no longer')
  const old = two.store.getState().layout
  folder?.rename?.('Should not change')
  expect(two.store.getState().layout).toBe(old)
})

test('active remote memberships keep holder, counts and current browser identity distinct', () => {
  const { one, two, source } = setup()
  two.store.setState(s => ({ settings: { ...s.settings, fed: true, fed_servers_out: 'any' } }))
  const browser = source()
  const feed = browser.get().feeds.find(f => f.actor.account === two)!
  const row = {
    server: 'garden0',
    host: 'holder.example',
    joined_at: 300,
    unread: 7,
    mentions: 3,
    state: 'active',
    channels: null,
    reason: null,
  }
  const retire = feed.publish([
    row,
    { ...row, server: 'old', state: 'removed' },
    { ...row, server: 'other', state: 'banned' },
  ])
  const cards = browser
    .get()
    .search({ ...clearFilter, source: 'remote', text: 'holder.example garden0' }).items
  expect(cards).toHaveLength(1)
  expect(cards[0].pings).toBe(3)
  expect(cards[0].account).toContain('two.grid.test')
  expect(browser.get().count).toBe(7)
  retire()
  cards[0].open()
  expect(client.shown()).toBe(one)
  expect(browser.get().count).toBe(6)
})

test('cached activity sort and quick mute act on the authorized holder only', async () => {
  registerAppActions()
  const { source, one, two } = setup()
  const voice = {
    ...textChannel(1),
    my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
  }
  two.store.setState({
    servers: { garden2: serverAnswer('garden2', { channels: [voice] }) },
    messages: { c1: [msg(49, { content: 'Activity', created_at: 2000 })] },
  })
  const browser = source()
  const card = browser.get().search({ ...clearFilter, order: 'activity' }).items[0]
  expect(card.activity).toBe(2000)
  expect(card.account).toContain('two.grid.test')
  card.quick?.('mute')
  await drain()
  expect(
    browser
      .get()
      .search({ ...clearFilter, focus: 'muted' })
      .items.map(s => s.key)
  ).toEqual([card.key])
  expect(client.shown()).toBe(one)
})

test('a workspace shortcut selects its installation and rechecks the viewer after opening', async () => {
  const { one, two, source } = setup()
  const details = serverAnswer('garden1', { channels: [textChannel(1)] })
  const preview = {
    revision: 1,
    layout: { v: 1, blocks: [{ kind: 'app', audience: 'members', app: 42 }] },
  }
  const opened: string[] = []
  two.store.setState(s => ({
    settings: { ...s.settings, workspace_apps: true },
    servers: { garden1: Object.assign(details, { preview }) },
    openServer: async server => {
      opened.push(server)
      two.store.setState({ view: { kind: 'channel', server, channelId: 1 } })
    },
  }))
  const browser = source()
  const card = browser.get().search({ ...clearFilter, text: 'garden1 two.grid.test' }).items[0]
  card.openApp!(41)
  expect(client.shown()).toBe(one)
  card.openApp!(42)
  await drain()
  expect(client.shown()).toBe(two)
  expect(opened).toEqual(['garden1'])
  expect(two.store.getState().activeDialog).toEqual({
    kind: 'app_preview',
    workspace: true,
    server: 'garden1',
    appId: 42,
  })
  two.store.setState({ activeDialog: null })
  card.openApp!(42)
  two.store.setState(s => ({ settings: { ...s.settings, workspace_apps: false } }))
  await drain()
  expect(two.store.getState().activeDialog).toBeNull()
  expect(
    browser.get().search({ ...clearFilter, text: 'garden1 two.grid.test' }).items[0].openApp
  ).toBeUndefined()
})
