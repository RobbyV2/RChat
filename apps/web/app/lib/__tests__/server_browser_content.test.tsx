import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { Blocks, InviteBlocks } from '../../components/server_browser/blocks'
import type { InstalledApp } from '../apps/installed'
import { appTemplates } from '../apps/templates'
import { AccountProvider } from '../client/react'
import type { Shown } from '../e2ee/content'
import type { Inner } from '../e2ee/envelope'
import type { P2pMessage } from '../p2p/dm'
import { HostedServer, P2pRoom } from '../place/place'
import { add, candidate, changeBlock } from '../server_browser/draft'
import { appTiles, tilesFor, type AppTiles } from '../server_browser/apps'
import { peerLine, snippetsFor, voiceFaces } from '../server_browser/content'
import {
  initialPreview,
  parseLayout,
  publicLayout,
  sameLayout,
  visibleBlocks,
  type PreviewLayout,
  type PreviewFacts,
} from '../server_browser/preview'
import { cardWrite, NO_ABOUT } from '../server_about'
import { ChannelPermBit, type Message } from '../types'
import { drain, me, msg, summary, textChannel, serverAnswer } from './fixtures'
import { readyLoad } from './helpers/loads'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { createPeerFixture } from './peer_fixture'
import { testAccount } from './test_account'

const layout: PreviewLayout = {
  v: 1,
  blocks: [
    { kind: 'note', audience: 'invite', text: 'Everyone welcome' },
    { kind: 'app', audience: 'members', app: 7 },
    { kind: 'channel', audience: 'members', id: '1', snippet: true },
    { kind: 'voice', audience: 'members' },
  ],
}
const readable =
  ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory | ChannelPermBit.ViewMembers
function hosted() {
  const account = testAccount('reader', 'https://content.test')
  const club = serverAnswer('club', {
    my_perms: readable,
    channels: [
      { ...textChannel(1), name: 'library', my_perms: readable },
      { ...textChannel(2), kind: 'voice', my_perms: readable },
    ],
  })
  account.store.setState(s => ({
    me: me('reader', { servers: [summary('club')] }),
    guest: false,
    servers: { club },
    settings: { ...s.settings, member_lists: true, workspace_apps: true, calls: true },
    messages: { c1: [msg(1, { content: 'hello ||secret|| now' })] },
  }))
  const place = HostedServer.open(account, 'club')
  return { account, club, place }
}

test('only grant-independent owner words reach invite serialization and invite rendering', () => {
  expect(parseLayout(layout)).toEqual(layout)
  const guest = publicLayout(layout)
  expect(guest.blocks).toEqual([layout.blocks[0]])
  const printed = cardWrite(NO_ABOUT, { before: initialPreview, layout }, publicLayout)
  expect(printed.preview.layout).toEqual(guest)
  expect(printed.members?.layout).toEqual(layout)
  for (const block of [
    { kind: 'app', audience: 'invite', app: 7 },
    { kind: 'app', audience: 'members', app: 0 },
    { kind: 'app', audience: 'members', app: 1.5 },
    { kind: 'app', audience: 'members', app: 7, title: 'Authored title' },
    { kind: 'channel', audience: 'members', id: '1', snippet: 'Authored content' },
    { kind: 'channel', audience: 'invite', id: '1', snippet: true },
  ])
    expect(parseLayout({ v: 1, blocks: [block] })).toBeNull()
  let reads = 0
  const facts: PreviewFacts = {
    description: null,
    counts: { members: 8, online: 4 },
    voice: 2,
    channels: new Map([['1', { name: 'library', kind: 'text' }]]),
    snippet: () => {
      ++reads
      return undefined
    },
    speakers: () => {
      ++reads
      return undefined
    },
    get apps() {
      ++reads
      return undefined
    },
  }
  expect(visibleBlocks(layout, facts, 'invite', s => s)).toEqual([
    { kind: 'note', text: 'Everyone welcome' },
  ])
  expect(reads).toBe(0)
  const html = renderToStaticMarkup(<InviteBlocks layout={layout} description={null} />)
  expect(html).toContain('Everyone welcome')
  expect(html).not.toContain('library')
  expect(html).not.toContain('in voice')
  const channel = layout.blocks[2]
  if (channel.kind !== 'channel') throw new Error('Missing channel')
  const without = changeBlock(layout, channel, { ...channel, snippet: undefined })
  expect(candidate(without)?.blocks[2]).toEqual({ kind: 'channel', audience: 'members', id: '1' })
  expect(sameLayout(layout, without)).toBe(false)
  const plain: PreviewLayout = { v: 1, blocks: [] }
  expect(add(plain, 'app', [])).toBe(plain)
  expect(add(plain, 'app', [], 7).blocks[0]).toEqual(layout.blocks[1])
})

test('hosted snippets use only the current readable window, hide spoilers and revoke instantly', () => {
  const { place, account, club } = hosted()
  const snippet = snippetsFor(place)('1')!
  expect(snippet.get()).toContain('hello')
  expect(snippet.get()).not.toContain('secret')
  const row = (patch: Partial<Message>) =>
    account.store.setState({ messages: { c1: [msg(1, patch)] } })
  for (const patch of [
    { unreadable: true },
    { expires_at: 99 },
    { no_previews: true },
    { thread_root_id: 2 },
    { dm_id: 7 },
    { channel_id: 9 },
    { id: -1 },
  ]) {
    row(patch)
    expect(snippet.get()).toBeNull()
  }
  row({ content: 'About the club' })
  account.store.setState({ blocked: { alice: true } })
  expect(snippet.get()).toBeNull()
  account.store.setState({ blocked: {}, staffOpen: [1] })
  expect(snippet.get()).toBeNull()
  account.store.setState({ staffOpen: [], streamer: true })
  expect(snippet.get()).toBeNull()
  account.store.setState({
    streamer: false,
    servers: {
      club: { ...club, channels: [{ ...textChannel(1), my_perms: ChannelPermBit.ViewChannels }] },
    },
  })
  expect(snippet.get()).toBeNull()
  account.store.setState({ servers: { club }, channelLabelEpoch: 2 })
  expect(snippet.get()).toBeNull()
})

test('sealed text can only come from the viewer’s current local decryption', () => {
  const { place, account } = hosted()
  const text = 'Opened on this device'
  const opened: Shown = {
    kind: 'ok',
    text,
    inner: { k: 'msg', text } as unknown as Inner,
    mismatch: false,
  }
  const encrypted = msg(1, {
    content: 'Never fall back to this',
    e2ee: {
      device: 'd',
      env: '',
      epoch: 1,
      expires_at: null,
      frank: '',
      group: 'g',
      media: null,
      sender_leaf: 1,
      timer: 0,
    },
  })
  account.store.setState({ messages: { c1: [encrypted] } })
  const snippet = snippetsFor(place)('1')!
  expect(snippet.get()).toBeNull()
  account.store.setState(s => ({ e2ee: { ...s.e2ee, shown: { 1: opened } } }))
  expect(snippet.get()).toBe(text)
  account.store.setState(s => ({
    e2ee: { ...s.e2ee, shown: { 1: { ...opened, mismatch: true } } },
  }))
  expect(snippet.get()).toBeNull()
  account.store.setState(s => ({ e2ee: { ...s.e2ee, shown: {} } }))
  expect(snippet.get()).toBeNull()
})

test('P2P snippets use the named local identity and discard stale or hidden rows', async () => {
  const account = testAccount('sam')
  const peer = createPeerFixture(account, 'sam')
  const channel = peerChannelView('talk', 'Talk', 'text')
  const room = peerServerView('club', 'reader', { channels: [channel] })
  peer.useP2p.setState({ account: 'sam', me: 'reader', enabled: true, servers: { club: room } })
  const row = { sender: 'author', body: 'Evening ||private||', ts: 10 } as P2pMessage
  const show = (patch: Partial<P2pMessage>) =>
    peerLine({ ...row, ...patch }, new Set(), text => text)
  for (const patch of [
    { expiresAt: 54 },
    { unavailable: true },
    { unreadable: true },
    { pending: true },
    { removed: true },
    { slowHidden: true },
    { thread: 'root' },
  ])
    expect(show(patch)).toBeNull()
  expect(peerLine(row, new Set(['author']), text => text)).toBeNull()
  const late = Promise.withResolvers<P2pMessage[]>()
  const calls: unknown[] = []
  peer.p2pRecent = async (r, c) => {
    calls.push([r, c])
    return calls.length === 1 ? [row] : late.promise
  }
  const line = snippetsFor(P2pRoom.open(peer, 'club'))('talk')!
  expect(calls).toHaveLength(0)
  const stop = line.subscribe(() => {})
  try {
    await drain()
    expect(calls).toEqual([['club', 'talk']])
    const second = snippetsFor(P2pRoom.open(peer, 'club'))('talk')!
    expect(second).toBe(line)
    const leave = second.subscribe(() => {})
    leave()
    expect(calls).toHaveLength(1)
    expect(line.get()).toContain('Evening')
    expect(line.get()).not.toContain('private')
    peer.useP2p.setState({ servers: { club: { ...room, seq: 1 } } })
    expect(line.get()).toBeNull()
    peer.useP2p.setState({ me: 'different-key' })
    late.resolve([row])
    await drain()
    expect(line.get()).toBeNull()
  } finally {
    stop()
  }
})

test('the app tile is bound to the member’s own enabled installation', () => {
  const { place, account, club } = hosted()
  const app: InstalledApp = {
    id: 7,
    server: 'club',
    state: 'on',
    can_manage: false,
    revision: 1,
    definition: appTemplates[0],
  }
  const tiles = tilesFor(
    [
      app,
      { ...app, id: 3, state: 'paused' },
      { ...app, id: 4, server: 'other' },
      { ...app, id: 6, dm: 9 },
    ],
    'club'
  )
  expect(tiles).toEqual([{ id: 7, title: app.definition.name }])
  expect(appTiles(place)).not.toBeUndefined()
  const ready = readyLoad(tiles)
  const apps: AppTiles = {
    get: () => ready,
    subscribe: () => () => {},
    refresh() {},
    retry() {},
    change() {},
  }
  const draw = (id: number) =>
    renderToStaticMarkup(
      <AccountProvider session={account}>
        <Blocks blocks={[{ kind: 'app', app: id, apps }]} openApp={() => {}} />
      </AccountProvider>
    )
  expect(draw(7)).toContain(app.definition.name)
  expect(draw(3)).not.toContain(app.definition.name)
  account.store.setState({ servers: { club: { ...club, seal: { ...club.seal, on: true } } } })
  expect(appTiles(place)).toBeUndefined()
  account.store.setState({ servers: { club }, me: me('reader') })
  expect(appTiles(place)).toBeUndefined()
})

test('voice pictures follow channel and member-list access even where the voice count is known', () => {
  const { account, place, club } = hosted()
  account.store.setState({ voiceUsers: { 2: ['reader', 'bob', 'cam', 'dan'] } })
  const shown = new Map([['2', true]])
  expect(voiceFaces(place, shown)?.people).toHaveLength(3)
  expect(voiceFaces(place, new Map())).toBeUndefined()
  account.store.setState({ blocked: { reader: true, bob: true, cam: true, dan: true } })
  expect(voiceFaces(place, shown)).toBeUndefined()
  account.store.setState({
    blocked: {},
    servers: {
      club: { ...club, channels: [{ ...club.channels[1], my_perms: ChannelPermBit.ViewChannels }] },
    },
  })
  expect(voiceFaces(place, shown)).toBeUndefined()
  account.store.setState(s => ({
    servers: { club },
    settings: { ...s.settings, member_lists: false },
  }))
  expect(voiceFaces(place, shown)).toBeUndefined()
})
