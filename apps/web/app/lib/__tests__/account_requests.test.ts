import type { Brand } from '../types'
import assert from 'node:assert/strict'
import { expect, test } from 'bun:test'
import { endpointsFrom, setMediaCookie } from '../instances'
import { logoutAnswer, me, memoryStorage } from './fixtures'
import { client } from '../client/client'
import { accountStorage } from '../client/keys'
import { testAccount } from './test_account'
import type { MeUpdated } from '../api'
import type { InstanceInfo, Me, SiteSettings } from '../types'
import { Secret } from '../secret'
import { plain } from './helpers/secret'
import { ops } from '../api/gen'
import { answerOp } from './helpers/api_stub'

// Disposing an in-flight sign-in revokes the token when it arrives. Reusing
// the auth response for logout would leave retries running in later tests.
function pendingSignIn() {
  const account = testAccount('alice')
  account.store.setState({ me: null })
  const revoked: (string | null)[] = []
  account.api.logout = async token => {
    revoked.push(plain(token))
    return logoutAnswer
  }
  return { account, revoked }
}

test('authentication completing after disposal cannot start the socket or install credentials', async () => {
  for (const action of ['login', 'register'] as const) {
    const { account, revoked } = pendingSignIn()
    const response = Promise.withResolvers<Response>()
    account.api.send = () => response.promise
    let starts = 0
    account.conn.ws.start = () => {
      starts++
    }
    const state = account.store.getState()
    const pending = state[action]({ username: 'alice', password: 'password', avatar_kind: 'color' })
    account.store.dispose()
    response.resolve(Response.json({ token: 'late', user: me('alice') }))
    await pending
    expect(revoked).toEqual(['late'])
    expect(account.store.getState().token).toBeNull()
    expect(account.store.getState().me).toBeNull()
    expect(starts).toBe(0)
  }
})

test('bootstrap ignores a saved account response received after disposal', async () => {
  const account = testAccount('alice')
  const oldStorage = Object.getOwnPropertyDescriptor(globalThis, 'localStorage')
  const arrived = Promise.withResolvers<void>()
  const response = Promise.withResolvers<Me>()
  let starts = 0
  account.credentialTarget = 'alice'
  const key = accountStorage(account.conn).token('alice')
  const previous = memoryStorage.getItem(key)
  memoryStorage.setItem(key, 'saved')
  try {
    Object.defineProperty(globalThis, 'localStorage', {
      configurable: true,
      value: memoryStorage,
    })
    account.store.setState({
      me: null,
      loadInstance: async () => true,
      loadSettings: async () => {},
    })
    account.api.me = () => {
      arrived.resolve()
      return response.promise
    }
    account.conn.ws.start = () => {
      starts++
    }
    const pending = account.store.getState().bootstrap()
    await arrived.promise
    account.store.dispose()
    response.resolve(me('alice'))
    await pending
    expect(starts).toBe(0)
    expect(account.store.getState().me).toBeNull()
    expect(account.store.getState().token).toBeNull()
  } finally {
    if (previous === null) memoryStorage.removeItem(key)
    else memoryStorage.setItem(key, previous)
    if (oldStorage) Object.defineProperty(globalThis, 'localStorage', oldStorage)
    else Reflect.deleteProperty(globalThis, 'localStorage')
  }
})

test('authentication cannot commit between a completed response and a queued disposal', async () => {
  for (const action of ['login', 'register'] as const) {
    const { account, revoked } = pendingSignIn()
    const body = Promise.withResolvers<unknown>()
    const reading = Promise.withResolvers<void>()
    const response = Response.json({})
    response.text = () => {
      reading.resolve()
      return body.promise.then(value => JSON.stringify(value))
    }
    account.api.send = async () => response
    let disposed = false
    let lateStarts = 0
    account.conn.ws.start = () => {
      if (disposed) lateStarts++
    }
    const state = account.store.getState()
    const pending = state[action]({ username: 'alice', password: 'password', avatar_kind: 'color' })
    await reading.promise
    body.resolve({ token: 'saved', user: me('alice') })
    let tokenAtDisposal: string | null = null
    queueMicrotask(() =>
      queueMicrotask(() => {
        disposed = true
        account.store.dispose()
        tokenAtDisposal = plain(account.store.getState().token)
      })
    )
    await pending
    expect(revoked).toEqual(['saved'])
    expect(disposed).toBe(true)
    expect(lateStarts).toBe(0)
    expect(plain(account.store.getState().token)).toBe(tokenAtDisposal)
  }
})

test('a secondary connection never writes the home media cookie', () => {
  const account = testAccount('bob')
  const oldDocument = Object.getOwnPropertyDescriptor(globalThis, 'document')
  const doc = { cookie: 'rchat_media=m1.aa.9.bb' }
  try {
    Object.defineProperty(globalThis, 'document', { configurable: true, value: doc })
    for (const ownOrigin of [false, true]) {
      account.conn.isDefault = ownOrigin
      setMediaCookie(account.conn, { credential: 'm1.cc.9.dd', expires_at: 9 })
      setMediaCookie(account.conn, null)
    }
    expect(doc.cookie).toBe('rchat_media=m1.aa.9.bb')
  } finally {
    if (oldDocument) Object.defineProperty(globalThis, 'document', oldDocument)
    else Reflect.deleteProperty(globalThis, 'document')
  }
})

test('late profile writes cannot cross an instance change for the same username', async () => {
  const account = testAccount('alice', 'https://first.test')
  const update = Promise.withResolvers<MeUpdated>()
  answerOp(account.api, ops.patch_me, () => update.promise)
  answerOp(account.api, ops.patch_me, () => update.promise)
  const first = account.store.getState()
  const pending = [first.setBio('old'), first.setDisplayName('Old')]
  account.store.resetSessionCaches()
  account.conn.retarget(endpointsFrom('https://second.test', null), null, false)
  const current = me('alice', { bio: 'current', display_name: 'Current' })
  account.store.setState({ me: current })
  update.resolve({ ...current, bio: 'old', display_name: 'Old' })
  await Promise.all(pending)
  expect(account.store.getState().me).toBe(current)
})

test('stale settings cannot update a reset store or start a brand fetch', async () => {
  const account = testAccount('alice')
  const response = Promise.withResolvers<SiteSettings>()
  account.api.getSettings = () => response.promise
  let brands = 0
  answerOp(account.api, ops.get_brand, async () => {
    brands++
    return {} as Brand
  })
  const pending = account.store.getState().loadSettings()
  account.store.resetSessionCaches()
  const before = account.store.getState().settings
  response.resolve({ ...before, guests_enabled: !before.guests_enabled })
  await pending
  expect(account.store.getState().settings).toBe(before)
  expect(brands).toBe(0)
})

test('a completed profile response cannot commit across a queued account change', async () => {
  const account = testAccount('alice', 'https://first.test')
  const response = Promise.withResolvers<MeUpdated>()
  answerOp(account.api, ops.patch_me, () => response.promise)
  const pending = account.store.getState().setBio('old')
  const current = me('alice', { bio: 'current' })
  response.resolve({ ...current, bio: 'old' })
  queueMicrotask(() => {
    account.store.resetSessionCaches()
    account.conn.retarget(endpointsFrom('https://second.test', null), null, false)
    account.store.setState({ me: current })
  })
  await pending
  expect(account.store.getState().me).toBe(current)
})

test('instance discovery finishing after sign-in keeps the authenticated connection', async () => {
  const account = testAccount('alice', 'https://first.test')
  const response = Promise.withResolvers<Response>()
  const originalFetch = globalThis.fetch
  globalThis.fetch = (() => response.promise) as typeof fetch
  try {
    const pending = account.store.getState().switchInstance('https://second.test')
    account.store.setState({ token: Secret.of('signed-in') })
    response.resolve(
      Response.json({
        software: 'rchat',
        id: 'second',
        name: 'Second',
        host: 'second.test',
        public_url: 'https://second.test',
        api_version: '1.0',
        api_url: 'https://second.test/api',
        ws_url: 'wss://second.test/api/ws',
        features: {},
      })
    )
    expect(await pending).toBe('Log out before switching instances')
    expect(account.conn.host).toBe('first.test')
    expect(plain(account.store.getState().token)).toBe('signed-in')
  } finally {
    globalThis.fetch = originalFetch
  }
})

test('an interrupted initial discovery leaves the picker without a failure result', async () => {
  for (const succeeded of [true, false]) {
    const account = testAccount('alice')
    const response = Promise.withResolvers<InstanceInfo>()
    account.api.instance = () => response.promise
    const pending = account.store.getState().loadInstance()
    account.store.resetSessionCaches()
    if (succeeded) response.resolve({} as InstanceInfo)
    else response.reject(new Error('connection unavailable'))
    expect(await pending).toBeNull()
  }
})

for (const stage of ['discovery', 'settings'] as const) {
  test(`canceling a sibling SSO exchange during ${stage} preserves the saved login`, async () => {
    const shown = client.shown()
    const origin = `https://pending-${stage}.test`
    const callback = testAccount('alice', origin)
    const sibling = testAccount('alice', origin)
    const keys = accountStorage(sibling.conn)
    const qualified = keys.token('alice')
    const alias = keys.key('rchat_token')
    const book = client.book.getState()
    const held = Promise.withResolvers<void>()
    const started = Promise.withResolvers<void>()
    const revoked: string[] = []
    const pause = async () => {
      started.resolve()
      await held.promise
    }
    const before = sibling.store.getState()
    let current = true
    let settingsReads = 0
    try {
      callback.store.setState({ me: null })
      sibling.credentialTarget = 'alice'
      sibling.store.setState({ token: Secret.of('prior') })
      sibling.api.setToken(Secret.of('prior'))
      memoryStorage.setItem(qualified, 'prior')
      memoryStorage.setItem(alias, 'prior')
      callback.api.ssoExchange = async () => ({
        kind: 'session',
        user: me('alice'),
        token: 'issued',
        end_session: false,
        to: null,
        confirmation: null,
        trust: null,
      })
      sibling.api.logout = async token => {
        revoked.push(plain(token)!)
        return { ok: true, end_session_url: null }
      }
      sibling.api.instance = async () => {
        if (stage === 'discovery') await pause()
        return {
          host: sibling.conn.host,
          public_url: origin,
          api_url: origin + '/api',
          ws_url: 'wss://' + sibling.conn.host + '/api/ws',
        } as InstanceInfo
      }
      sibling.api.getSettings = async () => {
        settingsReads++
        if (stage === 'settings') await pause()
        return { ...before.settings, backup_phrase: !before.settings.backup_phrase }
      }
      const login = callback.store
        .getState()
        .ssoExchange({ code: 'fixture', verifier: 'fixture' }, () => current)
      await started.promise
      expect(plain(sibling.store.getState().token)).toBe('prior')
      if (stage === 'discovery') callback.store.dispose()
      else current = false
      held.resolve()
      await assert.rejects(login, /expired/)
      expect(revoked).toEqual(['issued'])
      expect(settingsReads).toBe(stage === 'discovery' ? 0 : 1)
      if (stage === 'discovery') expect(sibling.store.getState().instance).toBe(before.instance)
      expect(sibling.store.getState().settings).toBe(before.settings)
      expect(plain(sibling.store.getState().token)).toBe('prior')
      expect(memoryStorage.getItem(qualified)).toBe('prior')
      expect(memoryStorage.getItem(alias)).toBe('prior')
      expect(client.book.getState()).toBe(book)
      expect(client.shown()).toBe(shown)
    } finally {
      held.resolve()
      memoryStorage.removeItem(qualified)
      memoryStorage.removeItem(alias)
    }
  })
}
