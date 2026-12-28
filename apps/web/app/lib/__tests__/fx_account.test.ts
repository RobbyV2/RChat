import { expect, test } from 'bun:test'
import { openFxAccount } from '../fx/account'
import { fxPolicy, placeEffects } from '../fx/access'
import { defaultFxPrefs } from '../fx/prefs'
import { HostedServer, P2pRoom } from '../place/place'
import type { DeviceStore } from '../platform/device_store'
import { serverDetail } from './fixtures'
import { createPeerFixture, peerServerView } from './peer_fixture'
import { testAccount } from './test_account'

function device() {
  const data = new Map<string, string>()
  const store: DeviceStore = {
    read: key => data.get(key) ?? null,
    write(key, next) {
      if (next === null) data.delete(key)
      else data.set(key, next)
      return true
    },
  }
  return store
}

test('policy waits for both resources and reads old instances and explicit exclusions', () => {
  expect(fxPolicy({}, null).instanceOn).toBe(false)
  expect(fxPolicy(null, {}).instanceOn).toBe(false)
  expect(fxPolicy({}, {})).toEqual({ instanceOn: true, allow: 'all' })
  expect(fxPolicy({ fun_effects: false }, { fx: { seasons: ['christmas', 'other'] } })).toEqual({
    instanceOn: false,
    allow: ['christmas'],
  })
  expect(fxPolicy({}, { fx: { seasons: 'other' } }).allow).toEqual([])
})

test('hosted and peer servers require a loaded view, respect switches and release stale identities', () => {
  const account = testAccount('sam')
  const app = createPeerFixture(account, 'sam')
  const server = placeEffects(HostedServer.open(account, 'harbor'))
  app.useP2p.setState({ me: 'alice' })
  const peer = placeEffects(P2pRoom.open(app, 'room'))
  expect([server.get(), peer.get()]).toEqual([false, false])
  const detail = serverDetail('harbor')
  const room = peerServerView('room', 'alice')
  account.store.setState({ servers: { harbor: detail } })
  app.useP2p.setState({ servers: { room } })
  expect([server.get(), peer.get()]).toEqual([true, true])
  account.store.setState({
    servers: { harbor: { ...detail, features: [{ key: 'fun_effects', on: false }] } },
  })
  app.useP2p.setState({ servers: { room: { ...room, features: { fun_effects: false } } } })
  expect([server.get(), peer.get()]).toEqual([false, false])
  account.store.setState(s => ({
    servers: { harbor: detail },
    settings: { ...s.settings, fun_effects: false },
  }))
  app.useP2p.setState({ servers: { room } })
  expect([server.get(), peer.get()]).toEqual([false, false])
  account.store.setState(s => ({ settings: { ...s.settings, fun_effects: true } }))
  expect([server.get(), peer.get()]).toEqual([true, true])
  app.useP2p.setState({ me: 'beth', servers: { room } })
  expect(peer.get()).toBe(false)
})

test('birthdays, counts and streaks stay with this account on this exact origin', () => {
  const storage = device()
  const first = testAccount('alice', 'https://instance.test')
  const open = (account = first) => openFxAccount(account, storage, () => {})
  const mine = open()
  mine.change({ birthday: '10-04', eggs: false })
  expect(mine.shared()).not.toHaveProperty('birthday')
  expect(mine.importShared({ v: 2, birthday: '01-01', eggs: true })).toBe(true)
  expect(open().prefs().birthday).toBe('10-04')
  for (let day = 100; day < 103; day++) {
    mine.noteDm('room', 'me', day)
    mine.noteDm('room', 'them', day)
  }
  for (let i = 0; i < 99; i++) expect(mine.countSent()).toBeNull()
  expect(open().countSent()).toBe(100)
  expect(open().streak('room', 102)).toBe(3)
  first.store.setState({ streamer: true })
  expect(mine.streak('room', 102)).toBeNull()
  for (const other of [testAccount('alice', 'http://instance.test'), testAccount('bob')]) {
    const theirs = open(other)
    expect(theirs.streak('room', 102)).toBeNull()
    expect(theirs.prefs().birthday).toBeNull()
    expect(theirs.countSent()).toBeNull()
  }
  first.lifetime.endSession()
  expect(mine.change({ on: false })).toBe(false)
  expect(mine.countSent()).toBeNull()
})

test('fun effects start enabled without overriding a saved opt-out on another account or site', () => {
  const storage = device()
  const open = (name: string, origin: string) =>
    openFxAccount(testAccount(name, origin), storage, () => {})
  const original = open('alice', 'https://one.test')
  expect(original.prefs()).toEqual(defaultFxPrefs)
  expect(original.change({ on: false, reactions: false })).toBe(true)
  original.dispose()
  const restored = open('alice', 'https://one.test')
  expect(restored.prefs()).toEqual({ ...defaultFxPrefs, on: false, reactions: false })
  for (const other of [open('bob', 'https://one.test'), open('alice', 'https://two.test')]) {
    expect(other.prefs()).toEqual(defaultFxPrefs)
    other.dispose()
  }
  restored.dispose()
})

test('a guest has switches but cannot accrue member activity', () => {
  const acct = testAccount('alice')
  const store = device()
  acct.store.setState({ guest: true, me: null })
  const guest = openFxAccount(acct, store, () => {})
  expect(guest.change({ messages: false })).toBe(true)
  expect(guest.prefs().messages).toBe(false)
  for (let n = 0; n <= 100; n++) expect(guest.countSent()).toBeNull()
  expect(guest.member()).toBe(false)
})

test('a daily greeting is local to the account, and a refused play leaves it available', () => {
  const store = device()
  const first = testAccount('sam')
  const open = () => openFxAccount(first, store, () => {})
  const profile = open()
  expect(profile.once('home', 400, () => false)).toBe(false)
  expect(profile.once('home', 400, () => true)).toBe(true)
  expect(open().once('home', 400, () => true)).toBe(false)
  expect(profile.once('home', 401, () => true)).toBe(true)
  const other = openFxAccount(testAccount('lou'), store, () => {})
  expect(other.once('home', 400, () => true)).toBe(true)
  expect(profile.shared()).not.toHaveProperty('home')
})
