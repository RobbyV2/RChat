import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelsSection } from '../../components/channels_section'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { channelSettings } from '../place/channel_settings'
import { featureAt, isUnsupported } from '../place/feature'
import type { RChatState } from '../store_types'
import type { Channel } from '../types'
import { serverDetail, textChannel, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'

// Ann's side of a server or room she manages, with #deck and #dock, and what the side is asked.
const seat = (world: ContractWorld, calls: unknown[][]) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    const list = [
      { ...textChannel(1), name: 'deck', topic: 'the deck' },
      { ...textChannel(2), name: 'dock' },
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
      channels: [ch('c1', 'deck', 'the deck'), ch('c2', 'dock')],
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
    ])
    expect(s.rows[0].sensitive === null).toBe(!hosted)
    expect(await here.rename(s.rows[1].key, 'pier')).toBeNull()
    here.create('lounge', 'voice')
    expect(calls.map(c => c[0])).toEqual(['rename', 'create'])
  })

  test('one section draws either side', () => {
    open()
    const { account, app, place } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <ChannelsSection place={place as never} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-channels-section')
    expect(html).toContain('aria-label="Name of #deck"')
    expect(html).toContain('aria-label="New channel name"')
  })
})
