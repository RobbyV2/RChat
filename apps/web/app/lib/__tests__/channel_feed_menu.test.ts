import { beforeAll, expect, test } from 'bun:test'
import { registerAppActions } from '../actions'
import { ctxFor, paletteCtx } from '../actions/ctx'
import { menuItems, openActionMenu } from '../actions/menu'
import { paletteCommands } from '../actions/palette'
import { runAction } from '../actions/registry'
import { channelChoices, setChannelChoice } from '../channel_feed/choices'
import { MAX_CHANNELS } from '../channel_feed/history'
import { client } from '../client/client'
import { feedRequest } from '../profile_posts/open_feed'
import { Secret } from '../secret'
import { ChannelPermBit, type Channel } from '../types'
import { channelTarget } from '../viewing'
import { me, memoryStorage, serverAnswer, summary, textChannel } from './fixtures'
import { own } from './helpers/fixture'
import { seedPeer } from './helpers/peer_place'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

beforeAll(registerAppActions)

const source = { server: 'garden', channel: 2 }
const channel = (id: number): Channel => ({
  ...textChannel(id),
  my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
})

function setup() {
  const account = testAccount('alice', 'https://feed-menu.test')
  own(client.shown, restore => (client.shown = restore))
  client.shown = () => account
  account.mode = 'shown'
  const token = Secret.of('fixture')
  account.api.setToken(token)
  const { store } = account
  const target = { kind: 'channel', server: source.server, channel: channel(2) } as const
  const update = (changes: Partial<Channel>) =>
    store.setState({
      servers: {
        garden: serverAnswer('garden', { channels: [channel(1), { ...channel(2), ...changes }] }),
      },
    })
  store.setState(s => ({
    token,
    me: me('alice', { servers: [summary('garden')] }),
    settingsLoaded: true,
    settings: { ...s.settings, profile_posts: true, social_feed: true },
    home: false,
    view: { kind: 'channel', server: 'garden', channelId: 1 },
  }))
  update({})
  own(account, () => {
    store.getState().closeContextMenu()
    memoryStorage.removeItem(
      account.conn.scoped('rchat_channel_feed:' + JSON.stringify([account.conn.origin, 'alice']))
    )
  })
  const context = () => ctxFor(store.getState(), target, 'menu', account)
  const labels = () => menuItems(context()).map(i => i.label)
  return { account, store, context, target, labels, update, choices: channelChoices(account) }
}

test('the channel menu changes only its target and offers to open Feed', async () => {
  const { account, store, context, labels, choices, update } = setup()
  for (const kind of [{}, { announcement: true }, { follows: { live: 1, paused: 0, ended: 0 } }]) {
    update(kind)
    expect(labels()).toContain('Show in Feed')
  }
  const result = await runAction('channel_show_in_feed', context())
  expect(result).toMatchObject({ kind: 'ok', open: { label: 'Open Feed' } })
  expect(choices.get()).toEqual([source])
  expect(store.getState().view).toEqual({ kind: 'channel', server: 'garden', channelId: 1 })
  expect(labels()).toContain('Remove from Feed')
  expect(labels()).not.toContain('Show in Feed')
  if (typeof result === 'boolean') throw new Error('Missing Feed shortcut')
  store.setState({
    goHome: destination =>
      store.setState({ home: true, view: null, feedOpen: destination === 'feed' }),
  })
  result.open!.run()
  expect(feedRequest(account).get()?.section).toBe('channels')
  await runAction('channel_remove_from_feed', context())
  expect(choices.get()).toEqual([])
})

test('an open menu tracks changes and an old Show action cannot remove a channel', async () => {
  const { account, store, context, target, choices, update } = setup()
  const rows = () => store.getState().contextMenu?.items.map(item => item.label) ?? []
  openActionMenu(0, 0, target, {}, account)
  const held = context()
  expect(rows()).toContain('Show in Feed')
  const sensitivity = channelTarget(
    'alice',
    'instance',
    source.server,
    target.channel,
    account.conn
  )
  account.viewing.markPersonally(sensitivity, true)
  expect(rows()).not.toContain('Show in Feed')
  account.viewing.markPersonally(sensitivity, false)
  expect(rows()).toContain('Show in Feed')
  expect(setChannelChoice(account, source, true)).toBeNull()
  expect(rows()).toContain('Remove from Feed')
  expect(await runAction('channel_show_in_feed', held)).toBe(false)
  expect(choices.get()).toEqual([source])
  update({ sensitive: true })
  expect(rows()).not.toContain('Remove from Feed')
})

test('sensitive, unavailable and history-restricted channels stay out of the menu', async () => {
  const { account, store, context, labels, choices, update, target } = setup()
  const held = context()
  for (const change of [
    { sensitive: true },
    { kind: 'voice' },
    { kind: 'forum' },
    { my_perms: null },
    { my_perms: 0n, restrict_view: true },
    { my_perms: ChannelPermBit.ViewChannels },
    { my_perms: ChannelPermBit.ReadHistory },
  ] as const) {
    update(change)
    expect(labels()).not.toContain('Show in Feed')
    expect(await runAction('channel_show_in_feed', held)).toBe(false)
  }
  update({})
  const sensitive = channelTarget('alice', 'instance', source.server, target.channel, account.conn)
  account.viewing.markPersonally(sensitive, true)
  expect(labels()).not.toContain('Show in Feed')
  account.viewing.markPersonally(sensitive, false)
  store.setState({ me: me('alice') })
  expect(labels()).not.toContain('Show in Feed')
  store.setState({ servers: {} })
  expect(await runAction('channel_show_in_feed', held)).toBe(false)
  expect(choices.get()).toEqual([])
})

test('a hidden, disabled, guest or background account cannot change the Feed', async () => {
  const { store, context, labels, choices } = setup()
  const held = context()
  const before = store.getState()
  for (const change of [
    { streamer: true },
    { guest: true },
    { token: null },
    { authExpired: true },
    { settings: { ...before.settings, social_feed: false } },
  ]) {
    store.setState({ ...before, ...change })
    expect(labels()).not.toContain('Show in Feed')
    expect(await runAction('channel_show_in_feed', held)).toBe(false)
  }
  store.setState(before)
  const other = testAccount('other')
  client.shown = () => other
  expect(labels()).not.toContain('Show in Feed')
  expect(await runAction('channel_show_in_feed', held)).toBe(false)
  expect(choices.get()).toEqual([])
})

test('the keyboard command uses the active hosted channel and expires on navigation', async () => {
  const { account, store, choices } = setup()
  const pick = () =>
    paletteCommands(paletteCtx(store.getState(), account)).find(row => row.title === 'Show in Feed')
  const held = pick()!
  expect(held).toBeDefined()
  store.setState({ view: { kind: 'channel', server: 'garden', channelId: 2 } })
  await held.run()
  expect(choices.get()).toEqual([])
  await pick()!.run()
  expect(choices.get()).toEqual([source])
})

test('a peer view cannot act on the hosted channel underneath', async () => {
  const { account, store, context, labels, choices } = setup()
  const held = context()
  const app = createPeerFixture(account, 'alice')
  seedPeer(app, { account: 'alice', home: true })
  expect(account.identities.coversView()).toBe(true)
  expect(labels()).not.toContain('Show in Feed')
  expect(
    paletteCommands(paletteCtx(store.getState(), account)).map(item => item.title)
  ).not.toContain('Show in Feed')
  expect(await runAction('channel_show_in_feed', held)).toBe(false)
  expect(choices.get()).toEqual([])
})

test('a full channel selection reports the refusal and keeps the existing choices', async () => {
  const { account, store, context, choices } = setup()
  const others = Array.from({ length: MAX_CHANNELS }, (_, i) => channel(i + 3))
  store.setState({
    servers: { garden: serverAnswer('garden', { channels: [channel(2), ...others] }) },
  })
  for (const c of others)
    expect(setChannelChoice(account, { server: 'garden', channel: c.id }, true)).toBeNull()
  const previous = choices.get()
  expect(await runAction('channel_show_in_feed', context())).toMatchObject({
    kind: 'error',
    text: expect.stringContaining(String(MAX_CHANNELS)),
  })
  expect(choices.get()).toEqual(previous)
})
