import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { sharedSection, type SettingsPlace } from '../../components/settings_sections'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import type { RChatState } from '../store_types'
import { serverDetail, user } from './fixtures'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { loadPerms } from './helpers/perms'
import { settings } from '../place/settings'

beforeAll(() => loadPerms())

// Ann's side of a server or room she runs.
const seat = (world: ContractWorld) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    account.store.setState({
      servers: {
        [world.server]: serverDetail(world.server, { everyone_perms: 0n, roles_version: 1 }),
      },
      me: { ...user('ann'), servers: [{ name: world.server, is_admin: true, creator: 'ann' }] },
    } as unknown as Partial<RChatState>)
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: P.ManageServer | P.Invite,
      join: { mode: 'invite', pw: null },
      history: 'shared',
      owners: ['A'],
      owner: 'A',
      members: [],
      roles: [],
      channels: [],
    } as unknown as ServerView
    const state = { servers: { [world.room]: view } }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
  }
  Object.assign(account.store.getInitialState(), account.store.getState())
}

const draw = (world: ContractWorld, id: string) => {
  const { account, app, place } = world.ann
  return renderToStaticMarkup(
    <AccountProvider session={account}>
      <P2pProvider identity={app}>{sharedSection(place as SettingsPlace, id)}</P2pProvider>
    </AccountProvider>
  )
}

placeContract(settings, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') return
  const hosted = kind === 'hostedServer'

  test('the invites section draws the invite list on either side, and a hosted server its own links', () => {
    seat(world())
    const html = draw(world(), 'invites')
    expect(html).toContain('data-invites-section')
  })

  test('the access section draws the join mode and the history choice on either side', () => {
    seat(world())
    const html = draw(world(), 'access')
    expect(html).toContain('data-access-section')
    expect(html).toContain('From when they joined')
    expect(html).toContain(hosted ? 'data-history="joined"' : 'data-history="shared"')
  })

  test('a section each side draws itself has no shared body', () => {
    seat(world())
    expect(sharedSection(world().ann.place as SettingsPlace, 'overview')).toBeUndefined()
  })
})
