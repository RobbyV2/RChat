import { expect, test } from 'bun:test'
import { client } from '../client/client'
import { pollPrograms } from '../capture_watch'
import { restoreStreamer, watchDevicePreferences } from '../start'
import { AVATARS_KEY, AVATAR_MOTION_KEY, STREAMER_KEY, THEME_KEY } from '../theme/device'
import { own } from './helpers/fixture'
import { flush, ManualTime } from './helpers/test_clock'
import { testAccount } from './test_account'

const initial = {
  theme: 'dark',
  streamer: false,
  avatarMode: 'pictures',
  animateMode: 'hover',
} as const

function fixture() {
  const { device } = client
  const previous = client.live().map(({ store }) => {
    const { theme, streamer, avatarMode, animateMode } = store.getState()
    return { store, state: { theme, streamer, avatarMode, animateMode } }
  })
  own({ ...device }, saved => {
    Object.assign(device, saved)
    for (const { store, state } of previous) store.setState(state)
  })
  const globals = (name: string, value: unknown) => {
    own(Object.getOwnPropertyDescriptor(globalThis, name), saved => {
      if (saved) Object.defineProperty(globalThis, name, saved)
      else Reflect.deleteProperty(globalThis, name)
    })
    Object.defineProperty(globalThis, name, { configurable: true, value })
  }
  const values = new Map<string, string>()
  const reads: string[] = []
  const writes: string[] = []
  const storage = {
    getItem(key: string) {
      reads.push(key)
      return values.get(key) ?? null
    },
    setItem(key: string, value: string) {
      writes.push(key)
      values.set(key, value)
    },
    removeItem(key: string) {
      writes.push(key)
      values.delete(key)
    },
  }
  const page = Object.assign(new EventTarget(), {
    location: new URL('https://preferences.test'),
    localStorage: storage,
  })
  globals('window', page)
  globals('localStorage', storage)
  globals('document', {
    documentElement: { dataset: {}, removeAttribute: () => {} },
    querySelector: () => null,
    body: { classList: { toggle: () => {} } },
  })
  device.applyAppearance(initial)
  const accounts = Array.from({ length: 8 }, (_, i) => testAccount('user' + i))
  const updates = accounts.map(() => 0)
  accounts.forEach(({ store }, index) => {
    own(
      store.subscribe(() => updates[index]++),
      off => off()
    )
  })
  const stop = own(watchDevicePreferences(), off => off())
  const send = (key: string, value: string) => {
    values.set(key, value)
    page.dispatchEvent(Object.assign(new Event('storage'), { key }))
  }
  reads.length = writes.length = 0
  return { accounts, updates, device, values, reads, writes, stop, send, page }
}

test('one device event reads one preference and updates each changed account once', () => {
  const { accounts, updates, device, reads, writes, send, stop } = fixture()
  const before = device.streamerRevision
  send(STREAMER_KEY, '1')
  expect(reads).toEqual([STREAMER_KEY])
  expect(updates).toEqual(Array(8).fill(1))
  expect(device.streamerRevision).toBe(before + 1)
  send(STREAMER_KEY, '1')
  send('rchat_notify:alice', 'value')
  expect(updates).toEqual(Array(8).fill(1))
  send(AVATARS_KEY, 'color')
  send(AVATAR_MOTION_KEY, 'never')
  send(THEME_KEY, 'black')
  expect(updates).toEqual(Array(8).fill(4))
  expect(device.streamerRevision).toBe(before + 1)
  for (const account of accounts)
    expect(account.store.getState()).toMatchObject({
      theme: 'black',
      streamer: true,
      avatarMode: 'color',
      animateMode: 'never',
    })
  expect(writes).toEqual([])
  stop()
  send(STREAMER_KEY, '0')
  expect(device.streamer).toBe(true)
})

test('startup batches all presentation choices and new accounts inherit them without another write', () => {
  const { accounts, updates, values, device, writes } = fixture()
  values.set(STREAMER_KEY, '1')
  values.set(AVATARS_KEY, 'color')
  values.set(AVATAR_MOTION_KEY, 'never')
  const before = device.streamerRevision
  for (const account of accounts) restoreStreamer(account)
  expect(updates).toEqual(Array(8).fill(1))
  expect(writes).toEqual([])
  const late = testAccount('late')
  expect(late.store.getState()).toMatchObject({
    streamer: true,
    avatarMode: 'color',
    animateMode: 'never',
  })
  restoreStreamer(late)
  expect(updates).toEqual(Array(8).fill(1))
  expect(device.streamerRevision).toBe(before + 1)
})

test('capture keeps control across an avatar event and yields to an explicit streamer choice', async () => {
  const { device, accounts, send, updates, writes } = fixture()
  let running = true
  const watch = pollPrograms(
    new ManualTime(),
    async () => running,
    device,
    () => {}
  )
  try {
    await flush()
    expect(device.streamer).toBe(true)
    send(AVATARS_KEY, 'color')
    restoreStreamer(accounts[0])
    running = false
    watch.refresh()
    await flush()
    expect(device.streamer).toBe(false)
    running = true
    watch.refresh()
    await flush()
    const before = device.streamerRevision
    const count = [...updates]
    writes.length = 0
    accounts[0].store.getState().setStreamer(true)
    expect(device.streamerRevision).toBe(before + 1)
    expect(updates).toEqual(count)
    expect(writes).toEqual([])
    running = false
    watch.refresh()
    await flush()
    expect(device.streamer).toBe(true)
  } finally {
    watch.stop()
  }
})

test('rapid cross-tab overrides keep the latest streamer choice without replaying the stale one', () => {
  const { device, values, page, writes, updates } = fixture()
  device.setStreamer(true)
  const before = device.streamerRevision
  writes.length = 0
  updates.fill(0)
  // Both events arrive after storage has already settled back on the original mode.
  expect(values.get(STREAMER_KEY)).toBe('1')
  for (const [oldValue, newValue] of [
    ['1', '0'],
    ['0', '1'],
  ])
    page.dispatchEvent(
      Object.assign(new Event('storage'), { key: STREAMER_KEY, oldValue, newValue })
    )
  expect(device.streamer).toBe(true)
  expect(device.streamerRevision).toBe(before + 2)
  expect(writes).toEqual([])
  expect(updates).toEqual(Array(8).fill(0))
})
