import { expect, test } from 'bun:test'
import { startAccountPolicy, type AccountPolicy } from '../account_policy'
import { ApiError } from '../api'
import { ops } from '../api/gen'
import { policyOf } from '../policy'
import { Secret } from '../secret'
import { drain, me } from './fixtures'
import { answerOp } from './helpers/api_stub'
import { own } from './helpers/fixture'
import { testClock } from './helpers/test_clock'
import { testAccount } from './test_account'

const answer = (calls: boolean): AccountPolicy => ({
  rev: 2,
  label: null,
  message: null,
  values: { calls },
  restricted: [],
  unenforceable: [],
  listed: { count: 0, items: [], more: false },
  auto_join: { count: 0, items: [], more: false },
})

function connected() {
  const clock = testClock()
  const account = testAccount('alice')
  for (const key of ['window', 'document']) {
    const old = Object.getOwnPropertyDescriptor(globalThis, key)
    own(key, name => {
      if (old) Object.defineProperty(globalThis, name, old)
      else Reflect.deleteProperty(globalThis, name)
    })
    Object.defineProperty(globalThis, key, {
      configurable: true,
      value: Object.assign(new EventTarget(), {
        visibilityState: 'visible',
        location: new URL('https://client.test'),
      }),
    })
  }
  const replies: ReturnType<typeof Promise.withResolvers<AccountPolicy>>[] = []
  answerOp(account.api, ops.account_policy, () => {
    const reply = Promise.withResolvers<AccountPolicy>()
    replies.push(reply)
    return reply.promise
  })
  const { store } = account
  store.setState({ token: Secret.of('alice-session'), wsStatus: 'green' })
  own(startAccountPolicy(account), stop => stop())
  return { account, clock, replies, store, receive: store.getState().applyWsEvent }
}

test('policy hints invalidate an outstanding read before waiting and coalesce at the earliest deadline', async () => {
  const { clock, replies, store, receive } = connected()
  expect(replies).toHaveLength(1)
  receive({ type: 'policy_changed', scope: 'profile' })
  replies[0].reject(new ApiError('Not found', 404))
  await drain()
  expect(store.getState().policyPending).toBe(true)
  receive({ type: 'policy_changed', scope: 'account' })
  receive({ type: 'policy_changed', scope: 'all' })
  expect(replies).toHaveLength(1)
  clock.advance(1000)
  expect(replies).toHaveLength(2)
  replies[1].resolve(answer(false))
  await drain()
  clock.advance(29_000)
  expect(replies).toHaveLength(2)
  expect(policyOf(store.getState())?.values.calls).toBe(false)
})

test('an account policy hint after a legacy 404 enables a new policy read', async () => {
  const { clock, replies, store, receive } = connected()
  replies[0].reject(new ApiError('Not found', 404))
  await drain()
  receive({ type: 'policy_changed', scope: 'account' })
  clock.advance(1000)
  expect(replies).toHaveLength(2)
  replies[1].resolve(answer(false))
  await drain()
  expect(policyOf(store.getState())?.values.calls).toBe(false)
})

test('settings and policy broadcast refresh a connected background login once, even at the same rev', async () => {
  const { account, clock, replies, store, receive } = connected()
  account.mode = 'live'
  replies[0].resolve(answer(true))
  await drain()
  receive({ type: 'settings_changed', settings: { ...store.getState().settings, calls: false } })
  receive({ type: 'policy_changed', scope: 'all' })
  expect(store.getState().settings.calls).toBe(false)
  clock.advance(30_000)
  expect(replies).toHaveLength(2)
  replies[1].resolve(answer(false))
  await drain()
  expect(policyOf(store.getState())?.values.calls).toBe(false)
  store.setState({ wsStatus: 'red' })
  store.setState({ wsStatus: 'green' })
  expect(replies).toHaveLength(3)
  expect(policyOf(store.getState())?.values.calls).toBe(false)
})

test('ending a login cancels queued policy reads and rejects late responses', async () => {
  const { account, clock, replies, store, receive } = connected()
  receive({ type: 'policy_changed', scope: 'account' })
  account.lifetime.endSession()
  store.setState({ token: null, me: null })
  store.setState({ token: Secret.of('new-session'), me: me('alice') })
  replies[1].resolve(answer(false))
  replies[0].resolve(answer(true))
  await drain()
  clock.advance(1000)
  expect(replies).toHaveLength(2)
  expect(policyOf(store.getState())?.values.calls).toBe(false)
})

test('a later page of server locks cannot overwrite a newer assignment with the same first page', async () => {
  const { account, clock, replies, store, receive } = connected()
  const pages: ReturnType<typeof Promise.withResolvers<AccountPolicy['auto_join']>>[] = []
  answerOp(account.api, ops.account_policy_servers, () => {
    const page = Promise.withResolvers<AccountPolicy['auto_join']>()
    pages.push(page)
    return page.promise
  })
  const first = answer(false)
  first.values.server_leave = false
  first.auto_join = { count: 2, more: true, items: [{ key: 'class', name: 'Class' }] }
  replies[0].resolve(first)
  await drain()
  receive({ type: 'policy_changed', scope: 'account' })
  clock.advance(1000)
  replies[1].resolve(first)
  await drain()
  expect(pages).toHaveLength(2)
  pages[1].resolve({ count: 2, more: false, items: [{ key: 'lab', name: 'Lab' }] })
  await drain()
  pages[0].resolve({ count: 2, more: false, items: [{ key: 'old', name: 'Old' }] })
  await drain()
  expect(store.getState().accountRules?.locked).toEqual(new Set(['class', 'lab']))
  receive({ type: 'policy_changed', scope: 'account' })
  clock.advance(1000)
  replies[2].resolve(first)
  await drain()
  expect(pages).toHaveLength(3)
  pages[2].resolve({ count: 2, more: false, items: [{ key: 'studio', name: 'Studio' }] })
  await drain()
  expect(store.getState().accountRules?.locked).toEqual(new Set(['class', 'studio']))
})

test('a late account read cannot restore a revoked administrator flag', async () => {
  const { store, api } = testAccount('alice')
  const admin = me('alice', { is_site_admin: true })
  store.setState({ me: admin, token: Secret.of('alice-session') })
  const reply = Promise.withResolvers<typeof admin>()
  api.me = () => reply.promise
  const read = store.getState().checkSession()
  store.getState().applyWsEvent({ type: 'site_admin_changed', admin: false, username: null })
  reply.resolve(admin)
  await read
  expect(store.getState().me?.is_site_admin).toBe(false)
})

test("a site admin hint updates only the target flag or refreshes another administrator's list", () => {
  const { store } = testAccount('alice')
  const receive = store.getState().applyWsEvent
  receive({ type: 'site_admin_changed', username: 'bob', admin: true })
  expect(store.getState().me?.is_site_admin).toBe(false)
  expect(store.getState().siteAdminsRevision).toBeUndefined()
  receive({ type: 'site_admin_changed', admin: true, username: null })
  expect(store.getState().me?.is_site_admin).toBe(true)
  receive({ type: 'site_admin_changed', username: 'bob', admin: false })
  expect(store.getState().siteAdminsRevision).toBe(1)
  expect(store.getState().me?.is_site_admin).toBe(true)
  receive({ type: 'site_admin_changed', admin: false, username: null })
  expect(store.getState().me?.is_site_admin).toBe(false)
})

test('a roster hint resets only the open server to its first member page', () => {
  const { store } = testAccount('alice')
  const reads: [string, boolean | undefined][] = []
  store.setState({
    view: { kind: 'channel', server: 'lab', channelId: 1 },
    loadMembers: async (server, reset) => {
      reads.push([server, reset])
    },
  })
  for (const server of ['other', 'lab'])
    store.getState().applyWsEvent({ type: 'members_changed', server })
  expect(reads).toEqual([['lab', true]])
})
