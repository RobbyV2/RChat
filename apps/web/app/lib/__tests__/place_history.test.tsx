import { beforeAll, expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { HistoryChoice } from '../../components/history_choice'
import { P2pProvider } from '../client/p2p_react'
import { AccountProvider } from '../client/react'
import type { ServerView } from '../p2p/server'
import { P } from '../p2p/state'
import { bit } from '../perms'
import { featureAt, isUnsupported } from '../place/feature'
import { choiceOf, everyoneFor, history, type HistoryChoice as Choice } from '../place/history'
import type { RChatState } from '../store_types'
import { serverDetail, user } from './fixtures'
import { loadPerms } from './helpers/perms'
import { placeContract, type ContractWorld } from './helpers/place_contract'

beforeAll(() => loadPerms())

// Ann's side of a server or room whose history is `choice`; `manages`: she may change it.
const seat = (world: ContractWorld, calls: unknown[][], choice: Choice, manages = true) => {
  const { place, account } = world.ann
  if (place.kind === 'hostedServer') {
    const everyone = everyoneFor(bit('ViewChannels') | bit('SendMessages'), choice)
    account.store.setState({
      servers: {
        [world.server]: serverDetail(world.server, { everyone_perms: everyone, roles_version: 1 }),
      },
      me: {
        ...user('ann'),
        servers: [{ name: world.server, is_admin: manages, creator: manages ? 'ann' : 'bob' }],
      },
      setEveryonePerms: async (server: string, perms: bigint, mask: bigint) =>
        void calls.push(['everyone', server, perms, mask]),
    } as unknown as Partial<RChatState>)
  } else if (place.kind === 'p2pRoom') {
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: manages ? P.ManageServer : 0,
      history: choice,
      owners: ['B'],
      owner: 'B',
      members: [],
      roles: [],
      channels: [],
    } as unknown as ServerView
    const state = { servers: { [world.room]: view } }
    place.app.useP2p.setState(state as never)
    Object.assign(place.app.useP2p.getInitialState(), state)
    Object.assign(place.app.p2pServer, {
      setHistory: async (room: string, to: Choice) => void calls.push(['history', room, to]),
    })
  }
  Object.assign(account.store.getInitialState(), account.store.getState())
  return featureAt(history, place)
}

test('Read history on @everyone is the shared choice', () => {
  const base = bit('ViewChannels')
  expect(choiceOf(base)).toBe('joined')
  expect(choiceOf(everyoneFor(base, 'shared'))).toBe('shared')
  expect(everyoneFor(everyoneFor(base, 'shared'), 'joined')).toBe(base)
})

placeContract(history, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no history choice', () => {
      const here = seat(world(), [], 'shared')
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const hosted = kind === 'hostedServer'

  test('the choice reads the place and writes it on its own side', () => {
    const calls: unknown[][] = []
    const here = seat(world(), calls, 'shared')
    if (isUnsupported(here)) throw new Error(here.line)
    const state = here.state.get()
    expect(here.state.get()).toBe(state)
    expect([state.ready, state.choice, state.locked]).toEqual([true, 'shared', null])
    here.set('shared')
    expect(calls).toEqual([])
    here.set('joined')
    const read = bit('ReadHistory')
    expect(calls).toEqual(
      hosted
        ? [['everyone', world().server, bit('ViewChannels') | bit('SendMessages'), read]]
        : [['history', world().room, 'joined']]
    )
  })

  test('a place that shows joiners nothing earlier reads as joined', () => {
    const here = seat(world(), [], 'joined')
    if (isUnsupported(here)) throw new Error(here.line)
    expect(here.state.get().choice).toBe('joined')
  })

  if (!hosted)
    test('a member without Manage server reads the choice locked', () => {
      const here = seat(world(), [], 'shared', false)
      if (isUnsupported(here)) throw new Error(here.line)
      expect(here.state.get().locked).toBe('Needs the Manage server permission')
    })

  test('one control draws either side with the same two choices', () => {
    seat(world(), [], 'joined')
    const { account, app, place } = world().ann
    const html = renderToStaticMarkup(
      <AccountProvider session={account}>
        <P2pProvider identity={app}>
          <HistoryChoice place={place} />
        </P2pProvider>
      </AccountProvider>
    )
    expect(html).toContain('data-history="joined"')
    expect(html).toContain('Everything')
    expect(html).toContain('From when they joined')
    expect(html).toContain('and their own messages')
  })
})
