import { expect, test } from 'bun:test'
import { renderToStaticMarkup } from 'react-dom/server'
import { ChannelPicker } from '../../components/profile_posts/channel_picker'
import { channelChoices, setChannelChoice } from '../channel_feed/choices'
import { MAX_CHANNELS } from '../channel_feed/history'
import type { AccountSession } from '../client/session'
import { device, setDeviceStore } from '../platform'
import { Secret } from '../secret'
import { ChannelPermBit } from '../types'
import { me, memoryStorage, serverAnswer, summary, textChannel } from './fixtures'
import { own } from './helpers/fixture'
import { recordedWarnings } from './helpers/logs'
import { testAccount } from './test_account'

const key = (account: AccountSession, user: string) =>
  account.conn.scoped('rchat_channel_feed:' + JSON.stringify([account.conn.origin, user]))
const source = (channel: number, server = 'garden') => ({ server, channel })
const channel = (id: number) => ({
  ...textChannel(id),
  my_perms: ChannelPermBit.ViewChannels | ChannelPermBit.ReadHistory,
})
function account(user = 'alice', origin = 'https://choices.test') {
  const a = testAccount(user, origin)
  const token = Secret.of('fixture')
  a.api.setToken(token)
  a.store.setState({
    token,
    me: me(user, { servers: [summary('garden'), summary('club')] }),
    servers: {
      garden: serverAnswer('garden', {
        channels: [
          { ...channel(1), name: 'ordinary' },
          { ...channel(2), name: 'news', announcement: true },
          { ...channel(3), name: 'relay', follows: { live: 1, paused: 0, ended: 0 } },
          { ...channel(4), sensitive: true },
          { ...channel(5), my_perms: ChannelPermBit.ViewChannels },
          { ...channel(6), kind: 'voice' },
        ],
      }),
      club: serverAnswer('club', {
        channels: Array.from({ length: MAX_CHANNELS }, (_, i) => channel(i + 11)),
      }),
      visitor: serverAnswer('visitor', { channels: [channel(100)] }),
    },
  })
  own(key(a, user), k => memoryStorage.removeItem(k))
  return a
}

test('choices save only channel references, scoped by the account and full origin', () => {
  const alice = account()
  const live = channelChoices(alice)
  const changes: number[] = []
  const stop = live.subscribe(() => changes.push(live.get().length))
  expect(live.get()).toEqual([])
  const selected = { ...source(1), content: 'private message', author: 'other user' }
  expect(setChannelChoice(alice, selected, true)).toBeNull()
  const first = live.get()
  expect(setChannelChoice(alice, source(1), true)).toBeNull()
  expect(live.get()).toBe(first)
  expect(setChannelChoice(alice, source(2), true)).toBeNull()
  expect(setChannelChoice(alice, source(3), true)).toBeNull()
  const expected = [source(1), source(2), source(3)]
  expect(changes).toEqual([1, 2, 3])
  expect(live.get()).toEqual(expected)
  expect(memoryStorage.getItem(key(alice, 'alice'))).toBe(
    JSON.stringify({ v: 1, channels: expected })
  )
  expect(channelChoices(account('bob')).get()).toEqual([])
  expect(channelChoices(account('alice', 'https://other-choices.test')).get()).toEqual([])
  expect(channelChoices(account('alice', 'http://choices.test')).get()).toEqual([])
  alice.lifetime.endSession()
  expect(live.get()).toEqual([])
  stop()
  expect(channelChoices(account()).get()).toEqual(expected)
})

test('the twelve-channel limit spans joined servers and inaccessible selections can be removed', () => {
  const a = account()
  const live = channelChoices(a)
  expect(setChannelChoice(a, source(1), true)).toBeNull()
  for (let i = 0; i < MAX_CHANNELS - 1; i++)
    expect(setChannelChoice(a, source(i + 11, 'club'), true)).toBeNull()
  expect(setChannelChoice(a, source(2), true)).toContain('12')
  expect(live.get()).toHaveLength(MAX_CHANNELS)
  a.store.setState({ me: me('alice', { servers: [summary('club')] }) })
  expect(setChannelChoice(a, source(1), false)).toBeNull()
  expect(setChannelChoice(a, source(1), true)).not.toBeNull()
  expect(setChannelChoice(a, source(22, 'club'), true)).toBeNull()
  expect(live.get().every(c => c.server === 'club')).toBe(true)
})

test('unjoined, private, sensitive, voice, invalid and signed-out channel choices stay out', () => {
  const a = account()
  for (const row of [
    source(0),
    source(1.5),
    source(4),
    source(5),
    source(6),
    source(100, 'visitor'),
    source(777),
  ]) {
    expect(setChannelChoice(a, row, true)).not.toBeNull()
  }
  expect(memoryStorage.getItem(key(a, 'alice'))).toBeNull()
  const live = channelChoices(a)
  expect(setChannelChoice(a, source(1), true)).toBeNull()
  const original = a.store.getState()
  for (const state of [
    { guest: true },
    { signedOut: true },
    { authExpired: true },
    { streamer: true },
    { token: null },
    { me: null },
    { me: me('bob') },
  ]) {
    a.store.setState(state)
    expect(live.get()).toEqual([])
    expect(setChannelChoice(a, source(2), true)).not.toBeNull()
    a.store.setState(original)
  }
  expect(live.get()).toEqual([source(1)])
  a.api.setToken(Secret.of('other-account'))
  expect(live.get()).toEqual([])
  expect(setChannelChoice(a, source(1), false)).not.toBeNull()
  a.api.setToken(original.token)
  expect(setChannelChoice(a, source(1), false)).toBeNull()
  expect(memoryStorage.getItem(key(a, 'alice'))).toBeNull()
})

test('corrupt or oversized stored choices cannot select a channel', () => {
  for (const channels of [
    [source(1), source(1)],
    [source(-1)],
    [source(1, '')],
    Array.from({ length: 13 }, (_, i) => source(i + 1)),
  ]) {
    const a = account()
    memoryStorage.setItem(key(a, 'alice'), JSON.stringify({ v: 1, channels }))
    expect(channelChoices(a).get()).toEqual([])
  }
})

test('picker offers all joined servers and paging only to a signed-in member', () => {
  const a = account()
  const render = () => {
    Object.assign(a.store.getInitialState(), a.store.getState())
    return renderToStaticMarkup(<ChannelPicker account={a} close={() => {}} />)
  }
  a.store.setState({ serversMore: true })
  const html = render()
  expect(html).toContain('Choose channels')
  expect(html).toContain('Search channels')
  expect(html).toContain('Load more servers')
  expect(html).toContain('value="garden"')
  expect(html).toContain('value="club"')
  expect(html).not.toContain('visitor')
  a.store.setState({ serversMore: false })
  expect(render()).not.toContain('Load more servers')
  a.store.setState({ guest: true })
  expect(render()).toBe('')
})

test('a rejected storage write preserves both the active selection and the last saved choice', async () => {
  const a = account()
  const live = channelChoices(a)
  expect(setChannelChoice(a, source(1), true)).toBeNull()
  const first = live.get()
  const original = own(memoryStorage.setItem, fn => {
    memoryStorage.setItem = fn
  })
  memoryStorage.setItem = () => {
    throw new Error('No room')
  }
  await recordedWarnings(async () => {
    expect(setChannelChoice(a, source(2), true)).toContain('could not save')
  })
  expect(live.get()).toBe(first)
  memoryStorage.setItem = original
  expect(channelChoices(account()).get()).toEqual([source(1)])
})

test('a second window refreshes the visible selection and a later edit uses the latest saved list', () => {
  const a = account()
  const current = own(device(), setDeviceStore)
  let update: (() => void) | undefined
  setDeviceStore({
    ...current,
    watch(storageKey, fn) {
      expect(storageKey).toBe(key(a, 'alice'))
      update = fn
      return () => {
        update = undefined
      }
    },
  })
  const live = channelChoices(a)
  const stop = live.subscribe(() => {})
  const write = (channel: number) =>
    memoryStorage.setItem(key(a, 'alice'), JSON.stringify({ v: 1, channels: [source(channel)] }))
  write(2)
  update!()
  expect(live.get()).toEqual([source(2)])
  write(3)
  expect(setChannelChoice(a, source(1), true)).toBeNull()
  expect(live.get()).toEqual([source(3), source(1)])
  stop()
  expect(update).toBeUndefined()
})
