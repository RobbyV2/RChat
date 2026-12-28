import { expect, test } from 'bun:test'
import { decode } from '../api/gen'
import { allowsSealedPreviews, changePushDevice, enableDevicePush } from '../client/push'
import { devicePush } from '../push_device_settings'
import { notifications, setNotifier } from '../platform'
import { Secret } from '../secret'
import { own } from './helpers/fixture'
import { memoryStorage } from './fixtures'
import { testAccount } from './test_account'
import {
  installedPush,
  matchingMobile,
  mobileDisplay,
  mobileRead,
  mobileSubscription,
  takeMobileOpen,
} from '../platform/mobile_push'
import type { Invoke, InvokeArgs } from '../platform/desktop'

test('a site without sealed previews or mobile identifiers can deliver generic alerts', () => {
  const decoded = decode.PushConfig.parse({
    enabled: true,
    previews_allowed: true,
    public_key: 'old-public-key',
  })
  if (!decoded.ok) throw new Error('Expected push configuration')
  expect(decoded.value).toMatchObject({ enabled: true, mobile: null })
  expect(allowsSealedPreviews(decoded.value)).toBe(false)
  expect(allowsSealedPreviews({ ...decoded.value, sealed_previews: true })).toBe(true)
  expect(
    allowsSealedPreviews({ ...decoded.value, sealed_previews: true, previews_allowed: false })
  ).toBe(false)
})

const device = 'ab'.repeat(16)
function fixture() {
  const requests: [string, InvokeArgs | undefined][] = []
  let application: string | null = 'own-android-project'
  let link: unknown = { device, path: '/dm/4/8/' }
  const call: Invoke = async <T>(cmd: string, args?: InvokeArgs) => {
    requests.push([cmd, args])
    if (cmd.endsWith('|application')) return { provider: 'fcm', application } as T
    if (cmd.endsWith('|token')) return { token: 'local-token' } as T
    if (cmd.endsWith('|take_open')) return link as T
    return undefined as T
  }
  return {
    requests,
    call,
    app: (name: string | null) => {
      application = name
    },
    open: (value: unknown) => {
      link = value
    },
  }
}
test('a phone requests its own provider token only for the matching site and installation', async () => {
  const f = fixture()
  const builtin = await installedPush(f.call)
  expect(matchingMobile(builtin, { apns: 'org.example.ios', fcm: null })).toBe(false)
  expect(matchingMobile(builtin, { apns: null, fcm: 'someone-else' })).toBe(false)
  const refused = await mobileSubscription(
    device,
    { apns: null, fcm: 'someone-else' },
    f.call
  ).then(
    () => false,
    () => true
  )
  expect(refused).toBe(true)
  expect(f.requests.some(([key]) => key.endsWith('|token'))).toBe(false)
  expect(
    await mobileSubscription(device, { apns: null, fcm: 'own-android-project' }, f.call)
  ).toEqual({
    provider: 'fcm',
    application: 'own-android-project',
    token: 'local-token',
    label: 'Android app',
  })
  f.app(null)
  expect(await installedPush(f.call)).toBeNull()
})
test('mobile presentation choices, read cursors and opens belong to the current private device handle', async () => {
  const f = fixture()
  await mobileDisplay(device, true, false, f.call)
  await mobileRead(
    device,
    {
      c4: { lastRead: 3, latest: 3 },
      d4: { lastRead: 0, latest: 0 },
      'p2p:private': { lastRead: 82, latest: 82 },
    },
    f.call
  )
  expect(f.requests).toEqual([
    [
      'plugin:rchat-push|display',
      { settings: { device, enabled: true, previews: false, sound: false } },
    ],
    ['plugin:rchat-push|read', { marks: { device, scopes: { c4: 3 } } }],
  ])
  expect(new URLSearchParams((await takeMobileOpen(f.call))?.slice(1)).get('to')).toBe('/dm/4/8/')
  for (const link of [
    { device, path: 'https://third.example' },
    { device: 'invalid', path: '/' },
    { device, path: '//foreign.example' },
  ]) {
    f.open(link)
    expect(await takeMobileOpen(f.call)).toBeNull()
  }
  await mobileDisplay('invalid', true, true, f.call)
  expect(f.requests.filter(([cmd]) => cmd.endsWith('|display')).length).toBe(1)
})

test('a permission prompt cannot enroll a replacement session or a denied device', async () => {
  const account = testAccount('mobile-user', 'https://push-permission.example')
  own(notifications(), setNotifier)
  let calls = 0
  account.api.call = (async () => {
    calls++
    throw new Error('Unexpected enrollment')
  }) as typeof account.api.call
  setNotifier({ ...notifications(), permission: () => 'denied' })
  await expect(enableDevicePush(account)).rejects.toThrow('site settings')
  const permission = Promise.withResolvers<'granted'>()
  setNotifier({
    ...notifications(),
    permission: () => 'default',
    requestPermission: () => permission.promise,
  })
  const enrolling = enableDevicePush(account)
  account.lifetime.endSession()
  permission.resolve('granted')
  await enrolling
  expect(calls).toBe(0)
})

test('the installed app enrolls through its account, applies stricter local choices first, and removes that device', async () => {
  const origin = 'https://mobile-push.example',
    user = 'mobile-user'
  const account = testAccount(user, origin)
  account.store.setState({ token: Secret.of('local-session'), guest: false })
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, 'window')
  own(descriptor, original => {
    if (original) Object.defineProperty(globalThis, 'window', original)
    else Reflect.deleteProperty(globalThis, 'window')
  })
  own(notifications(), setNotifier)
  setNotifier({ ...notifications(), permission: () => 'granted' })
  own(devicePush.key(origin, user), key => memoryStorage.removeItem(key))
  const native = fixture()
  Object.defineProperty(globalThis, 'window', {
    configurable: true,
    writable: true,
    value: Object.assign(new EventTarget(), {
      location: new URL(origin),
      localStorage: memoryStorage,
      __RCHAT_DESKTOP__: { os: 'android', version: '0.4.0' },
      __TAURI_INTERNALS__: { invoke: native.call },
    }),
  })
  let project = 'other-project'
  const rows: Record<string, unknown>[] = []
  let removed = ''
  account.api.call = (async (
    op: { method: string },
    args: { body?: Record<string, unknown>; path?: { id: string } }
  ) => {
    if (op.method === 'GET')
      return {
        enabled: true,
        previews_allowed: true,
        sealed_previews: true,
        public_key: null,
        mobile: { fcm: project },
      }
    if (op.method === 'POST' && args.body) rows.push(args.body)
    if (op.method === 'DELETE') removed = args.path?.id ?? ''
    return {}
  }) as typeof account.api.call
  const first = await changePushDevice(account, { kind: 'enable' }).then(
    () => false,
    () => true
  )
  expect(first).toBe(true)
  expect(native.requests.some(([cmd]) => cmd.endsWith('|token'))).toBe(false)
  expect(devicePush.read(origin, user)?.enabled).toBe(false)
  project = 'own-android-project'
  await enableDevicePush(account)
  const bound = devicePush.read(origin, user)!
  expect(bound.enabled).toBe(true)
  expect(rows[0]).toEqual({
    device: bound.id,
    sound: true,
    previews: false,
    provider: 'fcm',
    application: project,
    label: 'Android app',
    token: 'local-token',
  })
  await changePushDevice(account, { kind: 'previews', value: true })
  expect(rows[1].previews).toBe(false)
  expect(devicePush.read(origin, user)?.previews).toBe(true)
  await changePushDevice(account, { kind: 'resume' })
  expect(rows[2].previews).toBe(false)
  account.store.setState({ streamer: true })
  await changePushDevice(account, { kind: 'resume' })
  expect(rows[3].previews).toBe(false)
  const displays = () =>
    native.requests
      .filter(([cmd]) => cmd.endsWith('|display'))
      .map(([, args]) => (args as { settings: { enabled: boolean; previews: boolean } }).settings)
  expect(displays().at(-1)).toMatchObject({ enabled: true, previews: false })
  expect(displays().every(settings => settings.previews === false)).toBe(true)
  await changePushDevice(account, { kind: 'disable' })
  expect(removed).toBe(bound.id)
  expect(devicePush.read(origin, user)?.enabled).toBe(false)
  expect(displays().at(-1)).toMatchObject({ enabled: false, previews: false })
})
