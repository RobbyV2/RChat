import { beforeAll, expect, test } from 'bun:test'
import type { ServerView } from '../p2p/server'
import { featureAt, isUnsupported } from '../place/feature'
import { shownOnlineIn } from '../place/features'
import { status, type Status } from '../place/status'
import {
  parseStoredChoices,
  placePresence,
  storedChoicesDoc,
  withStoredChoice,
} from '../place_presence'
import type { RChatState } from '../store_types'
import { serverDetail, user } from './fixtures'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'
import { placeContract, type ContractWorld } from './helpers/place_contract'
import { loadPerms } from './helpers/perms'

beforeAll(() => loadPerms())

// Ann's side of a server or a room she is a member of; `canHide` false makes the place show
// everyone connected. What the hosted side is asked is recorded.
const seat = (
  world: ContractWorld,
  { canHide = true, appearOffline = false, calls = [] as unknown[][] } = {}
) => {
  const { place, account } = world.ann
  const me = { ...user('ann'), appear_offline: appearOffline }
  if (place.kind === 'hostedServer') {
    account.store.setState({
      servers: {
        [world.server]: {
          ...serverDetail(world.server),
          features: canHide ? [] : [{ key: 'appear_offline', on: false }],
        },
      },
      me: { ...me, servers: [{ name: world.server, is_admin: false }] },
    } as unknown as Partial<RChatState>)
    answerOp(account.api, ops.put_presence, async ({ path, body }) => {
      calls.push([path.name, body.choice])
      return { server: path.name, choice: body.choice }
    })
  } else if (place.kind === 'p2pRoom') {
    account.store.setState({ me } as unknown as Partial<RChatState>)
    const view = {
      id: world.room,
      name: 'Harbor',
      me: 'join',
      perms: 0,
      roles: [],
      members: [],
      channels: [],
      features: canHide ? {} : { appear_offline: false },
    } as unknown as ServerView
    place.app.useP2p.setState({ servers: { [world.room]: view }, me: 'A' } as never)
  }
  return featureAt(status, place)
}

placeContract(status, (kind, world) => {
  if (kind === 'hostedDm' || kind === 'p2pDm') {
    test('a DM has no status of its own', () => {
      const here = seat(world())
      expect(isUnsupported(here) && here.why).toBe('not_in_dms')
    })
    return
  }
  const open = (opts?: Parameters<typeof seat>[1]): Status => {
    const here = seat(world(), opts)
    if (isUnsupported(here)) throw new Error(here.line)
    return here
  }

  test('the default follows the account', () => {
    expect(open().state.get()).toMatchObject({
      ready: true,
      choice: 'default',
      forced: false,
      showing: 'account',
      shown: true,
    })
    expect(open({ appearOffline: true }).state.get()).toMatchObject({
      choice: 'default',
      appearOffline: true,
      shown: false,
    })
  })

  test('a choice decides here whatever the account says', async () => {
    const calls: unknown[][] = []
    const here = open({ appearOffline: true, calls })
    let changes = 0
    const stop = here.state.subscribe(() => {
      changes += 1
    })
    expect(await here.set('online')).toBeNull()
    expect(here.state.get()).toMatchObject({ choice: 'online', showing: 'always', shown: true })
    expect(changes).toBeGreaterThan(0)
    expect(await here.set('offline')).toBeNull()
    expect(here.state.get()).toMatchObject({ choice: 'offline', showing: 'never', shown: false })
    expect(await here.set('default')).toBeNull()
    expect(here.state.get()).toMatchObject({ choice: 'default', showing: 'account', shown: false })
    stop()
    if (kind === 'hostedServer')
      expect(calls).toEqual([
        [world().server, 'online'],
        [world().server, 'offline'],
        [world().server, 'default'],
      ])
  })

  test('a place that shows everyone connected keeps the choice and ignores it', async () => {
    const here = open({ canHide: false, appearOffline: true })
    expect(here.state.get()).toMatchObject({ forced: true, showing: 'always', shown: true })
    await here.set('offline')
    expect(here.state.get()).toMatchObject({
      choice: 'offline',
      forced: true,
      showing: 'always',
      shown: true,
    })
    expect(await here.set('default')).toBeNull()
  })

  test('a place we are not a member of has nothing to choose', () => {
    const here = open()
    const { place, account } = world().ann
    if (place.kind === 'hostedServer')
      account.store.setState({
        me: { ...user('ann'), servers: [] },
      } as unknown as Partial<RChatState>)
    else if (place.kind === 'p2pRoom') place.app.useP2p.setState({ servers: {} })
    expect(here.state.get().ready).toBe(false)
  })

  if (kind === 'hostedServer')
    test('a server not opened yet reads its rule from the server list', () => {
      const here = open({ appearOffline: true })
      const { account } = world().ann
      const listed = (shows_everyone: boolean) =>
        account.store.setState({
          servers: {},
          me: {
            ...user('ann'),
            appear_offline: true,
            servers: [{ name: world().server, is_admin: false, shows_everyone }],
          },
        } as unknown as Partial<RChatState>)
      listed(false)
      expect(here.state.get()).toMatchObject({ ready: true, forced: false, shown: false })
      listed(true)
      expect(here.state.get()).toMatchObject({ ready: true, forced: true, shown: true })
    })
})

test('the shared rule: the place first, then the choice, then the account', () => {
  for (const choice of ['default', 'online', 'offline'] as const)
    for (const appearOffline of [false, true])
      expect(placePresence(false, choice, appearOffline)).toEqual({
        showing: 'always',
        shown: true,
      })
  expect(placePresence(true, 'online', true)).toEqual({ showing: 'always', shown: true })
  expect(placePresence(true, 'offline', false)).toEqual({ showing: 'never', shown: false })
  expect(placePresence(true, 'default', false)).toEqual({ showing: 'account', shown: true })
  expect(placePresence(true, 'default', true)).toEqual({ showing: 'account', shown: false })
})

test('stored choices fall back to none when they cannot be read', () => {
  expect(parseStoredChoices(null)).toEqual({})
  expect(parseStoredChoices('{')).toEqual({})
  expect(parseStoredChoices('{"v":2,"rooms":{"a":"online"}}')).toEqual({})
  expect(parseStoredChoices('{"v":1,"rooms":["online"]}')).toEqual({})
  expect(
    parseStoredChoices('{"v":1,"rooms":{"a":"online","b":"away","c":"offline","d":5},"later":1}')
  ).toEqual({ a: 'online', c: 'offline' })
  const one = withStoredChoice({}, 'a', 'offline')
  expect(parseStoredChoices(storedChoicesDoc(one))).toEqual({ a: 'offline' })
  expect(storedChoicesDoc(withStoredChoice(one, 'a', 'default'))).toBeNull()
})

test('@here reaches an account exactly where its server shows it online', () => {
  const state = (appearOffline: boolean, choices: Record<string, 'online' | 'offline'>) =>
    ({
      me: { ...user('ann'), appear_offline: appearOffline, servers: [] },
      settings: {},
      servers: {
        open: serverDetail('open'),
        strict: { ...serverDetail('strict'), features: [{ key: 'appear_offline', on: false }] },
      },
      presenceChoices: choices,
    }) as unknown as RChatState
  expect(shownOnlineIn(state(false, {}), 'open')).toBe(true)
  expect(shownOnlineIn(state(true, {}), 'open')).toBe(false)
  expect(shownOnlineIn(state(true, {}), 'strict')).toBe(true)
  expect(shownOnlineIn(state(true, { open: 'online' }), 'open')).toBe(true)
  expect(shownOnlineIn(state(false, { open: 'offline' }), 'open')).toBe(false)
  expect(shownOnlineIn(state(false, { strict: 'offline' }), 'strict')).toBe(true)
  expect(shownOnlineIn(state(true, {}), null)).toBe(false)
  expect(shownOnlineIn({ ...state(false, {}), me: null } as RChatState, 'open')).toBe(false)
})
