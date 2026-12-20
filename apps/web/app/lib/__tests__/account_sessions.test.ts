import { afterEach, beforeAll, expect, test } from 'bun:test'
import { registerAppActions } from '../actions'
import { ctxFor, refreshCtx } from '../actions/ctx'
import { menuItems } from '../actions/menu'
import { runAction } from '../actions/registry'
import type { Target } from '../actions/types'
import { useStore } from '../store'
import { me } from './fixtures'

const start = useStore.getState()
beforeAll(registerAppActions)
afterEach(() => useStore.setState(start, true))

test("only the signed-in account's grant changes refresh connected applications", () => {
  useStore.setState({ me: me('alice'), guest: false, grantsRevision: 0 })
  const receive = (username: string) =>
    useStore.getState().applyWsEvent({ type: 'grants_changed', username })
  receive('bob')
  expect(useStore.getState().grantsRevision).toBe(0)
  receive('alice')
  expect(useStore.getState().grantsRevision).toBe(1)
  useStore.setState({ me: null, guest: true })
  receive('alice')
  expect(useStore.getState().grantsRevision).toBe(1)
})

test("only the signed-in account's session changes invalidate its session list", () => {
  useStore.setState({ me: me('alice'), guest: false, sessionsRevision: 0 })
  const receive = (username: string) =>
    useStore.getState().applyWsEvent({ type: 'sessions_changed', username })
  receive('bob')
  expect(useStore.getState().sessionsRevision).toBe(0)
  receive('alice')
  expect(useStore.getState().sessionsRevision).toBe(1)
  useStore.setState({ me: null, guest: true })
  receive('alice')
  expect(useStore.getState().sessionsRevision).toBe(1)
})

test('session menu actions use the live row and only offer bulk sign-out when another session exists', async () => {
  useStore.setState({ me: me('alice'), guest: false })
  const chosen: string[] = []
  let shown = true
  const row: Target = {
    kind: 'account_session',
    now: () => shown,
    signOut: () => chosen.push('one'),
  }
  const context = () => ctxFor(useStore.getState(), row, 'menu')
  const ids = () => menuItems(context()).map(item => item.label)
  expect(ids()).toContain('Sign out')
  expect(ids()).not.toContain('Sign out all other sessions')
  row.signOutOthers = () => chosen.push('others')
  expect(ids()).toContain('Sign out all other sessions')
  await runAction('session_sign_out', context())
  await runAction('session_sign_out_others', context())
  expect(chosen).toEqual(['one', 'others'])
  const old = context()
  shown = false
  expect(refreshCtx(old)).toBeNull()
  expect(chosen).toEqual(['one', 'others'])
})

test('an identity device removal menu requires its own live device', async () => {
  useStore.setState({ me: me('alice'), guest: false })
  let present = true
  const target: Target = {
    kind: 'linked_device',
    now: () => present,
    remove: () => {
      present = false
    },
  }
  const ctx = ctxFor(useStore.getState(), target, 'menu')
  expect(menuItems(ctx).map(item => item.label)).toContain('Remove device')
  await runAction('session_remove_device', ctx)
  expect(refreshCtx(ctx)).toBeNull()
})

test('application changes refresh only the selected account’s developer list', () => {
  useStore.setState({ me: me('alice'), guest: false, applicationsRevision: 0 })
  const event = (username: string) =>
    useStore.getState().applyWsEvent({ type: 'application_changed', username, application: 'tool' })
  event('bob')
  expect(useStore.getState().applicationsRevision).toBe(0)
  event('alice')
  expect(useStore.getState().applicationsRevision).toBe(1)
})
