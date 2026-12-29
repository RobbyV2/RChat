import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelsSection, ChannelsSectionOf } from '../../components/channels_section'
import { ChannelAccess } from '../../components/p2p/p2p_server_roles'
import { peerChannelView, peerServerView } from './helpers/server_view'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { channelSettings, hostedChannelSettings } from '../place/channel_settings'
import { featureAt, isUnsupported } from '../place/feature'
import type { RChatState } from '../store_types'
import type { Channel, InstanceInfo } from '../types'
import { serverDetail, textChannel, user } from './fixtures'
import { contractWorld, placeContract, type ContractWorld } from './helpers/place_contract'

// Ann's side of a server or room she manages, with #deck and #dock, and what the side is asked.
const seat = (world: ContractWorld, calls: unknown[][]) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    const list = [
      { ...textChannel(1), name: 'deck', topic: 'the deck' },
      { ...textChannel(2), name: 'dock' },
      { ...textChannel(3), name: 'bridge', kind: 'voice', user_limit: 2 },
    ] as unknown as Channel[]
    account.store.setState({
      servers: {
        [world.server]: serverDetail(world.server, { channels: list, everyone_perms: 0n }),
      },
      me: {
        ...user('ann'),
        is_site_admin: true,
        servers: [{ name: world.server, is_admin: true }],
      },
      renameChannel: async (...a: unknown[]) => void calls.push(['rename', ...a]),
      createChannel: async (...a: unknown[]) => void calls.push(['create', ...a]),
      setMessageTimer: async (...a: unknown[]) => {
        calls.push(['timer', ...a])
        return null
      },
      setVoiceUserLimit: async (...a: unknown[]) => {
        calls.push(['limit', ...a])
        return null
      },
    } as unknown as Partial<RChatState>)
  } else if (place.kind === 'p2pRoom') {
    const ch = (id: string, name: string, topic = '') => ({
      id,
      name,
      kind: 'text',
      topic,
      pos: 0,
      cat: null,
    })
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: P.ManageChannels,
      owners: ['A'],
      members: [],
      categories: [],
      textOnlyChannels: true,
      channels: [
        ch('c1', 'deck', 'the deck'),
        ch('c2', 'dock'),
        { ...ch('c3', 'bridge'), kind: 'voice', userLimit: 2 },
      ],
      memberList: { hide: false, roles: null, channels: [] },
    } as unknown as ServerView
    const state = { servers: { [world.room]: view }, me: 'A' }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pServer, {
      editChannel: async (...a: unknown[]) => void calls.push(['rename', ...a]),
      addChannel: async (...a: unknown[]) => void calls.push(['create', ...a]),
    })
  }
  Object.assign(account.store.getInitialState(), account.store.getState())
  return featureAt(channelSettings, place)
}

placeContract(channelSettings, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no channel settings', () => {
      const here = seat(world(), [])
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'
  const open = (calls: unknown[][] = []) => {
    const here = seat(world(), calls)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }

  test('the channels are listed with their topics, and renames and new channels go to the side', async () => {
    const calls: unknown[][] = []
    const here = open(calls)
    const s = here.state.get()
    expect(here.state.get()).toBe(s)
    expect(s.canManage).toBe(true)
    expect(s.rows.map(r => [r.name, r.topic])).toEqual([
      ['deck', 'the deck'],
      ['dock', ''],
      ['bridge', ''],
    ])
    expect(s.rows[0].sensitive === null).toBe(!hosted)
    expect(await here.rename(s.rows[1].key, 'pier')).toBeNull()
    here.create('lounge', 'voice')
    expect(calls.map(c => c[0])).toEqual(['rename', 'create'])
  })

  const render = () => {
    const { account, app, place } = world().ann
    return renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <ChannelsSection place={place as never} />
        </P2pProvider>
      </AccountProvider>
    )
  }

  if (kind === 'p2pRoom') {
    test('the follower count uses Manage channels in the room, even with an empty channel mask', () => {
      open()
      const { app } = world().ann
      if (!app) throw new Error('Expected a P2P identity')
      const room = world().room
      const current = app.useP2p.getState().servers[room]
      const channels = [{ ...peerChannelView('c1', 'deck', 'text'), announcement: true }]
      Object.assign(app.p2pServer, {
        followingLists: () => ({ follows: [], followers: [{ id: 'one' }] }),
      })
      const as = (perms: number) => {
        const servers = { [room]: { ...current, channels, perms, owners: [] } }
        app.useP2p.setState({ servers })
        Object.assign(app.useP2p.getInitialState(), { servers })
        return render()
      }
      expect(as(P.ManageChannels)).toContain('Followers (1)')
      expect(as(0)).not.toContain('Followers (')
    })
  }

  test('one section draws either side with a participant limit only on voice channels', () => {
    open()
    const html = render()
    expect(html).toContain('data-channels-section')
    expect(html.match(/data-message-timer="channel"/g)).toHaveLength(2)
    expect(html).toContain('Messages in this channel')
    expect(html).toContain('Disappear after 5 minutes')
    expect(html).toContain('Timer off')
    expect(html).toContain('aria-label="Name of #deck"')
    expect(html).toContain('aria-label="New channel name"')
    expect(html.match(/Participant limit/g)).toHaveLength(1)
    expect(html).toContain('0 means no limit.')
    expect(html).toContain('max="25"')
  })

  test('a timer affects only the selected text channel', async () => {
    const calls: unknown[][] = []
    const here = open(calls)
    const [text, , voice] = here.state.get().rows
    expect(await here.setTimer(voice.key, 300)).toContain('text channel')
    expect(await here.setTimer('missing', 0)).toContain('text channel')
    expect(await here.setTimer(text.key, 300)).toBeNull()
    expect(calls).toEqual(
      hosted
        ? [['timer', world().server, 'channel', 1, 300]]
        : [['rename', world().room, 'c1', { disappear_seconds: 300 }, true]]
    )
  })

  test("a channel's permissions leave slow mode to its row, as on the other side", () => {
    const { account, app } = world().ann
    if (!app) return
    const deck = peerChannelView('c1', 'deck', 'text')
    const v = peerServerView(world().room, 'A', { perms: P.ManageChannels, channels: [deck] })
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <ChannelAccess v={v} c={deck} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-p2p-channel-access')
    expect(html.includes('Slow mode')).toBe(false)
  })

  if (kind === 'p2pRoom') {
    test('a narrow channel editor wraps the label separately from all three permission choices', () => {
      const { account, app } = world().ann
      const deck = peerChannelView('c1', 'deck', 'text')
      deck.over['r:retired'] = { allow: P.ViewChannel, deny: P.SendMessages }
      const v = peerServerView(world().room, 'A', { perms: P.ManageChannels, channels: [deck] })
      const html = renderToStaticMarkup(
        <AccountProvider session={account}>
          <P2pProvider identity={app}>
            <ChannelAccess v={v} c={deck} />
          </P2pProvider>
        </AccountProvider>
      )
      expect(html).toContain('aria-label="Add role"')
      expect(html).not.toContain('min-w-48')
      expect(html.match(/data-perm="[^"]+"[^>]*flex-wrap/g)).toHaveLength(2)
      expect(html.match(/role="group"[^>]+data-icon-actions/g)).toHaveLength(2)
      expect(html).toMatch(/aria-label="Allow View channels"[^>]*aria-pressed="true"/)
      expect(html).toMatch(/aria-label="Deny Send messages"[^>]*aria-pressed="true"/)
    })
  }

  test('saving checks the latest site maximum, target kind and manage permission', async () => {
    const calls: unknown[][] = []
    const here = open(calls)
    const { account, place } = world().ann
    account.store.setState({ instance: { limits: { voice_room_max: 3 } } as InstanceInfo })
    const row = here.state.get().rows[2]
    expect(row.userLimit).toBe(2)
    expect(here.state.get().maxUserLimit).toBe(3)
    for (const n of [-1, 1.5, 4, NaN])
      expect(await here.setUserLimit(row.key, n)).toContain('0 to 3')
    expect(await here.setUserLimit(here.state.get().rows[0].key, 1)).toContain('voice channel')
    expect(calls).toEqual([])
    expect(await here.setUserLimit(row.key, 3)).toBeNull()
    expect(await here.setUserLimit(row.key, 0)).toBeNull()
    expect(calls).toEqual(
      hosted
        ? [
            ['limit', world().server, 3, 3],
            ['limit', world().server, 3, 0],
          ]
        : [
            ['rename', world().room, 'c3', { userLimit: 3 }, true],
            ['rename', world().room, 'c3', { userLimit: 0 }, true],
          ]
    )
    if (place.kind === 'p2pRoom') {
      const view = place.app.useP2p.getState().servers[world().room]
      const servers = { [world().room]: { ...view, perms: 0, owners: [] } }
      place.app.useP2p.setState({ servers })
      Object.assign(place.app.useP2p.getInitialState(), { servers })
    } else {
      account.store.setState({ me: null })
      Object.assign(account.store.getInitialState(), { me: null })
    }
    expect(await here.setUserLimit(row.key, 1)).toContain('Manage channels')
    expect(await here.setTimer(here.state.get().rows[0].key, 300)).toContain('Manage channels')
    expect(render()).not.toContain('Participant limit')
    expect(calls).toHaveLength(2)
  })
})

test('a list over a copy of a server reads the copy, tells its page of a change and opens no features', async () => {
  const world = contractWorld('hostedServer')
  const { account, place } = world.ann
  const calls: unknown[][] = []
  account.store.setState({
    servers: {},
    me: { ...user('ann'), is_site_admin: true, servers: [] },
    renameChannel: async (...a: unknown[]) => void calls.push(['rename', ...a]),
    createCategory: async (...a: unknown[]) => void calls.push(['category', ...a]),
  } as unknown as Partial<RChatState>)
  Object.assign(account.store.getInitialState(), account.store.getState())
  let copy = serverDetail(world.server, {
    channels: [{ ...textChannel(4), name: 'quay' }] as unknown as Channel[],
  })
  let told = 0
  const here = hostedChannelSettings(account, world.server, {
    read: () => copy,
    after: () => void told++,
  })
  expect(here.state.get().rows.map(r => r.name)).toEqual(['quay'])
  expect(here.state.get().canManage).toBe(true)
  expect(here.state.get().inSettings).toBe(false)
  expect(await here.rename('4', 'wharf')).toBeNull()
  expect(calls).toEqual([['rename', 4, 'wharf']])
  expect(told).toBe(1)
  here.reread()
  expect(told).toBe(2)
  copy = { ...copy, channels: [{ ...textChannel(4), name: 'wharf' }] as unknown as Channel[] }
  expect(here.state.get().rows.map(r => r.name)).toEqual(['wharf'])
  const html = renderToStaticMarkup(
    <AccountProvider session={account}>
      <ChannelsSectionOf place={place as never} settings={here} />
    </AccountProvider>
  )
  expect(html).toContain('aria-label="Name of #wharf"')
  expect(html).toContain('Permissions')
  expect(html).not.toContain('Features')
  const own = featureAt(channelSettings, place)
  expect(!isUnsupported(own) && own.state.get().ready).toBe(false)
})
