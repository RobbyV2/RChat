import { afterEach, expect, test } from 'bun:test'
import { HostedDm, HostedServer, P2pDm, P2pRoom } from '../place/place'
import { DEFAULT_LEVEL, decodeLevel, playbackKey, readLevel, setLevel } from '../voice_volume'
import { memoryStorage } from './fixtures'
import { testAccount } from './test_account'

afterEach(() => memoryStorage.clear())

test('playback choices belong to the listener, person and audio source across rooms and calls', () => {
  const account = testAccount('fern')
  const site = HostedServer.open(account, 'field')
  const key = playbackKey(site, 'cedar', 'voice')!
  expect(setLevel(key, { volume: 150 })).toBe(true)
  expect(setLevel(key, { muted: true })).toBe(true)
  const samePerson = playbackKey(HostedDm.open(account, 31), 'cedar', 'voice')
  expect(decodeLevel(readLevel(samePerson))).toEqual({ volume: 150, muted: true })
  for (const other of [
    playbackKey(site, 'cedar', 'screen'),
    playbackKey(site, 'wren', 'voice'),
    playbackKey(HostedServer.open(testAccount('wren'), 'field'), 'cedar', 'voice'),
    playbackKey(
      HostedServer.open(testAccount('fern', 'https://other.test'), 'field'),
      'cedar',
      'voice'
    ),
  ])
    expect(decodeLevel(readLevel(other))).toEqual(DEFAULT_LEVEL)
  expect(setLevel(key, { volume: 201 })).toBe(false)
  expect(setLevel(key, { volume: -1 })).toBe(false)
  expect(decodeLevel(readLevel(key))).toEqual({ volume: 150, muted: true })
  setLevel(key, DEFAULT_LEVEL)
  expect(readLevel(key)).toBeNull()
})

test('an encrypted identity retains its level in a room and a contact call', () => {
  const account = testAccount('fern')
  account.identities.setAccount('fern')
  const app = account.identities.get()!
  app.useP2p.setState({ ik: 'first-identity' })
  const room = P2pRoom.open(app, 'garden')
  const person = 'their-identity'
  const key = playbackKey(room, person, 'screen')!
  setLevel(key, { volume: 45 })
  expect(
    decodeLevel(readLevel(playbackKey(P2pDm.open(app, 'contact'), person, 'screen'))).volume
  ).toBe(45)
  expect(decodeLevel(readLevel(playbackKey(HostedDm.open(account, 1), person, 'screen')))).toEqual(
    DEFAULT_LEVEL
  )
  app.useP2p.setState({ ik: 'second-identity' })
  expect(decodeLevel(readLevel(playbackKey(room, person, 'screen')))).toEqual(DEFAULT_LEVEL)
  app.useP2p.setState({ ik: null })
  expect(playbackKey(room, person, 'screen')).toBeNull()
})
